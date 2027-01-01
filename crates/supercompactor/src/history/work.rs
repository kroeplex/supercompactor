//! What a session's latest turn left open: the step it means to carry on with, unless it
//! wrapped up, and the background tasks and scheduled prompts that will wake it. Unlike the
//! rest, this takes in what a rewind undid, as a task started there goes on all the same. The
//! step comes from there too, though nothing here tells whether the app keeps its list through
//! a rewind.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs::File;

use chrono::DateTime;
use chrono::Utc;

use crate::files::Unreadable;
use crate::history::History;
use crate::history::files::Files;
use crate::index::Index;
use crate::index::again;
use crate::index::again::CallPlace;
use crate::index::event::Event;
use crate::index::event::OpenCall;
use crate::index::event::ScheduledPrompt;
use crate::index::message::MessageId;
use crate::line::Turn;
use crate::line::call::Action;
use crate::line::plan::Status;
use crate::line::plan::Step;
use crate::secrets::Raw;

/// Words of the session's own.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Words {
    pub text: Raw,

    /// When they were written, if that's known.
    pub written: Option<DateTime<Utc>>,
}

/// Something that the session waits on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Awaited {
    /// The name of the tool that started it.
    pub tool: String,

    /// What it is, on one line: a command, what it's for, or a schedule.
    pub detail: Words,
}

/// What a session's latest turn left open.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Work {
    /// The step in progress when the latest turn ended. `None` if there was none, if the
    /// session wrapped up, or while a turn is under way.
    pub step: Option<Words>,

    /// What the session waits on: background tasks, then scheduled prompts.
    pub waits_on: Vec<Awaited>,
}

impl Work {
    /// All of it that's in the session's own words.
    pub fn words_mut(&mut self) -> impl Iterator<Item = &mut Words> {
        let details = self.waits_on.iter_mut().map(|awaited| &mut awaited.detail);

        self.step.iter_mut().chain(details)
    }
}

/// A tool call in one of the session's transcripts.
#[derive(Clone, Copy)]
struct Source<'a> {
    index: &'a Index,
    call: CallPlace,
}

impl Source<'_> {
    /// When the call was made, if that's known.
    fn written(self) -> Option<DateTime<Utc>> {
        self.index.contents().message_at(self.call.line)?.time
    }
}

impl<'a> Files<'a> {
    /// The name of the tool that a call is of, and what the call does.
    fn call(&mut self, source: Source<'a>) -> Result<(String, Action), Unreadable> {
        self.read(source.index, |file| again::call(file, source.call))
    }

    fn describe(&mut self, source: Source<'a>) -> Result<Awaited, Unreadable> {
        let (tool, action) = self.call(source)?;

        let detail = match action {
            Action::Start { detail, .. } | Action::Schedule { detail, .. } => detail,
            _ => String::new(),
        };

        Ok(Awaited {
            tool,
            detail: Words {
                text: Raw::new(detail),
                written: source.written(),
            },
        })
    }
}

/// Values by ID, in the order in which the IDs were added.
struct Ordered<T>(Vec<(String, T)>);

impl<T> Default for Ordered<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Ordered<T> {
    /// Adds a value, or puts it in the place of the one that has its ID.
    fn insert(&mut self, id: String, value: T) {
        match self.0.iter_mut().find(|(own, _)| *own == id) {
            Some((_, own)) => *own = value,
            None => self.0.push((id, value)),
        }
    }

    fn remove(&mut self, id: &str) {
        self.0.retain(|(own, _)| own != id);
    }
}

/// What's open so far.
#[derive(Default)]
struct Open<'a> {
    files: Files<'a>,

    /// The messages that something happened in, to skip what a copy of one repeats.
    seen: BTreeSet<&'a MessageId>,

    /// The background tasks, by the call that says what each is.
    tasks: Ordered<Source<'a>>,

    /// The call that started each subagent, for a message that resumes it.
    agents: BTreeMap<String, Source<'a>>,

    /// The scheduled prompts, each with the index of the transcript that has its call.
    prompts: Ordered<(&'a Index, ScheduledPrompt)>,

    /// The calls of earlier transcripts that wait for their results.
    calls: BTreeMap<&'a str, (&'a Index, OpenCall)>,

    /// The changes to the task list, from the last that gave it whole.
    plan: Vec<Source<'a>>,

    has_wrapped_up: bool,
}

