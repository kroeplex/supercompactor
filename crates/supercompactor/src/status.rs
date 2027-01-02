//! Whether each subject's records keep up with its session, and what of that needs a person.

mod driving;
mod judged;
mod render;
mod traced;

use std::collections::BTreeSet;

use chrono::DateTime;
use chrono::TimeDelta;
use chrono::Utc;

use crate::drive::state::StateDirectory;
use crate::files::Unreadable;
use crate::history::times::Times;
use crate::history::work::Words;
use crate::history::work::Work;
use crate::holding::Holding;
use crate::index::cache::Cache;
use crate::listing::ListedMark;
use crate::log::AllLogs;
use crate::marks::Overview;
use crate::name::Subject;
use crate::origin::Origins;
use crate::projects::Listing;
use crate::projects::Projects;
use crate::record::State;
use crate::scan;
use crate::secrets::Raw;
use crate::session::Records;
use crate::status::driving::Current;
use crate::status::driving::Driving;
use crate::status::judged::Followed;
pub use crate::status::render::to_table;
use crate::status::traced::Progress;
use crate::store::StoreError;
use crate::time::Moment;

/// What's shown in place of a held session's own words.
const HIDDEN: &str = "(hidden)";

/// How a subject stands, by the first of these that applies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Condition {
    /// Nothing drives it.
    Stopped,

    /// What was tried last failed.
    Failing,

    /// A turn that ended a while ago hasn't been read.
    Behind,

    /// There's no telling.
    Unknown,

    Ok,
}

/// What subjects are judged by.
#[derive(Debug)]
pub struct Sources {
    /// The logs of all subjects, as any could have a mark on a session.
    pub logs: Result<AllLogs, StoreError>,

    /// Since when marked sessions are held, by those logs too.
    pub holding: Holding,

    /// Whose the transcripts are, by those logs.
    pub origins: Origins,

    pub sessions: Records,
    pub projects: Projects,

    /// What the projects held a moment ago.
    pub listing: Result<Listing, Unreadable>,

    pub cache: Cache,
    pub now: Moment,

    /// How long a turn can go unread.
    pub stale: TimeDelta,
}

/// Takes the words out of what a session left open that are to stay out of view: all of them if
/// it's held, and else those from before a person last cleared it, or from who knows when.
fn hide(work: &mut Work, is_held: bool, cleared: Option<DateTime<Utc>>) {
    let is_early = |words: &Words| {
        cleared.is_some_and(|cleared| words.written.is_none_or(|written| written < cleared))
    };

    for words in work.words_mut().filter(|words| is_held || is_early(words)) {
        words.text = Raw::new(HIDDEN.to_owned());
    }
}

/// How a subject stands.
#[derive(Clone, Debug)]
pub struct Status {
    pub subject: Subject,
    pub condition: Condition,

    /// Since when that's so, if it's anything that needs a person and if that's known. For a
    /// subject that's behind, it's since when its oldest unread turn has been too old, so it moves
    /// on as turns are read.
    pub since: Option<DateTime<Utc>>,

    /// What its state directory says, if it has one.
    pub driving: Option<Driving>,

    /// Whether its current session is held. If none is named on this computer, it could be any, so
    /// this is true if one of them is held or could be, and else `None`.
    pub is_held: Option<bool>,

    /// When its session's turns ended, if that can be read.
    pub times: Option<Times>,

    /// What its session's latest turn left open, without the words that are to stay out of view.
    pub work: Work,

    /// When its latest record was written.
    pub last_record: Option<Moment>,

    /// The marks on its sessions: its own, and those of other subjects that hold one. Those that
    /// hold their session come first, and the cleared ones last, as a program may go by the first
    /// that it finds for a session.
    pub marks: Vec<ListedMark>,

    /// What's missing, can't be read, or needs an explanation.
    pub notes: Vec<String>,
}

impl Status {
    /// Whether the subject has a session, and there's no telling which one, so that any could be
    /// held.
    pub fn is_session_unknown(&self) -> bool {
        self.driving
            .as_ref()
            .is_some_and(|driving| driving.current == Current::Unknown)
    }

    /// One mark for each session, which has what every mark on it says.
    fn joined_marks(&self) -> Vec<ListedMark> {
        let mut joined: Vec<ListedMark> = Vec::new();

        for mark in &self.marks {
            let same = joined
                .iter_mut()
                .find(|same| same.overview.session == mark.overview.session);

            if let Some(same) = same {
                same.overview = same.overview.clone().joined_with(&mark.overview);
                same.transcripts.extend(mark.transcripts.iter().cloned());
            } else {
                joined.push(mark.clone());
            }
        }

        joined
    }
}

impl Sources {
    /// How a subject stands by its state directory and its session's times, and since when.
    fn judge_condition(
        &self,
        driving: Option<&Driving>,
        times: Option<&Times>,
    ) -> (Condition, Option<DateTime<Utc>>) {
        let pending = times.and_then(|times| {
            if times.found {
                times.oldest_unread
            } else {
                times.last_turn_end
            }
        });

        let is_behind = pending.is_some_and(|ended| self.now.time() - ended > self.stale);

        match driving {
            Some(driving) if !driving.is_running => (Condition::Stopped, driving.stopped_since),
            Some(driving) if driving.is_failing => (Condition::Failing, driving.failing_since),
            _ if is_behind => (
                Condition::Behind,
                // If the last message that was read isn't found, neither is the oldest unread turn.
                times
                    .and_then(|times| times.oldest_unread)
                    .and_then(|ended| ended.checked_add_signed(self.stale)),
            ),
            _ if times.is_none() => (Condition::Unknown, None),
            _ => (Condition::Ok, None),
        }
    }

