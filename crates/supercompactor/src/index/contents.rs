//! What a session's own transcript holds, as far as any command asks: its messages, its stops,
//! and what happened in it. Texts stay in the transcript, and are read again by their place.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;

use serde::Deserialize;
use serde::Serialize;

use crate::index::again::CallPlace;
use crate::index::event::Event;
use crate::index::event::OpenCall;
use crate::index::event::ScheduledPrompt;
use crate::index::follow::Findings;
use crate::index::message::Message;
use crate::index::message::MessageId;
use crate::index::stop::Stops;
use crate::line::Entry;
use crate::line::Line;
use crate::line::arrival::Arrival;
use crate::line::call::Action;
use crate::line::call::Background;
use crate::line::call::ToolCall;
use crate::line::result::ToolResult;
use crate::line::text;

/// The prompts that a transcript scheduled whose last run is still to come, by ID.
type Prompts = BTreeMap<String, ScheduledPrompt>;

/// Keeps up with the scheduled prompts.
fn follow(prompts: &mut Prompts, event: &Event) {
    match event {
        Event::PromptSet(prompt) => {
            prompts.insert(prompt.id.clone(), prompt.clone());
        }
        Event::PromptEnded(prompt) => {
            prompts.remove(prompt);
        }
        Event::PromptsKept(kept) => prompts.retain(|id, _| kept.contains(id)),
        _ => {}
    }
}

/// What a session's own transcript holds.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Contents {
    /// Its messages, in order, each time it gives one.
    pub messages: Vec<Message>,

    pub stops: Stops,

    /// What happened, in order, each with the byte where its line starts. A message that the
    /// transcript gives twice can have its events twice.
    pub events: Vec<(u64, Event)>,

    /// The calls that still wait for their results, by ID.
    pub open_calls: BTreeMap<String, OpenCall>,

    /// What its events leave of the prompts it scheduled.
    prompts: Prompts,
}

impl Contents {
    /// The message on the line at byte `place`, if there's one.
    pub fn message_at(&self, place: u64) -> Option<&Message> {
        let number = self
            .messages
            .binary_search_by_key(&place, |message| message.place)
            .ok()?;

        self.messages.get(number)
    }

    fn add(&mut self, place: u64, event: Event) {
        follow(&mut self.prompts, &event);
        self.events.push((place, event));
    }

    /// Adds what ends scheduled prompts. A message that was given before ends none: its copy
    /// comes from before the prompts that were scheduled since.
    fn add_end(&mut self, place: u64, entry: &Entry<'_>, event: Event) {
        let id = MessageId::of_entry(entry);

        let is_copy = id.is_some()
            && self
                .messages
                .iter()
                .any(|message| message.place < place && message.id == id);

        if !is_copy {
            self.add(place, event);
        }
    }

    fn note_call(&mut self, place: CallPlace, call: &ToolCall<'_>, entry: &Entry<'_>) {
        let action = call.action();
        let id = call.id.clone().into_owned();
        self.open_calls
            .insert(id.clone(), OpenCall::of(action.as_ref(), place));

        match action {
            Some(Action::WrapUp) => self.add(place.line, Event::WrappedUp),
            // The model writes these IDs, and one of another form ends nothing.
            Some(Action::Stop(task)) if text::is_id(&task) => {
                self.add(place.line, Event::TaskEnded(task));
            }
            Some(Action::Unschedule(prompt)) if text::is_id(&prompt) => {
                self.add_end(place.line, entry, Event::PromptEnded(prompt));
            }
            Some(Action::Start {
                what: Background::Agent,
                ..
            }) => self.add(place.line, Event::AgentCalled(id)),
            _ => {}
        }
    }

    fn note_result(&mut self, place: u64, result: &ToolResult<'_>, entry: &Entry<'_>) {
        let events = match self.open_calls.remove(&*result.call) {
            Some(call) => call.outcome(result, entry.time()),
            None => vec![Event::Answered(result.call.clone().into_owned())],
        };

        for event in events {
            self.add(place, event);
        }
    }

    fn note_arrival(
        &mut self,
        place: u64,
        arrival: &Arrival,
        entry: &Entry<'_>,
        file: &File,
    ) -> io::Result<()> {
        for task in arrival.ended_tasks() {
            self.add(place, Event::TaskEnded(task.to_owned()));
        }

        if arrival.scheduled {
            let time = entry.time();
            let mut ended = Vec::new();

            for prompt in self
                .prompts
                .values()
                .filter(|prompt| prompt.is_last_at(time))
            {
                if prompt.has_run(arrival, file)? {
                    ended.push(prompt.id.clone());
                }
            }

            self.add(place, Event::PromptArrived(time));

            for prompt in ended {
                self.add_end(place, entry, Event::PromptEnded(prompt));
            }
        }

        Ok(())
    }