impl<'a> Open<'a> {
    /// Takes away the prompts of earlier transcripts whose last run is the one that arrived at
    /// this time, on the line at byte `place`. A transcript's own are told by its events.
    fn end_prompts(
        &mut self,
        index: &'a Index,
        place: u64,
        time: Option<DateTime<Utc>>,
    ) -> Result<(), Unreadable> {
        let last: Vec<&(&Index, ScheduledPrompt)> = self
            .prompts
            .0
            .iter()
            .map(|(_, prompt)| prompt)
            .filter(|(earlier, prompt)| !std::ptr::eq(*earlier, index) && prompt.is_last_at(time))
            .collect();

        let mut ended = Vec::new();

        if !last.is_empty() {
            let arrival = self.files.read(index, |file| {
                again::entry(file, place, |entry| entry.arrival())
            })?;

            for (earlier, prompt) in last {
                let has_run = |file: &File| prompt.has_run(&arrival, file);

                if self.files.read(earlier, has_run)? {
                    ended.push(prompt.id.clone());
                }
            }
        }

        for id in ended {
            self.prompts.remove(&id);
        }

        Ok(())
    }

    /// Takes in the result, on the line at byte `place`, of a call that an earlier transcript
    /// made.
    fn answer(&mut self, index: &'a Index, place: u64, id: &str) -> Result<(), Unreadable> {
        if let Some((earlier, call)) = self.calls.remove(id) {
            let events = self.files.read(index, |file| {
                again::entry(file, place, |entry| {
                    let results = entry.results();
                    let result = results.iter().find(|result| result.call == id)?;

                    Some(call.outcome(result, entry.time()))
                })
            })?;

            for event in &events {
                self.note(earlier, place, event)?;
            }
        }

        Ok(())
    }

    /// Takes in what happened on the line at byte `place`. Any call it tells of is in the
    /// transcript with this index.
    fn note(&mut self, index: &'a Index, place: u64, event: &Event) -> Result<(), Unreadable> {
        let source = |call: &CallPlace| Source { index, call: *call };

        match event {
            Event::AgentCalled(_) => {}
            Event::AgentRan { agent, call } => {
                self.agents.insert(agent.clone(), source(call));
            }
            Event::AgentResumed { agent, call } => {
                let first = self.agents.get(agent).copied();

                self.tasks
                    .insert(agent.clone(), first.unwrap_or(source(call)));
            }
            Event::TaskStarted { task, call } => self.tasks.insert(task.clone(), source(call)),
            Event::TaskEnded(task) => self.tasks.remove(task),
            Event::PromptSet(prompt) => self
                .prompts
                .insert(prompt.id.clone(), (index, prompt.clone())),
            Event::PromptEnded(prompt) => self.prompts.remove(prompt),
            Event::PromptsKept(kept) => self.prompts.0.retain(|(id, _)| kept.contains(id)),
            Event::PromptArrived(time) => self.end_prompts(index, place, *time)?,
            Event::PlanChanged { call, is_whole } => {
                if *is_whole {
                    self.plan.clear();
                }

                self.plan.push(source(call));
                self.has_wrapped_up = false;
            }
            Event::WrappedUp => self.has_wrapped_up = true,
            Event::Answered(call) => self.answer(index, place, call)?,
        }

        Ok(())
    }

    /// Takes in what happened in the session's next transcript.
    fn read(&mut self, index: &'a Index) -> Result<(), Unreadable> {
        let contents = index.contents();

        for events in contents
            .events
            .chunk_by(|(left, _), (right, _)| left == right)
        {
            let place = events[0].0;
            let message = contents.message_at(place);
            let id = message.and_then(|message| message.id.as_ref());

            if id.is_none_or(|id| self.seen.insert(id)) {
                for (_, event) in events {
                    self.note(index, place, event)?;
                }
            }
        }

        let calls = contents.open_calls.iter();
        self.calls
            .extend(calls.map(|(id, call)| (id.as_str(), (index, *call))));

        Ok(())
    }

    /// The step in progress.
    fn step(&mut self) -> Result<Option<Words>, Unreadable> {
        let mut steps: Vec<Step> = Vec::new();

        for change in &self.plan {
            if let (_, Action::UpdatePlan(update)) = self.files.call(*change)? {
                update.apply(&mut steps);
            }
        }

        let current = steps
            .into_iter()
            .rfind(|step| step.status == Status::InProgress);

        // The list as it was last given whole has the words of every step.
        let whole = self.plan.first().copied();

        Ok(current.map(|step| Words {
            text: Raw::new(step.text),
            written: whole.and_then(Source::written),
        }))
    }
}