    /// How `subject` stands, whose state directory is `state`, if it has one.
    pub fn check(&self, subject: &Subject, state: Option<&StateDirectory>) -> Status {
        let mut notes = Vec::new();
        let driving = state.map(|state| Driving::read(state, &mut notes));

        if driving.is_none() {
            notes.push("no state directory".to_owned());
        }

        let session = driving.as_ref().and_then(|driving| driving.current.id());
        let cursor = driving
            .as_ref()
            .and_then(|driving| driving.cursor.as_deref());

        let traced = session.map(|session| self.trace(session));
        let traced = traced.unwrap_or_default();
        let history = traced.history();

        let Progress {
            times,
            mut work,
            notes: of_transcripts,
            is_unreadable,
        } = session
            .map(|_| traced.progress(&history, cursor))
            .unwrap_or_default();

        let current = session.map(|session| Followed {
            session,
            history: &history,
            is_unreadable,
        });

        let is_known = driving
            .as_ref()
            .is_none_or(|driving| driving.current != Current::Unknown);

        let mut judged = self.judge(subject, current, is_known);
        judged.marks.sort_by_key(|mark| {
            let Overview { state, is_held, .. } = &mark.overview;

            (!is_held, *state == State::Cleared)
        });

        let is_held = match session {
            Some(session) => Some(judged.is_held(&scan::name(session))),
            None => judged.is_any_held().then_some(true),
        };
        hide(&mut work, is_held == Some(true), judged.cleared);

        let (condition, since) = self.judge_condition(driving.as_ref(), times.as_ref());

        // Two things can need the same file.
        let mut seen = BTreeSet::new();
        notes.extend(of_transcripts);
        notes.extend(judged.notes);
        notes.retain(|note| seen.insert(note.clone()));

        Status {
            subject: subject.clone(),
            condition,
            since,
            driving,
            is_held,
            times,
            work,
            last_record: judged.last_record,
            marks: judged.marks,
            notes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::slice;
    use std::sync::Arc;

    use chrono::DateTime;
    use chrono::Datelike;

    use crate::drive::state;
    use crate::drive::state::Locking;
    use crate::environment::NoHome;
    use crate::holding::Setting;
    use crate::log::Log;
    use crate::log::OfBranch;
    use crate::marks::Hold;
    use crate::projects::Projects;
    use crate::record::Text;
    use crate::testing;
    use crate::time;

    /// The record of the session `local_1`.
    const RECORD: &str = "sessions/a/b/local_1.json";

    /// The transcript of that session.
    const TRANSCRIPT: &str = "projects/p/t1.jsonl";

    /// A subagent's transcript of `t2`.
    const SUBAGENT: &str = "projects/p/t2/subagents/agent-1.jsonl";

    /// A computer on which `alpha` is the subject of the session `local_1`, and a store.
    struct Computer {
        tree: tempfile::TempDir,

        /// The lines of each subject's log.
        logs: BTreeMap<Subject, String>,

        setting: fn() -> Setting,

        /// What the projects held when they were listed, if that's a while ago.
        listing: Option<Listing>,
    }

    impl Computer {
        /// One where the session has a transcript with these lines, and is held since before it
        /// started if it was stopped.
        fn new(lines: &[String]) -> Self {
            let computer = Self {
                tree: tempfile::tempdir().unwrap(),
                logs: BTreeMap::new(),
                setting: || Ok(time::parse("2026-12-01T00:00:00Z")),
                listing: None,
            };

            computer.write(RECORD, r#"{"sessionId": "local_1", "cliSessionId": "t1"}"#);
            computer.write(TRANSCRIPT, &(lines.join("\n") + "\n"));
            computer.write_state(state::SESSION, "local_1");

            computer
        }

        fn path(&self, path: &str) -> PathBuf {
            self.tree.path().join(path)
        }

        fn write(&self, path: &str, text: &str) {
            testing::write(&self.path(path), text);
        }

        /// Writes this file of the state directory of `alpha`.
        fn write_state(&self, name: &str, text: &str) {
            self.write(&format!("states/alpha/{name}"), text);
        }

        /// The same computer, if the log of `subject` has these lines.
        fn with_log(mut self, subject: &str, lines: &[String]) -> Self {
            self.logs
                .insert(Subject::parse(subject).unwrap(), lines.join("\n"));

            self
        }

        /// How `alpha` stands on the last day of December, if this is what the store's logs give.
        fn check_by(&self, logs: Result<AllLogs, StoreError>) -> Status {
            let projects = Projects(self.path("projects"));

            let sources = Sources {
                holding: Holding::in_store(
                    &(self.setting)(),
                    logs.as_ref().unwrap_or(&AllLogs::default()),
                ),
                origins: logs.as_ref().map(Origins::of).unwrap_or_default(),
                logs,
                sessions: Records::Directory(self.path("sessions")),
                listing: self.listing.clone().map_or_else(|| projects.list(), Ok),
                projects,
                cache: Cache(None),
                now: Moment::new(time::parse("2026-12-31T00:00:00Z").unwrap()).unwrap(),
                stale: TimeDelta::minutes(15),
            };

            let state = StateDirectory::new(&self.path("states/alpha"));

            sources.check(&Subject::parse("alpha").unwrap(), state.as_ref())
        }

        fn check(&self) -> Status {
            let log = |lines: &String| {
                Log::new(vec![OfBranch {
                    name: "main".into(),
                    contents: Ok(lines.clone().into_bytes()),
                }])
            };

            let logs = self.logs.iter();

            self.check_by(Ok(AllLogs::new(
                logs.map(|(subject, lines)| (subject.clone(), log(lines)))
                    .collect(),
            )))
        }
    }

    /// A record of a mark on `session` at one o'clock on this day, for the reply `message`.
    fn mark(day: u32, session: &str, state: &str, message: &str) -> String {
        format!(
            concat!(
                r#"{{"time":"2026-12-{day:02}T13:00:00Z","subject":"alpha","type":"contaminated""#,
                r#","topic":"stopped","title":"Stopped","text":"A reply.","audience":"team""#,
                r#","session":"{session}","reason":"refusal","state":"{state}","by":"Ada""#,
                r#","evidence":[{{"message":"{message}","time":"2026-12-02T12:00:00Z""#,
                r#","transcript":"t1"}}]}}"#
            ),
            day = day,
            session = session,
            state = state,
            message = message
        )
    }

    /// A record of what was read in this session's transcript `t8`.
    fn summary(session: &str) -> String {
        format!(
            concat!(
                r#"{{"time":"2026-12-02T13:00:00Z","subject":"alpha","type":"summary""#,
                r#","topic":"work","title":"Work","text":"Work.","audience":"team""#,
                r#","source":{{"session":"{session}","transcript":"t8"}}}}"#
            ),
            session = session
        )
    }

    fn transcripts(mark: &ListedMark) -> Vec<&str> {
        mark.transcripts.iter().map(Text::as_str).collect()
    }

    /// A record that marked sessions are held since the first of December.
    fn switch_on() -> String {
        concat!(
            r#"{"time":"2026-12-01T00:00:00Z","subject":"alpha","type":"holding""#,
            r#","topic":"holding","title":"On","text":"On.","audience":"team""#,
            r#","enforce_from":"2026-12-01T00:00:00Z"}"#
        )
        .to_owned()
    }

    /// The lines of a session whose first turn was stopped.
    fn stopped() -> Vec<String> {
        vec![testing::prompt("m1", 1), testing::stopped_reply("m2", 2)]
    }

    /// The lines of a session that wasn't stopped.
    fn finished() -> Vec<String> {
        vec![testing::prompt("m1", 1), testing::last_reply("m2", 2)]
    }

    /// Each mark's session and state, whether it holds the session, and how many records it has.
    fn marks(status: &Status) -> Vec<(&str, State, bool, usize)> {
        let overviews = status.marks.iter().map(|mark| &mark.overview);

        let mut marks: Vec<_> = overviews
            .map(|mark| {
                let records = mark.history.len();

                (mark.session.as_str(), mark.state, mark.is_held, records)
            })
            .collect();
        marks.sort_by_key(|(session, ..)| *session);

        marks
    }

    #[test]
    fn check_holds_a_session_whose_stop_isnt_recorded() {
        let mut computer = Computer::new(&stopped());

        assert_eq!(
            marks(&computer.check()),
            [("local_1", State::Contaminated, true, 0)]
        );

        // Nothing is held until that's switched on.
        computer.setting = || Ok(None);

        assert_eq!(marks(&computer.check()), []);

        computer.setting = || Err(Arc::new(NoHome.into()));

        assert_eq!(
            marks(&computer.check()),
            [("local_1", State::Contaminated, true, 0)]
        );
    }

    #[test]
    fn check_says_since_when_its_held_by_what_isnt_recorded() {
        let again = [testing::prompt("m3", 3), testing::stopped_reply("m4", 4)];
        let lines = [stopped(), again.to_vec()].concat();
        let recorded = mark(2, "local_1", "contaminated", "m2").replace(r#","by":"Ada""#, "");
        let time = |text| time::parse(text).unwrap();

        // When the latest record is from, and when each time starts that the session is held for.
        let held = |status: &Status| {
            let mark = &status.marks[0].overview;
            let starts: Vec<_> = mark.holds.iter().map(|hold| hold.start).collect();

            (mark.since, starts)
        };

        // The stop that's recorded is from before sessions were held, and so doesn't count.
        let mut computer = Computer::new(&lines);
        computer.setting = || Ok(time::parse("2026-12-03T00:00:00Z"));

        assert_eq!(
            held(&computer.check()),
            (DateTime::UNIX_EPOCH, vec![time("2026-12-02T11:00:00Z")])
        );

        let marked = computer.with_log("alpha", &[recorded]);
        let status = marked.check();

        assert_eq!(marks(&status), [("local_1", State::Contaminated, true, 1)]);
        assert_eq!(
            held(&status),
            (
                time("2026-12-02T13:00:00Z"),
                vec![time("2026-12-02T11:00:00Z")]
            )
        );
    }

    #[test]
    fn check_shows_a_mark_as_recorded_beside_a_stop_that_isnt() {
        let again = [testing::prompt("m3", 3), testing::stopped_reply("m4", 4)];
        let lines = [stopped(), again.to_vec()].concat();
        let contaminated = mark(2, "local_1", "contaminated", "m2");
        let cleared = mark(3, "local_1", "cleared", "m2");

        let marked = Computer::new(&lines).with_log("alpha", slice::from_ref(&contaminated));
        let status = marked.check();

        assert_eq!(marks(&status), [("local_1", State::Contaminated, true, 1)]);
        assert_eq!(status.marks[0].overview.evidence.len(), 1);

        // The clear is from before the second stop, which it doesn't list.
        let log = [contaminated, cleared];
        let free = Computer::new(&stopped()).with_log("alpha", &log);
        let held = Computer::new(&lines).with_log("alpha", &log);

        assert_eq!(
            marks(&free.check()),
            [("local_1", State::Cleared, false, 2)]
        );
        assert_eq!(
            marks(&held.check()),
            [("local_1", State::Contaminated, true, 2)]
        );
    }

    #[test]
    fn check_hides_a_held_sessions_words() {
        let plan = testing::call(
            "p1",
            "1",
            "mcp__ccd_turn__update_plan",
            r#""items": [{"content": "Write it", "status": "in_progress"}]"#,
        );
        let accepted = testing::result("p2", "1", 1, "ok");
        let schedule = testing::schedule("01", "check the build", "Scheduled one-shot task 01");
        let last = testing::last_reply("m9", 3);
        let lines = [vec![plan, accepted], schedule.to_vec(), vec![last]].concat();

        let words = |lines: &[String]| {
            let work = Computer::new(lines).check().work;
            let awaited = &work.waits_on[0];

            [
                work.step.as_ref().unwrap().text.blank(),
                awaited.tool.clone(),
                awaited.detail.text.blank(),
            ]
        };

        let free = words(&lines);
        let held = words(&[stopped(), lines].concat());

        assert_eq!(free[0], "Write it");
        assert_ne!(free[2], HIDDEN);
        assert_eq!(held, [HIDDEN, &free[1], HIDDEN]);
    }

    #[test]
    fn check_hides_words_from_before_a_clear() {
        // A list whose one step is in progress, and a command in the background.
        let work = |day: u32| {
            let tools = [
                (
                    "mcp__ccd_turn__update_plan",
                    r#"{"items": [{"content": "Write it", "status": "in_progress"}]}"#,
                    "ok".to_owned(),
                ),
                (
                    "Bash",
                    r#"{"command": "make"}"#,
                    format!("Command running in background with ID: b{day}"),
                ),
            ];

            tools.into_iter().flat_map(move |(tool, input, result)| {
                let call = format!("b{day}-{tool}");
                let content = format!(
                    r#""content": [{{"type": "tool_use", "id": "toolu_{call}", "name": "{tool}", "input": {input}}}]"#
                );

                [
                    testing::message("assistant", &format!("call-{call}"), day, &content),
                    testing::result(&format!("result-{call}"), &call, day, &result),
                ]
            })
        };

        let session = |days: &[u32]| {
            let work = days.iter().copied().flat_map(work).collect();
            let lines = [stopped(), work, vec![testing::last_reply("m9", 9)]];

            Computer::new(&lines.concat())
        };

        let words = |computer: &Computer| {
            let Work { step, waits_on } = computer.check().work;
            let details = waits_on.into_iter().map(|awaited| awaited.detail);

            step.into_iter()
                .chain(details)
                .map(|words| words.text.blank())
                .collect::<Vec<_>>()
        };

        let cleared = [mark(4, "local_1", "cleared", "m2")];
        let clear = |days| session(days).with_log("alpha", &cleared);

        assert_eq!(words(&session(&[3])), [HIDDEN, HIDDEN]);
        assert_eq!(words(&clear(&[3])), [HIDDEN, HIDDEN]);
        assert_eq!(words(&clear(&[5])), ["Write it", "make"]);

        // The list as it was given last has the words of its steps.
        assert_eq!(words(&clear(&[3, 5])), ["Write it", HIDDEN, "make"]);

        // Words without a time could be from any.
        let untimed = session(&[5]).with_log("alpha", &cleared);
        let transcript = untimed.path(TRANSCRIPT);
        let text = std::fs::read_to_string(&transcript).unwrap();
        let time = r#""timestamp": "2026-12-05T12:00:00Z", "#;

        assert_eq!(text.matches(time).count(), 4);

        std::fs::write(&transcript, text.replace(time, "")).unwrap();

        assert_eq!(words(&untimed), [HIDDEN, HIDDEN]);

        // Nothing is out of view before sessions are held.
        let mut free = clear(&[3]);
        free.setting = || Ok(None);

        assert_eq!(words(&free), ["Write it", "make"]);
    }

    #[test]
    fn check_judges_every_session_with_a_mark() {
        let cleared = mark(3, "local_2", "cleared", "m2");
        let computer = |lines: &[String]| {
            let computer = Computer::new(&finished());
            computer.write(
                "sessions/a/b/local_2.json",
                r#"{"sessionId": "local_2", "cliSessionId": "t2"}"#,
            );
            computer.write("projects/p/t2.jsonl", &(lines.join("\n") + "\n"));

            computer.with_log("alpha", slice::from_ref(&cleared))
        };

        let again = vec![testing::prompt("m3", 4), testing::stopped_reply("m4", 4)];
        let free = [("local_2", State::Cleared, false, 1)];

        assert_eq!(marks(&computer(&stopped()).check()), free);

        // It was stopped again, which nothing has recorded.
        let status = computer(&[stopped(), again].concat()).check();

        assert_eq!(marks(&status), [("local_2", State::Contaminated, true, 1)]);
        assert!(!status.marks[0].overview.is_unreadable);

        // Another subject's mark holds it.
        let other = [mark(3, "local_2", "contaminated", "m2")];
        let status = computer(&stopped()).with_log("beta", &other).check();

        assert_eq!(
            marks(&status),
            [
                ("local_2", State::Contaminated, true, 1),
                ("local_2", State::Cleared, false, 1)
            ]
        );
        assert_eq!(
            status.notes,
            ["no cursor", "local_2 is held by a mark of beta"]
        );

        // Its transcript isn't on this computer, so its marks are all there is.
        let elsewhere = computer(&stopped());
        std::fs::remove_file(elsewhere.path("projects/p/t2.jsonl")).unwrap();

        assert_eq!(marks(&elsewhere.check()), free);
        assert_eq!(elsewhere.check().notes, ["no cursor"]);
    }

    #[cfg(unix)]
    #[test]
    fn check_holds_a_marked_session_whose_transcript_cant_be_read() {
        let computer =
            Computer::new(&finished()).with_log("alpha", &[mark(3, "local_2", "cleared", "m9")]);
        computer.write(
            "sessions/a/b/local_2.json",
            r#"{"sessionId": "local_2", "cliSessionId": "t2"}"#,
        );
        computer.write("projects/p/t2.jsonl", "");

        let Some(_locked) = testing::Locked::new(&computer.path("projects/p/t2.jsonl")) else {
            return;
        };

        let status = computer.check();

        assert_eq!(marks(&status), [("local_2", State::Contaminated, true, 1)]);
        assert!(status.notes[1].contains("t2.jsonl"), "{:?}", status.notes);
    }

    #[test]
    fn check_holds_a_session_that_was_cleared_for_another_subject() {
        // `turns` prints it, but the next scan for `alpha` records the stop.
        let computer =
            Computer::new(&stopped()).with_log("beta", &[mark(3, "local_1", "cleared", "m2")]);

        assert_eq!(
            marks(&computer.check()),
            [("local_1", State::Contaminated, true, 0)]
        );
    }

    #[test]
    fn check_holds_a_session_that_another_subjects_mark_holds() {
        let computer = |state: &str| {
            let log = [
                mark(3, "local_1", state, "m9"),
                mark(3, "local_2", state, "m9"),
            ];

            Computer::new(&finished()).with_log("beta", &log)
        };

        let held = computer("contaminated").check();

        assert_eq!(marks(&held), [("local_1", State::Contaminated, true, 1)]);
        assert!(
            held.notes
                .contains(&"local_1 is held by a mark of beta".to_owned())
        );

        let free = computer("cleared").check();

        assert_eq!(marks(&free), []);
        assert_eq!(free.notes, ["no cursor"]);

        // The other's is said too if the subject's own holds it, as it takes a clear of each.
        for day in [2, 4] {
            let session = format!("local_{}", day / 2);
            let of_subject = [mark(day, &session, "contaminated", "m9")];
            let held = computer("contaminated")
                .with_log("alpha", &of_subject)
                .check();
            let note = format!("{session} is held by a mark of beta");

            assert!(marks(&held).contains(&(session.as_str(), State::Contaminated, true, 1)));
            assert!(held.notes.contains(&note), "{:?}", held.notes);

            // Both have the same stop.
            let mut listed = held.marks.iter().map(|mark| &mark.overview);

            assert!(listed.all(|overview| overview.evidence.len() == 1));
        }
    }

    /// What's missing could also say that another transcript is one of these sessions'.
    #[test]
    fn check_says_once_that_another_subjects_log_cant_be_read() {
        let own = [
            mark(3, "local_1", "contaminated", "m9"),
            mark(3, "local_2", "contaminated", "m9"),
        ];

        let computer = Computer::new(&finished())
            .with_log("alpha", &own)
            .with_log("beta", &["{".to_owned()]);

        // That's also news if there's no telling for another reason which session it is.
        for current in ["local_1", ""] {
            computer.write_state(state::SESSION, current);
            let notes = computer.check().notes;
            let about = notes.iter().filter(|note| note.contains("line 1"));

            assert_eq!(about.count(), 1, "{notes:?}");
        }
    }

    #[test]
    fn check_holds_a_session_that_nothing_may_be_read_of() {
        let cleared = mark(3, "local_1", "cleared", "m9");

        // Only the store says that stopped sessions are held.
        let mut computer = Computer::new(&stopped()).with_log("beta", &[switch_on()]);
        computer.setting = || Ok(None);

        assert_eq!(
            marks(&computer.check()),
            [("local_1", State::Contaminated, true, 0)]
        );

        // The stop is cleared in the subject's log, but not in the other that has a mark.
        let of_subject = [switch_on(), mark(3, "local_1", "cleared", "m2")];
        let free = Computer::new(&stopped()).with_log("alpha", &of_subject);

        assert_eq!(
            marks(&free.check()),
            [("local_1", State::Cleared, false, 1)]
        );

        // A log without one says nothing of the session, and neither does one where it's cleared.
        let mut held = free
            .with_log("beta", &[cleared])
            .with_log("gamma", &[switch_on()])
            .with_log("delta", &of_subject);
        held.setting = || Ok(None);

        assert_eq!(
            marks(&held.check()),
            [
                ("local_1", State::Contaminated, true, 1),
                ("local_1", State::Cleared, false, 1)
            ]
        );
    }

    /// A program that looks for a session goes by the first entry that it finds.
    #[test]
    fn joined_marks_has_a_session_once_whoever_holds_it() {
        let of_other = |day: u32, transcript: &str| {
            let evidence =
                format!(r#""time":"2026-12-{day:02}T12:00:00Z","transcript":"{transcript}""#);

            mark(day, "local_1", "contaminated", &format!("m{day}")).replace(
                r#""time":"2026-12-02T12:00:00Z","transcript":"t1""#,
                &evidence,
            )
        };

        let check = |computer: &Computer| {
            let status = computer.check();

            Status {
                marks: status.joined_marks(),
                ..status
            }
        };

        let others = Computer::new(&finished())
            .with_log("beta", &[of_other(5, "t5")])
            .with_log("gamma", &[of_other(4, "t4")]);

        let status = check(&others);
        let held = |status: &Status| {
            let mut marks = status.marks.iter();

            marks.find(|mark| mark.overview.is_held).unwrap().clone()
        };
        let holds = |status: &Status| -> Vec<(u32, Option<u32>)> {
            let holds = held(status).overview.holds;

            holds
                .iter()
                .map(|hold| (hold.start.day(), hold.end.map(|end| end.day())))
                .collect()
        };

        assert_eq!(marks(&status), [("local_1", State::Contaminated, true, 1)]);
        assert_eq!(holds(&status), [(4, None), (5, None)]);
        assert_eq!(held(&status).overview.times().len(), 2);
        assert_eq!(transcripts(&held(&status)), ["t1", "t4", "t5"]);
        assert_eq!(
            status.notes[1..],
            [
                "local_1 is held by a mark of beta",
                "local_1 is held by a mark of gamma"
            ]
        );

        // What was recorded before the subject's own clear still isn't to be shown.
        let cleared = ["local_0", "local_1"].map(|session| mark(3, session, "cleared", "m2"));
        let status = check(&others.with_log("alpha", &cleared));

        assert_eq!(
            marks(&status),
            [
                ("local_0", State::Cleared, false, 1),
                ("local_1", State::Contaminated, true, 1)
            ]
        );
        assert_eq!(holds(&status), [(2, Some(3)), (4, None), (5, None)]);
        assert_eq!(held(&status).overview.times().len(), 3);
        assert_eq!(transcripts(&held(&status)), ["t1", "t4", "t5"]);
        assert!(!held(&status).overview.is_unreadable);

        // If it was stopped again, the others have still held it from before that.
        let of_subject = [
            mark(2, "local_1", "contaminated", "m2").replace(r#""by":"Ada","#, ""),
            mark(3, "local_1", "cleared", "m2"),
            of_other(6, "t1"),
        ];
        let computer = Computer::new(&finished()).with_log("alpha", &of_subject);
        let status = check(&computer.with_log("beta", &[of_other(5, "t5")]));

        assert_eq!(marks(&status), [("local_1", State::Contaminated, true, 3)]);
        assert_eq!(holds(&status), [(2, Some(3)), (5, None), (6, None)]);

        // One of them may say more than can be read.
        let unclear = Computer::new(&finished())
            .with_log("alpha", &[mark(3, "local_1", "cleared", "m2")])
            .with_log("beta", &[of_other(5, "t5").replace("refusal", "1 2")]);

        assert!(held(&check(&unclear)).overview.is_unreadable);

        // If there's no telling since when, that's so for both, and is said once.
        let doubtful = Computer::new(&finished())
            .with_log("alpha", &[mark(3, "local_1", "cleared", "m2")])
            .with_log("beta", &[of_other(5, "t5")]);
        std::fs::remove_file(doubtful.path(TRANSCRIPT)).unwrap();
        std::fs::create_dir(doubtful.path(TRANSCRIPT)).unwrap();

        assert_eq!(held(&check(&doubtful)).overview.holds, [Hold::WHOLE]);

        // Programs from before marks had reasons can't tell two of them apart.
        let of_two_reasons = Computer::new(&finished())
            .with_log("alpha", &[mark(3, "local_1", "cleared", "m2")])
            .with_log("beta", &[of_other(5, "t5").replace("refusal", "leak")]);
        let status = check(&of_two_reasons);

        assert_eq!(marks(&status), [("local_1", State::Contaminated, true, 1)]);
        assert_eq!(held(&status).overview.reason.as_str(), "leak");
        assert_eq!(held(&status).overview.times().len(), 2);
    }

    /// A reader leaves out what was recorded from them during the hold.
    #[test]
    fn check_lists_every_transcript_that_could_be_a_held_sessions() {
        // Only the subject's own log says what this was read from, and not whose that is for `t9`.
        let nameless = summary("local_1")
            .replace(r#""session":"local_1","#, "")
            .replace("t8", "t9");
        let other = summary("local_3").replace("t8", "t7");
        let unknown = summary("local_1").replace("t8", "unknown");
        let log = [summary("local_1"), nameless, other, unknown];

        let computer = || Computer::new(&finished()).with_log("alpha", &log);
        let listed = |computer: &Computer| -> Vec<String> {
            let marks = computer.check().marks;
            let transcripts = marks.iter().flat_map(transcripts);

            transcripts.map(str::to_owned).collect()
        };

        assert_eq!(marks(&computer().check()), []);

        for of_beta in [
            mark(3, "local_1", "contaminated", "m2"),
            "{not json".to_owned(),
        ] {
            let held = computer().with_log("beta", &[of_beta]);

            assert_eq!(listed(&held), ["t1", "t8"]);
        }

        let unreadable = computer();
        std::fs::remove_file(unreadable.path(TRANSCRIPT)).unwrap();
        std::fs::create_dir(unreadable.path(TRANSCRIPT)).unwrap();

        assert_eq!(listed(&unreadable), ["t1", "t8"]);

        // Without the app's record, nothing says that `t9` isn't the session's.
        let unknown = computer();
        unknown.write(RECORD, "{}");

        assert_eq!(listed(&unknown), ["t8", "t9"]);

        std::fs::remove_file(unknown.path(RECORD)).unwrap();
        let held = unknown.with_log("beta", &[mark(3, "local_1", "contaminated", "m2")]);

        assert_eq!(listed(&held), ["t1", "t8", "t9"]);
    }

    #[test]
    fn check_holds_every_session_if_the_log_cant_be_read() {
        let broken = "{not json".to_owned();
        let cleared = mark(3, "local_2", "cleared", "m9");
        let log = [cleared, summary("local_3"), broken.clone()];
        let computer = Computer::new(&finished()).with_log("alpha", &log);
        computer.write(
            "sessions/a/b/local_3.json",
            r#"{"sessionId": "local_3", "cliSessionId": "t9"}"#,
        );
        let status = computer.check();

        assert_eq!(
            marks(&status),
            [
                ("local_1", State::Contaminated, true, 0),
                ("local_2", State::Contaminated, true, 1),
                ("local_3", State::Contaminated, true, 0)
            ]
        );
        assert_eq!(status.notes.len(), 2, "{:?}", status.notes);
        assert!(status.notes[1].starts_with("records can't be read: "));

        // Nothing of them may be read, whichever transcript it's in.
        let of_third = status
            .marks
            .iter()
            .find(|mark| mark.overview.session.as_str() == "local_3")
            .unwrap();

        assert_eq!(transcripts(of_third), ["t8", "t9"]);

        // Another subject's log could have a mark on the current session.
        let computer = Computer::new(&finished()).with_log("beta", &[broken]);
        let status = computer.check();

        assert_eq!(marks(&status), [("local_1", State::Contaminated, true, 0)]);
        assert_eq!(status.notes.len(), 2, "{:?}", status.notes);
    }

    #[test]
    fn check_holds_every_session_if_theres_no_telling_which_is_current() {
        let log = [mark(3, "local_2", "cleared", "m9"), summary("local_3")];
        let computer = Computer::new(&finished()).with_log("alpha", &log);
        let session = computer.path("states/alpha/session");

        assert!(!computer.check().is_session_unknown());
        assert_eq!(computer.check().is_held, Some(false));

        for text in [&b"local 1"[..], b"", b"local_\xff"] {
            std::fs::write(&session, text).unwrap();
            let status = computer.check();

            assert!(status.is_session_unknown(), "{text:?}");
            assert_eq!(status.is_held, Some(true), "{text:?}");
            assert_eq!(status.notes.len(), 1, "{:?}", status.notes);
            assert_eq!(
                marks(&status),
                [
                    ("local_2", State::Contaminated, true, 1),
                    ("local_3", State::Contaminated, true, 0)
                ]
            );
        }

        // Without the file, there's no current one.
        std::fs::remove_file(&session).unwrap();
        let status = computer.check();

        assert!(!status.is_session_unknown());
        assert_eq!(status.is_held, None);
        assert_eq!(marks(&status), [("local_2", State::Cleared, false, 1)]);
        assert_eq!(status.notes, ["no session file"]);
    }

    /// It could be the session that's current on another computer.
    #[test]
    fn check_holds_a_session_that_isnt_named_if_any_could_be_held() {
        let unreadable = || "{".to_owned();
        let standing = || mark(3, "local_2", "contaminated", "m9");
        let cleared = || mark(3, "local_2", "cleared", "m9");

        for (log, is_held) in [
            (vec![standing()], Some(true)),
            (vec![unreadable()], Some(true)),
            (vec![cleared(), unreadable()], Some(true)),
            (vec![cleared()], None),
            (vec![], None),
        ] {
            let computer = Computer::new(&finished()).with_log("alpha", &log);
            std::fs::remove_file(computer.path("states/alpha/session")).unwrap();

            assert_eq!(computer.check().is_held, is_held, "{log:?}");
        }
    }

    /// A program may go by the first one.
    #[test]
    fn check_puts_the_mark_that_holds_a_session_before_others_on_it() {
        // Nobody decided on them, and only one is for a stop from since sessions are held.
        let of_stop = |day: u32, message: &str, reason: &str, stopped: &str| {
            mark(day, "local_1", "contaminated", message)
                .replace(r#","by":"Ada""#, "")
                .replace("refusal", reason)
                .replace("12-02T12", stopped)
        };
        let log = [
            of_stop(7, "m8", "refusal", "12-06T12"),
            of_stop(8, "m9", "leak", "12-02T12"),
        ];
        let mut computer = Computer::new(&finished()).with_log("alpha", &log);
        computer.setting = || Ok(time::parse("2026-12-05T00:00:00Z"));

        let status = computer.check();
        let reasons: Vec<(&str, bool)> = status
            .marks
            .iter()
            .map(|mark| (mark.overview.reason.as_str(), mark.overview.is_held))
            .collect();

        assert_eq!(reasons, [("refusal", true), ("leak", false)]);
    }

    /// A person can still decide to hold the session for it.
    #[test]
    fn to_table_shows_a_mark_that_stands_beside_one_that_was_cleared() {
        let standing = mark(3, "local_1", "contaminated", "m8").replace("refusal", "leak");
        let cleared = mark(4, "local_1", "cleared", "m9");
        let mut computer = Computer::new(&finished()).with_log("alpha", &[standing, cleared]);
        computer.setting = || Ok(None);

        let status = computer.check();

        assert_eq!(status.is_held, Some(false));
        assert!(to_table(&[status]).contains("marked (contaminated)"));
    }

    #[test]
    fn check_holds_a_session_if_its_mark_cant_be_read() {
        let unreadable = mark(3, "local_2", "cleared", "m9").replace("cleared", "1");
        let computer = Computer::new(&finished()).with_log("alpha", &[unreadable]);
        let status = computer.check();

        assert_eq!(marks(&status), [("local_2", State::Contaminated, true, 1)]);
        assert_eq!(
            status.notes,
            ["no cursor", "a mark on local_2 can't be read"]
        );
    }

    #[test]
    fn check_holds_a_marked_session_if_its_transcripts_arent_known() {
        let cleared = mark(3, "local_2", "cleared", "m9");
        let after_the_clear = summary("local_3")
            .replace("2026-12-02", "2026-12-04")
            .replace(r#""session":"local_3","#, "");
        let computer = Computer::new(&finished()).with_log("alpha", &[cleared, after_the_clear]);
        let status = computer.check();

        assert_eq!(marks(&status), [("local_2", State::Cleared, false, 1)]);
        assert!(!transcripts(&status.marks[0]).contains(&"t8"));

        let computer = computer.with_log("beta", &[mark(3, "local_2", "contaminated", "m2")]);
        let status = computer.check();

        assert_eq!(
            marks(&status),
            [
                ("local_2", State::Contaminated, true, 1),
                ("local_2", State::Cleared, false, 1)
            ]
        );
        assert!(transcripts(&status.marks[0]).contains(&"t8"));

        let computer = computer.with_log("beta", &[]);
        computer.write("sessions/a/b/local_2.json", "{}");
        let status = computer.check();

        assert_eq!(marks(&status), [("local_2", State::Contaminated, true, 1)]);
        assert!(transcripts(&status.marks[0]).contains(&"t8"));
        assert!(
            status.notes[1].contains("local_2.json"),
            "{:?}",
            status.notes
        );
    }

    #[test]
    fn check_holds_the_session_if_the_store_cant_be_read() {
        let computer = Computer::new(&finished());
        let status = computer.check_by(Err(StoreError::NoneCheckedOut));

        assert_eq!(marks(&status), [("local_1", State::Contaminated, true, 0)]);
        assert!(
            status
                .to_json()
                .to_indented()
                .contains(r#""unreadable": true"#)
        );
        assert_eq!(
            status.notes,
            [
                "no cursor".to_owned(),
                format!("records can't be read: {}", StoreError::NoneCheckedOut)
            ]
        );
    }

    #[test]
    fn check_holds_a_session_whose_record_cant_be_read() {
        let computer = Computer::new(&finished());
        computer.write(RECORD, "{}");
        let status = computer.check();

        assert_eq!(marks(&status), [("local_1", State::Contaminated, true, 0)]);
        assert_eq!(status.condition, Condition::Stopped);

        // The mark needs the same file, but it's said once.
        let marked = computer.with_log("alpha", &[mark(2, "local_1", "cleared", "m9")]);
        let status = marked.check();

        assert_eq!(marks(&status), [("local_1", State::Contaminated, true, 1)]);
        assert_eq!(status.notes.len(), 1, "{:?}", status.notes);
    }

    #[cfg(unix)]
    #[test]
    fn check_holds_a_session_of_which_a_file_cant_be_read() {
        for path in [RECORD, TRANSCRIPT] {
            let computer = Computer::new(&finished());

            let Some(_locked) = testing::Locked::new(&computer.path(path)) else {
                return;
            };

            let status = computer.check();

            assert_eq!(marks(&status), [("local_1", State::Contaminated, true, 0)]);
            assert!(status.times.is_none());
            assert_eq!(status.notes.len(), 1, "{:?}", status.notes);
        }
    }

    #[test]
    fn check_holds_no_session_for_a_transcript_that_isnt_there() {
        let computer = Computer::new(&finished());
        std::fs::remove_file(computer.path(TRANSCRIPT)).unwrap();
        let status = computer.check();

        assert_eq!(marks(&status), []);
        assert_eq!(status.notes.len(), 1, "{:?}", status.notes);
    }

    #[test]
    fn check_goes_by_what_is_there_if_the_current_transcript_isnt() {
        let cut_off = [testing::prompt("m1", 1), r#"{"type": "assis"#.to_owned()];
        let rewound =
            r#"{"sessionId": "local_1", "cliSessionId": "t2", "priorCliSessionIds": ["t1"]}"#;
        let ended = r#"{"sessionId": "local_1", "priorCliSessionIds": ["t1"]}"#;
        let computer = Computer::new(&finished());

        for (record, earlier, subagent, is_held) in [
            (rewound, stopped(), finished(), true),
            (rewound, cut_off.to_vec(), finished(), true),
            (rewound, finished(), stopped(), true),
            (rewound, finished(), finished(), false),
            (ended, stopped(), finished(), true),
            (ended, cut_off.to_vec(), finished(), true),
        ] {
            computer.write(RECORD, record);
            computer.write(TRANSCRIPT, earlier.join("\n").as_str());
            computer.write(SUBAGENT, &(subagent.join("\n") + "\n"));
            let status = computer.check();

            assert_eq!(!status.marks.is_empty(), is_held, "{earlier:?}, {record}");
            assert!(status.marks.iter().all(|mark| mark.overview.is_held));
            assert!(status.times.is_none());
            assert_eq!(status.notes.len(), 1, "{:?}", status.notes);
        }
    }

    #[test]
    fn check_finds_a_transcript_from_after_the_projects_were_listed() {
        let mut computer = Computer::new(&stopped());
        let transcript = computer.path(TRANSCRIPT);
        let aside = computer.path("aside");
        std::fs::rename(&transcript, &aside).unwrap();
        computer.listing = Projects(computer.path("projects")).list().ok();
        std::fs::rename(&aside, &transcript).unwrap();
        let status = computer.check();

        assert_eq!(marks(&status), [("local_1", State::Contaminated, true, 0)]);
        assert!(status.times.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn check_goes_on_if_a_state_file_cant_be_read() {
        let computer = Computer::new(&stopped());
        computer.write_state(state::CURSOR, "m1");

        let Some(_locked) = testing::Locked::new(&computer.path("states/alpha/cursor")) else {
            return;
        };

        let status = computer.check();

        assert_eq!(marks(&status), [("local_1", State::Contaminated, true, 0)]);
        assert!(status.notes[0].contains("states/alpha/cursor"));
    }

    /// Whether the subject is driven and since when it isn't are both in it.
    #[cfg(unix)]
    #[test]
    fn check_says_once_that_a_lock_file_cant_be_opened() {
        let computer = Computer::new(&finished());
        computer.write_state(state::CURSOR, "m2");
        std::os::unix::fs::symlink(state::LOCK, computer.path("states/alpha/driver")).unwrap();

        let status = computer.check();

        assert_eq!(status.notes.len(), 1, "{:?}", status.notes);
        assert!(status.notes[0].contains("states/alpha/driver"));
    }

    #[test]
    fn check_says_if_theres_no_telling_whether_somebody_stopped_a_subject() {
        let computer = Computer::new(&finished());
        std::fs::create_dir(computer.path("states/alpha/driver-stopped")).unwrap();
        let status = computer.check();

        assert_eq!(status.condition, Condition::Stopped);
        assert_eq!(status.notes.len(), 2, "{:?}", status.notes);
        assert!(status.notes[0].contains("driver-stopped"));
    }

    #[test]
    fn check_shows_an_error_only_of_a_subject_thats_driven() {
        let error = |files: &[&str]| {
            let computer = Computer::new(&finished());

            for name in files {
                computer.write_state(name, "it failed");
            }

            computer.check().driving.unwrap().error
        };

        assert_eq!(error(&[state::ERROR]), None);
        assert_eq!(error(&[state::CONFIG]), None);
        assert_eq!(
            error(&[state::ERROR, state::CONFIG]).as_deref(),
            Some("it failed")
        );

        let stopped = error(&[state::ERROR, state::CONFIG, state::STOPPED]).unwrap();

        assert!(
            stopped.starts_with("stopped it failed; to go on, run supercompactor resume --failed "),
            "{stopped}"
        );
        assert!(!stopped.ends_with("; it failed"), "{stopped}");

        // What came of its last call has yet to be stored, and that's what fails.
        let waiting = [state::ERROR, state::CONFIG, state::STOPPED, state::OUTCOME];
        let both = error(&waiting).unwrap();

        assert!(
            both.starts_with("stopped it failed; to go on, run "),
            "{both}"
        );
        assert!(both.ends_with("; it failed"), "{both}");
    }

    #[test]
    fn check_says_since_when_a_subject_is_stopped() {
        let since = |stop: Option<&str>, released: &str| {
            let computer = Computer::new(&finished());
            computer.write_state(state::CONFIG, "");
            computer.write_state(state::LOCK, released);
            computer.write_state(state::FAILING_SINCE, "2026-12-09T00:00:00Z");

            if let Some(stop) = stop {
                computer.write_state(state::STOPPED, stop);
            }

            let status = computer.check();

            assert_eq!(status.condition, Condition::Stopped);

            status.since.map(|time| time.to_rfc3339())
        };

        let released = "2026-12-10T00:00:00Z\n";
        let at_release = Some("2026-12-10T00:00:00+00:00".to_owned());

        assert_eq!(since(None, released), at_release);
        assert_eq!(since(Some("by a person"), released), at_release);
        assert_eq!(since(Some(""), released), at_release);

        // Nothing has driven it since then, whatever a person writes later.
        assert_eq!(
            since(Some("2026-12-11T00:00:00Z on holiday"), released),
            at_release
        );
        assert_eq!(
            since(Some("2026-12-08T00:00:00Z no answer"), released),
            Some("2026-12-08T00:00:00+00:00".to_owned())
        );

        // Whoever drove it was killed.
        assert_eq!(since(None, ""), None);
        assert_eq!(since(None, "4711"), None);
    }

    #[test]
    fn check_says_since_when_a_subject_is_failing_or_behind() {
        let since = |files: &[(&str, &str)]| {
            let computer = Computer::new(&finished());

            for (name, text) in files {
                computer.write_state(name, text);
            }

            let state = StateDirectory::new(&computer.path("states/alpha")).unwrap();
            let _locked = state.lock().unwrap();
            let status = computer.check();

            (status.condition, status.since.map(|time| time.to_rfc3339()))
        };

        // The turn ended at noon on the second, and can go unread for a quarter of an hour.
        let unread = (state::CURSOR, "m1");
        let error = (state::ERROR, "2026-12-09T00:00:00Z no answer");
        let first = (state::FAILING_SINCE, "2026-12-08T00:00:00Z");
        let at = |time: &str| Some(time.to_owned());

        assert_eq!(
            since(&[unread]),
            (Condition::Behind, at("2026-12-02T12:15:00+00:00"))
        );
        assert_eq!(
            since(&[unread, error, first]),
            (Condition::Failing, at("2026-12-08T00:00:00+00:00"))
        );

        // An earlier version only keeps the time of the last failure.
        assert_eq!(since(&[unread, error]), (Condition::Failing, None));

        // There's no telling which turn is the oldest.
        assert_eq!(since(&[(state::CURSOR, "gone")]), (Condition::Behind, None));
        assert_eq!(since(&[(state::CURSOR, "m2")]), (Condition::Ok, None));
    }

    #[cfg(unix)]
    #[test]
    fn check_says_that_a_subject_is_driven_by_whoever_has_its_lock() {
        let computer = Computer::new(&finished());
        let state = StateDirectory::new(&computer.path("states/alpha")).unwrap();
        let locked = state.lock().unwrap();
        let driving = computer.check().driving.unwrap();

        assert!(matches!(locked, Locking::Locked(_)));
        assert!(driving.is_running);
        assert!(driving.is_driven);
    }

    #[cfg(unix)]
    #[test]
    fn check_has_no_time_of_what_isnt_so() {
        let computer = Computer::new(&finished());
        let time = "2026-12-09T00:00:00Z";
        computer.write_state(state::FAILING_SINCE, time);

        let state = StateDirectory::new(&computer.path("states/alpha")).unwrap();
        let _locked = state.lock().unwrap();

        // The program that drives it has yet to see this.
        computer.write_state(state::STOPPED, time);

        let driving = computer.check().driving.unwrap();

        assert_eq!((driving.stopped_since, driving.failing_since), (None, None));
    }

    #[test]
    fn to_table_says_below_it_what_a_person_has_to_know() {
        let computer =
            Computer::new(&finished()).with_log("alpha", &[mark(3, "local_1", "cleared", "m9")]);
        computer.write_state(state::CURSOR, "m2");

        // There's nothing of it, and no empty line either.
        assert_eq!(to_table(&[computer.check()]).lines().count(), 2);

        let plan = testing::call(
            "p1",
            "1",
            "mcp__ccd_turn__update_plan",
            r#""items": [{"content": "Write it", "status": "in_progress"}]"#,
        );
        let lines = [
            plan,
            testing::result("p2", "1", 1, "ok"),
            testing::last_reply("m9", 3),
        ];
        let table = to_table(&[Computer::new(&lines).check()]);
        let below: Vec<&str> = table.lines().skip(2).collect();

        assert_eq!(
            below,
            [
                "",
                "alpha: no cursor",
                "alpha: left in progress: Write it (waiting on: nothing)"
            ]
        );
    }
}