    fn note_entry(&mut self, place: u64, entry: &Entry<'_>, file: &File) -> io::Result<()> {
        self.messages.extend(Message::of(entry, place));

        for (number, call) in (0..).zip(entry.calls()) {
            let line = place;

            self.note_call(CallPlace { line, number }, &call, entry);
        }

        for result in entry.results() {
            self.note_result(place, &result, entry);
        }

        if let Some(arrival) = entry.arrival() {
            self.note_arrival(place, &arrival, entry, file)?;
        }

        if let Some(kept) = entry.kept_prompts() {
            self.add_end(place, entry, Event::PromptsKept(kept));
        }

        Ok(())
    }
}

impl Findings for Contents {
    fn note(&mut self, place: u64, line: &Line<'_>, file: &File) -> io::Result<()> {
        self.stops.note(place, line, file)?;

        match line {
            Line::Entry(entry) | Line::Unfinished(Some(entry)) => {
                self.note_entry(place, entry, file)
            }
            Line::Blank | Line::Broken | Line::Unfinished(None) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::index::event::Awaited;
    use crate::testing;
    use crate::time;

    fn contents(lines: &[String]) -> Contents {
        testing::found(&(lines.join("\n") + "\n"))
    }

    fn events(lines: &[String]) -> Vec<Event> {
        let events = contents(lines).events;

        events.into_iter().map(|(_, event)| event).collect()
    }

    /// The first call on the line at byte `line`.
    fn place(line: usize) -> CallPlace {
        CallPlace {
            line: line as u64,
            number: 0,
        }
    }

    /// The IDs of the scheduled prompts that are left after these lines.
    fn prompts(lines: &[String]) -> Vec<String> {
        contents(lines).prompts.into_keys().collect()
    }

    #[test]
    fn note_follows_a_background_task_from_its_call_on() {
        let notification = r#"{"type": "user", "uuid": "m4", "message": {"content": "<task-notification><task-id>b7fe</task-id>"}}"#;
        let lines = [
            r#"{"uuid": "m1"}"#.to_owned(),
            testing::call("m2", "1", "Bash", r#""command": "make""#),
            testing::result("m3", "1", 1, "Command running in background with ID: b7fe"),
            notification.to_owned(),
            testing::call("m5", "2", "TaskStop", r#""task_id": "c8""#),
        ];

        let first = lines[0].len() + 1;
        let second = first + lines[1].len() + 1;
        let third = second + lines[2].len() + 1;
        let fourth = third + lines[3].len() + 1;

        assert_eq!(
            contents(&lines).events,
            [
                (
                    second as u64,
                    Event::TaskStarted {
                        task: "b7fe".to_owned(),
                        call: place(first),
                    }
                ),
                (third as u64, Event::TaskEnded("b7fe".to_owned())),
                (fourth as u64, Event::TaskEnded("c8".to_owned())),
            ]
        );
    }

    #[test]
    fn note_keeps_nothing_of_a_call_that_starts_nothing() {
        let lines = [
            testing::call("m1", "1", "Bash", r#""command": "make""#),
            testing::call("m2", "2", "Read", r#""file_path": "/srv/a""#),
            testing::result("m3", "1", 1, "ok"),
            testing::result("m4", "2", 1, "Command running in background with ID: b7fe"),
        ];

        let contents = contents(&lines);

        assert!(contents.events.is_empty());
        assert!(contents.open_calls.is_empty());
    }

    #[test]
    fn note_remembers_a_call_until_its_result() {
        let lines = [
            testing::call("m1", "1", "Bash", r#""command": "make""#),
            testing::call("m2", "2", "Read", ""),
        ];

        let open: Vec<(String, Awaited)> = contents(&lines)
            .open_calls
            .into_iter()
            .map(|(id, call)| (id, call.awaited))
            .collect();

        assert_eq!(
            open,
            [
                ("toolu_1".to_owned(), Awaited::Start(Background::Command)),
                ("toolu_2".to_owned(), Awaited::Nothing),
            ]
        );
        assert_eq!(
            events(&[testing::result("m3", "1", 1, "ok")]),
            [Event::Answered("toolu_1".to_owned())]
        );
    }

    #[test]
    fn note_tells_a_subagents_call_its_id_and_who_resumes_it() {
        let resumed = r#"{\"resumedAgentId\": \"a1b2\"}"#;
        let lines = [
            testing::call("m1", "1", "Agent", r#""description": "Review""#),
            testing::result("m2", "1", 1, "Async agent launched. agentId: a1b2"),
            testing::call("m3", "2", "SendMessage", r#""summary": "Look again""#),
            testing::result("m4", "2", 1, resumed),
        ];

        let agent = || "a1b2".to_owned();
        let third = lines[0].len() + lines[1].len() + 2;

        assert_eq!(
            events(&lines),
            [
                Event::AgentCalled("toolu_1".to_owned()),
                Event::AgentRan {
                    agent: agent(),
                    call: place(0),
                },
                Event::TaskStarted {
                    task: agent(),
                    call: place(0),
                },
                Event::AgentResumed {
                    agent: agent(),
                    call: place(third),
                },
            ]
        );
    }

    #[test]
    fn note_takes_a_change_to_the_task_list_once_its_accepted() {
        let plan = "mcp__ccd_turn__update_plan";
        let refused = testing::result("m4", "2", 1, "no")
            .replace(r#""content": "no""#, r#""content": "no", "is_error": true"#);
        let lines = [
            testing::call("m1", "1", plan, r#""items": []"#),
            testing::call("m2", "2", plan, r#""advance": true"#),
            testing::call("m3", "3", "mcp__ccd_turn__wrap_up", ""),
            refused,
            testing::result("m5", "1", 1, "ok"),
        ];

        assert_eq!(
            events(&lines),
            [
                Event::WrappedUp,
                Event::PlanChanged {
                    call: place(0),
                    is_whole: true,
                },
            ]
        );
    }

    #[test]
    fn note_tells_a_scheduled_prompt_and_when_it_expires() {
        let lines = testing::schedule(
            "0a",
            "check",
            "Scheduled recurring job 0a. Auto-expires after 3 days",
        );

        assert_eq!(
            events(&lines),
            [Event::PromptSet(ScheduledPrompt {
                id: "0a".to_owned(),
                call: place(0),
                is_recurring: true,
                expires: time::parse_as_utc("2026-12-04T12:00"),
            })]
        );
    }

    #[test]
    fn note_ends_a_prompt_with_its_last_run() {
        let [one_call, one_result] =
            testing::schedule("01", "check the build", "Scheduled one-shot task 01");
        let [many_call, many_result] = testing::schedule(
            "02",
            "check",
            "Scheduled recurring job 02. Auto-expires after 3 days",
        );

        let mut lines = vec![one_call, one_result, many_call, many_result];
        lines.push(testing::run("m1", 2, "check the tests"));
        assert_eq!(prompts(&lines), ["01", "02"]);

        lines.push(testing::run("m2", 3, "check the build"));
        assert_eq!(prompts(&lines), ["02"]);

        lines.push(testing::run("m3", 4, "check"));
        assert!(prompts(&lines).is_empty());

        let arrivals: Vec<Event> = events(&lines).split_off(2);
        let arrived =
            |day: u32| Event::PromptArrived(time::parse_as_utc(&format!("2026-12-{day:02}T12:00")));

        assert_eq!(
            arrivals,
            [
                arrived(2),
                arrived(3),
                Event::PromptEnded("01".to_owned()),
                arrived(4),
                Event::PromptEnded("02".to_owned()),
            ]
        );
    }

    #[test]
    fn note_ends_a_prompt_that_is_deleted_or_left_out_of_a_snapshot() {
        let mut lines: Vec<String> = ["01", "02", "03"]
            .iter()
            .flat_map(|id| testing::schedule(id, "check", &format!("Scheduled one-shot task {id}")))
            .collect();

        lines.push(testing::call("m1", "9", "CronDelete", r#""id": "02""#));
        assert_eq!(prompts(&lines), ["01", "03"]);

        lines.push(testing::snapshot("m2", "03"));
        assert_eq!(prompts(&lines), ["03"]);
    }

    #[test]
    fn note_passes_over_a_run_and_a_snapshot_from_before_a_prompt_was_set() {
        let mut lines = vec![
            testing::run("m1", 1, "check"),
            testing::snapshot("m2", "00"),
        ];
        lines.extend(testing::schedule(
            "01",
            "check",
            "Scheduled one-shot task 01",
        ));
        lines.extend_from_within(..2);

        assert_eq!(prompts(&lines), ["01"]);
    }

    #[test]
    fn note_keeps_no_text_that_a_call_gives_as_an_id() {
        let ends = |id: &str| {
            let lines = [
                testing::call("m1", "1", "TaskStop", &format!(r#""task_id": "{id}""#)),
                testing::call("m2", "2", "CronDelete", &format!(r#""id": "{id}""#)),
            ];

            contents(&lines).events.len()
        };

        assert_eq!(ends("b7f-e_2"), 2);
        assert_eq!(ends("the key is b7f"), 0);
    }

    #[test]
    fn note_has_a_message_for_each_that_the_transcript_gives() {
        let lines = [
            testing::call("m1", "1", "Read", ""),
            r#"{"type": "summary"}"#.to_owned(),
            testing::call("m1", "1", "Read", ""),
        ];

        let contents = contents(&lines);
        let places: Vec<u64> = contents
            .messages
            .iter()
            .map(|message| message.place)
            .collect();
        let third = (lines[0].len() + lines[1].len() + 2) as u64;

        assert_eq!(places, [0, third]);
        assert_eq!(contents.message_at(third), contents.messages.last());
        assert_eq!(contents.message_at(1), None);
    }

    #[test]
    fn load_gives_back_all_of_it() {
        for seed in 0..50 {
            let contents: Contents = testing::found(&testing::story(seed, 200));
            let saved = postcard::to_extend(&contents, Vec::new()).unwrap();

            assert_eq!(postcard::from_bytes(&saved), Ok(contents), "{seed}");
        }
    }
}