impl History<'_> {
    /// Whether the last message that tells is the end of a turn, so that none is under way.
    fn has_turn_ended(&self) -> bool {
        let messages = self
            .0
            .last()
            .map(|part| part.index.contents().messages.as_slice());

        let turn = messages
            .unwrap_or_default()
            .iter()
            .rev()
            .find_map(|message| message.turn);

        turn == Some(Turn::Over)
    }

    /// What the latest turn left open. It reads again the lines whose words it shows.
    pub fn work(&self) -> Result<Work, Unreadable> {
        let mut open = Open::default();

        for part in &self.0 {
            open.read(part.index)?;
        }

        let step = if self.has_turn_ended() && !open.has_wrapped_up {
            open.step()?
        } else {
            None
        };

        let tasks = open.tasks.0.iter().map(|(_, source)| *source);
        let prompts = open.prompts.0.iter().map(|(_, (index, prompt))| Source {
            index,
            call: prompt.call,
        });
        let sources: Vec<Source<'_>> = tasks.chain(prompts).collect();

        let waits_on: Result<Vec<Awaited>, Unreadable> = sources
            .into_iter()
            .map(|source| open.files.describe(source))
            .collect();

        Ok(Work {
            step,
            waits_on: waits_on?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;
    use crate::testing::Session;
    use crate::time;

    const PLAN: &str = "mcp__ccd_turn__update_plan";

    /// What a session with these transcripts waits on.
    fn waits_on(transcripts: &[&[String]]) -> Vec<String> {
        let work = Session::new(transcripts).history().work().unwrap();

        work.waits_on
            .iter()
            .map(|awaited| format!("{}: {}", awaited.tool, awaited.detail.text.blank()))
            .collect()
    }

    /// A command that goes on in the background as the task `id`.
    fn command(id: &str) -> [String; 2] {
        [
            testing::call(
                &format!("call-{id}"),
                id,
                "Bash",
                &format!(r#""command": "make\n {id}""#),
            ),
            testing::result(
                &format!("result-{id}"),
                id,
                1,
                &format!("Command running in background with ID: {id}"),
            ),
        ]
    }

    fn notification(id: &str, task: &str) -> String {
        let text = format!(r#""content": "<task-notification><task-id>{task}</task-id>""#);

        testing::message("user", id, 1, &text)
    }

    /// A task list with two steps, the first in progress, which was accepted.
    fn plan() -> [String; 2] {
        let items = r#""items": [{"content": "Write", "status": "in_progress"}, {"content": "Ship", "status": "pending"}]"#;

        [
            testing::call("plan", "9", PLAN, items),
            testing::result("ok", "9", 1, "ok"),
        ]
    }

    /// The open step of a session with these transcripts.
    fn step_of(transcripts: &[&[String]]) -> Option<String> {
        let work = Session::new(transcripts).history().work().unwrap();

        work.step.map(|step| step.text.blank())
    }

    /// The open step of a session with one transcript, which has all these lines.
    fn step(lines: &[&[String]]) -> Option<String> {
        step_of(&[&lines.concat()])
    }

    #[test]
    fn work_says_when_its_words_were_written() {
        let plan = plan().map(|line| {
            line.replace(
                "\"uuid\"",
                "\"timestamp\": \"2026-12-02T12:00:00Z\", \"uuid\"",
            )
        });
        let advance = [
            testing::call("m2", "2", PLAN, r#""advance": true"#).replace(
                "\"uuid\"",
                "\"timestamp\": \"2026-12-04T12:00:00Z\", \"uuid\"",
            ),
            testing::result("m3", "2", 4, "ok"),
        ];
        let end = [testing::last_reply("m4", 5)];
        let lines = [&plan[..], &advance, &command("b1"), &end].concat();

        let session = Session::new(&[&lines]);
        let work = session.history().work().unwrap();
        let step = work.step.unwrap();

        // The list had the second step's words from the start. The command has no time.
        assert_eq!(step.text.blank(), "Ship");
        assert_eq!(step.written, time::parse("2026-12-02T12:00:00Z"));
        assert_eq!(work.waits_on[0].detail.written, None);
    }

    #[test]
    fn work_is_nothing_without_a_transcript() {
        assert_eq!(Session::new(&[]).history().work().unwrap(), Work::default());
    }

    #[test]
    fn work_waits_on_tasks_and_then_prompts_in_the_order_they_started() {
        let lines = [
            testing::schedule("01", "check", "Scheduled one-shot task 01"),
            command("b1"),
            command("b2"),
            command("b3"),
        ];

        let mut lines = lines.concat();
        lines.push(notification("m1", "b2"));

        // A task that's started again keeps its turn.
        lines.extend(command("b1").map(|line| line.replace("-b1", "-again")));

        assert_eq!(
            waits_on(&[&lines]),
            ["Bash: make b1", "Bash: make b3", "CronCreate: "]
        );
    }

    #[test]
    fn work_follows_a_task_from_one_transcript_to_the_next() {
        let lines = command("b1");
        let (call, result) = lines.split_at(1);
        let end = [notification("m1", "b1")];

        assert_eq!(waits_on(&[call, result]), ["Bash: make b1"]);
        assert!(waits_on(&[call, result, &end]).is_empty());
    }

    #[test]
    fn work_keeps_what_a_rewind_undid_and_repeats_nothing_from_a_copy() {
        let first = command("b1");
        let end = [notification("m1", "b1")];
        let second = command("b2");

        // The rewind undid the end and the second task.
        let whole = [first.as_slice(), &end, &second].concat();

        assert_eq!(waits_on(&[&whole, &first]), ["Bash: make b2"]);
    }

    #[test]
    fn work_ends_a_prompt_that_runs_in_a_later_transcript() {
        let once = testing::schedule("01", "check the build", "Scheduled one-shot task 01");
        let daily = testing::schedule(
            "02",
            "check",
            "Scheduled recurring job 02. Auto-expires after 3 days",
        );
        let set = [once, daily].concat();

        let waits = |lines: &[String]| waits_on(&[&set, lines]).len();

        assert_eq!(waits(&[testing::run("m1", 2, "check")]), 2);
        assert_eq!(waits(&[testing::run("m1", 2, "check the build")]), 1);
        assert_eq!(waits(&[testing::run("m1", 4, "check")]), 1);
        assert_eq!(waits(&[testing::run("m1", 4, "check the build")]), 0);
        assert_eq!(waits(&[testing::snapshot("m1", "02")]), 1);
    }

    #[test]
    fn work_describes_a_resumed_subagent_by_its_first_call() {
        let resumed = r#"{\"resumedAgentId\": \"a1b2\"}"#;
        let first = [
            testing::call("m1", "1", "Agent", r#""description": "Review""#),
            testing::result("m2", "1", 1, "Looks right. agentId: a1b2"),
        ];
        let second = [
            testing::call("m3", "2", "SendMessage", r#""summary": "Look again""#),
            testing::result("m4", "2", 1, resumed),
        ];

        assert!(waits_on(&[&first]).is_empty());
        assert_eq!(waits_on(&[&first, &second]), ["Agent: Review"]);
        assert_eq!(waits_on(&[&second]), ["SendMessage: Look again"]);
    }

    #[test]
    fn work_gives_the_step_in_progress_once_the_turn_ends() {
        let plan = plan();
        let end = [testing::last_reply("m1", 1)];
        let advance = [
            testing::call("m2", "2", PLAN, r#""advance": true"#),
            testing::result("m3", "2", 1, "ok"),
        ];

        assert_eq!(step(&[&plan]), None);
        assert_eq!(step(&[&plan, &end]).unwrap(), "Write");
        assert_eq!(step(&[&plan, &advance, &end]).unwrap(), "Ship");
        assert_eq!(step(&[&advance, &plan, &end]).unwrap(), "Write");
    }

    #[test]
    fn work_gives_no_step_after_a_wrap_up_until_the_list_changes() {
        let plan = plan();
        let end = [testing::last_reply("m1", 1)];
        let wrap_up = [testing::call("m2", "2", "mcp__ccd_turn__wrap_up", "")];

        assert_eq!(step(&[&plan, &wrap_up, &end]), None);
        assert_eq!(step(&[&wrap_up, &plan, &end]).unwrap(), "Write");
    }

    #[test]
    fn work_fails_if_the_transcript_isnt_the_one_that_was_read() {
        let session = Session::new(&[&command("b1")]);
        let path = session.indexes[0].path().unwrap();
        testing::write(path, "{}\n");

        assert_eq!(session.history().work().unwrap_err().path, path);
    }

    #[test]
    fn work_tells_by_the_last_transcript_whether_a_turn_is_under_way() {
        let first = [plan().as_slice(), &[testing::last_reply("m1", 1)]].concat();
        let prompt = [testing::prompt("m2", 1)];
        let answered = [testing::prompt("m2", 1), testing::last_reply("m3", 1)];

        assert_eq!(step_of(&[&first, &prompt]), None);
        assert_eq!(step_of(&[&first, &answered]).unwrap(), "Write");
    }

    #[test]
    fn work_gives_the_last_of_two_steps_in_progress() {
        let start = [
            testing::call("m2", "2", PLAN, r#""start": 2"#),
            testing::result("m3", "2", 1, "ok"),
        ];
        let end = [testing::last_reply("m1", 1)];

        assert_eq!(step(&[&plan(), &start, &end]).unwrap(), "Ship");
    }

    #[test]
    fn work_describes_a_task_thats_started_again_by_its_last_call() {
        let again = command("b1").map(|line| line.replace("-b1", "-again").replace("make", "test"));

        assert_eq!(waits_on(&[&command("b1"), &again]), ["Bash: test b1"]);
    }
}
