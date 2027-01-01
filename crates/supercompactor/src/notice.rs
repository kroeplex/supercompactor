//! Tells whoever asked for it of each new stop. A notice is due from before the stop's mark is
//! in the store until then, whatever becomes of the process in between. None says anything of
//! what was said in the session.

use std::io;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::time::Duration;
use std::time::Instant;

use crate::command_line::CommandLine;
use crate::json::Builder;
use crate::json::Json;
use crate::marks::Marks;
use crate::marks::Verdict;
use crate::name::Slug;
use crate::name::Subject;
use crate::process;
use crate::process::Ends;
use crate::record::Evidence;
use crate::record::Mark;
use crate::record::State;
use crate::record::Text;
use crate::store::Store;
use crate::time;

/// The directory in git's own that has an empty file for each notice that's due.
const DUE: &str = "supercompactor-notices";

/// How long a command that's told of a new stop may take.
const LONGEST: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(60)
};

/// The state of a mark that stands, from before marks had reasons.
const FLAGGED: &str = "flagged";

/// The times of some stops, the earliest first, without those that aren't known.
fn times<'a>(stops: &[&'a Evidence]) -> Vec<&'a str> {
    let mut times: Vec<_> = stops
        .iter()
        .map(|stop| stop.time.as_str())
        .filter_map(|text| Some((time::parse_as_utc(text)?, text)))
        .collect();
    times.sort();

    times.into_iter().map(|(_, text)| text).collect()
}

/// What a command is told of a mark. With `is_old`, it's by the names from before marks had
/// reasons.
fn describe(subject: &Subject, mark: &Mark, is_held: bool, is_old: bool) -> Json {
    let stops: Vec<&Evidence> = mark
        .evidence
        .iter()
        .filter(|evidence| ![Slug::HOLD, Slug::MARK].contains(&evidence.kind))
        .collect();
    let times = times(&stops);
    let time = |time: Option<&&str>| time.map_or_else(Json::null, |time| Json::text(time));

    let state = match mark.state {
        State::Contaminated if is_old => FLAGGED,
        state => state.name(),
    };

    let mut json = Builder::default();
    json.text("subject", subject.as_str());
    json.text("session", mark.session.as_str());

    if !is_old {
        json.text("reason", mark.reason.as_str());
    }

    json.text("state", state);
    json.add("count", &Json::number(stops.len()));
    json.add("first", &time(times.first()));
    json.add("last", &time(times.last()));
    json.add("held", &Json::boolean(is_held));

    json.finish()
}

/// Why a command wasn't told of a new stop, or didn't take it well.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("the {option} command {problem}")]
pub struct Unreported {
    pub option: &'static str,
    pub problem: String,
}

/// Runs `command` with `told` on its stdin.
fn tell(command: &CommandLine, told: &Json) -> Result<(), String> {
    let deadline = Instant::now() + LONGEST;

    let finished = process::run(command.command(), told.as_str().into(), Ends::Group, || {
        Instant::now() >= deadline
    });

    match finished {
        Ok(Some(finished)) if finished.status.success() => Ok(()),
        Ok(Some(finished)) => {
            let outcome = finished.outcome("it");

            Err(format!(
                "failed: {outcome}: {}",
                process::tail(&finished.error())
            ))
        }
        Ok(None) => Err(format!("took longer than {} s", LONGEST.as_secs())),
        Err(error) => Err(format!("can't be run: {error}")),
    }
}

/// The commands that are told of each new stop.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Listeners {
    pub on_contamination: Option<CommandLine>,

    /// Told by the names from before marks had reasons.
    pub on_flag: Option<CommandLine>,
}

impl Listeners {
    fn is_empty(&self) -> bool {
        self.on_contamination.is_none() && self.on_flag.is_none()
    }

    /// Tells them of a mark that lists a new stop, and whether it holds its session.
    fn tell(&self, subject: &Subject, mark: &Mark, is_held: bool) -> Vec<Unreported> {
        [
            ("--on-contamination", &self.on_contamination, false),
            ("--on-flag", &self.on_flag, true),
        ]
        .into_iter()
        .filter_map(|(option, command, is_old)| {
            let told = describe(subject, mark, is_held, is_old);
            let problem = tell(command.as_ref()?, &told).err()?;

            Some(Unreported { option, problem })
        })
        .collect()
    }
}

/// There's no telling whether a notice is due, or no keeping that it is.
#[derive(Debug, thiserror::Error)]
#[error("{}: {error}", .path.display())]
pub struct Unkept {
    path: PathBuf,
    error: io::Error,
}

/// The notice of new stops in a session. Two programs that deliver it at once both do, so one
/// can come twice.
#[derive(Debug)]
pub struct Notice<'a> {
    listeners: &'a Listeners,
    subject: &'a Subject,
    session: &'a Text,

    /// The file that's there while it's due.
    due: PathBuf,
}

impl<'a> Notice<'a> {
    pub fn new(
        store: &Store,
        listeners: &'a Listeners,
        subject: &'a Subject,
        session: &'a Text,
    ) -> Self {
        let topic = Slug::of_marks(session.as_str(), &Slug::REFUSAL);

        Self {
            listeners,
            subject,
            session,
            due: store
                .directory()
                .join(DUE)
                .join(subject.as_str())
                .join(topic.as_str()),
        }
    }

    fn unkept(&self, error: io::Error) -> Unkept {
        Unkept {
            path: self.due.clone(),
            error,
        }
    }

    /// Makes the notice due, if anyone is to be told. That's for before the mark with the stop
    /// is added to the store.
    pub fn prepare(&self) -> Result<(), Unkept> {
        let keep = || {
            std::fs::create_dir_all(self.due.parent().unwrap_or(&self.due))?;
            std::fs::write(&self.due, b"")
        };

        if self.listeners.is_empty() {
            Ok(())
        } else {
            keep().map_err(|error| self.unkept(error))
        }
    }

    /// Tells of the session's mark, which is the latest in `marks`, if that's due. It's done
    /// then, whatever a command makes of it.
    pub fn deliver(&self, marks: &Marks<'_>) -> Result<Vec<Unreported>, Unkept> {
        let is_due = !self.listeners.is_empty()
            && self.due.try_exists().map_err(|error| self.unkept(error))?;

        let mark = marks.latest(self.session).filter(|_| is_due);
        let is_held = matches!(marks.judge(self.session), Verdict::Held { .. });

        let problems = mark.map_or_else(Vec::new, |mark| {
            self.listeners.tell(self.subject, mark, is_held)
        });

        if is_due {
            std::fs::remove_file(&self.due)
                .or_else(|error| match error.kind() {
                    // Another program delivered it too.
                    ErrorKind::NotFound => Ok(()),
                    _ => Err(error),
                })
                .map_err(|error| self.unkept(error))?;
        }

        Ok(problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::holding::Setting;
    use crate::log::Log;
    use crate::log::OfBranch;
    use crate::record::Extra;
    use crate::testing::Repo;
    use crate::time::Moment;

    fn text(text: &str) -> Text {
        Text::parse(text).unwrap()
    }

    fn alpha() -> Subject {
        Subject::parse("alpha").unwrap()
    }

    fn mark(state: State, times: &[&str]) -> Mark {
        Mark {
            session: text("local_1"),
            reason: Slug::REFUSAL,
            state,
            evidence: times
                .iter()
                .map(|time| Evidence {
                    message: text("m1"),
                    time: text(time),
                    transcript: text("t1"),
                    kind: Slug::REPLY,
                    extra: Extra::default(),
                })
                .collect(),
            by: None,
        }
    }

    #[test]
    fn describe_says_when_the_stops_were_in_their_own_order() {
        let times = [
            "2026-12-02T12:00:00.5Z",
            "unknown",
            "2026-12-02T12:30:00+01:00",
            "2026-12-02T13:00:00Z",
        ];
        let told = |mark: &Mark, is_old| describe(&alpha(), mark, true, is_old).to_string();

        assert_eq!(
            told(&mark(State::Contaminated, &times), false),
            concat!(
                r#"{"subject":"alpha","session":"local_1","reason":"refusal""#,
                r#","state":"contaminated","count":4,"first":"2026-12-02T12:30:00+01:00""#,
                r#","last":"2026-12-02T13:00:00Z","held":true}"#
            )
        );
        assert_eq!(
            told(&mark(State::Contaminated, &["unknown"]), true),
            concat!(
                r#"{"subject":"alpha","session":"local_1","state":"flagged","count":1"#,
                r#","first":null,"last":null,"held":true}"#
            )
        );
        assert!(told(&mark(State::LooksClean, &[]), true).contains(r#""state":"looks_clean""#));

        let free = describe(&alpha(), &mark(State::Contaminated, &[]), false, false);

        assert!(free.to_string().ends_with(r#""held":false}"#));
    }

    #[test]
    fn describe_counts_only_stops() {
        let mut mark = mark(
            State::Contaminated,
            &[
                "2026-12-02T11:00:00Z",
                "2026-12-02T12:00:00Z",
                "2026-12-02T13:00:00Z",
            ],
        );
        mark.evidence[0].kind = Slug::MARK;
        mark.evidence[2].kind = Slug::HOLD;

        let told = describe(&alpha(), &mark, true, false).to_string();

        assert!(
            told.contains(concat!(
                r#""count":1,"first":"2026-12-02T12:00:00Z""#,
                r#","last":"2026-12-02T12:00:00Z""#
            )),
            "{told}"
        );
    }

    #[test]
    fn tell_runs_each_command_and_says_what_went_wrong() {
        let tree = tempfile::tempdir().unwrap();
        let file = |name: &str| tree.path().join(name);
        let keep = |name: &str| {
            let script = format!("cat > {}", file(name).display());

            Some(CommandLine {
                program: "sh".to_owned(),
                arguments: vec!["-c".to_owned(), script],
            })
        };
        let tell = |listeners: &Listeners| {
            listeners.tell(&alpha(), &mark(State::Contaminated, &[]), false)
        };

        let both = Listeners {
            on_contamination: keep("marks"),
            on_flag: keep("flags"),
        };
        assert_eq!(tell(&both), []);

        let read = |name: &str| std::fs::read_to_string(file(name)).unwrap();
        assert!(read("marks").contains(r#""reason":"refusal","state":"contaminated""#));
        assert!(read("flags").contains(r#""state":"flagged""#));

        assert_eq!(tell(&Listeners::default()), []);

        // One that fails doesn't keep the other from being told.
        let problem = |command: &str| {
            std::fs::remove_file(file("flags")).unwrap();

            let listeners = Listeners {
                on_contamination: Some(CommandLine::parse(command).unwrap()),
                on_flag: keep("flags"),
            };
            let problems = tell(&listeners);

            assert!(file("flags").exists());
            assert_eq!(problems.len(), 1, "{problems:?}");

            problems[0].to_string()
        };

        assert_eq!(
            problem("sh -c 'echo No >&2; exit 3'"),
            "the --on-contamination command failed: it exited 3: No"
        );
        assert!(problem("/no/such/command").contains("can't be run"));
        assert!(problem("sleep 60").contains("took longer than 1 s"));
    }

    #[test]
    fn deliver_tells_what_was_due_once_and_only_then() {
        let repo = Repo::new();
        let store = Store::open(repo.path()).unwrap();
        let told = repo.path().join("told");
        let listeners = Listeners {
            on_contamination: Some(CommandLine {
                program: "sh".to_owned(),
                arguments: vec!["-c".to_owned(), format!("cat >> {}", told.display())],
            }),
            on_flag: None,
        };

        let marked = mark(State::Contaminated, &["2026-12-02T12:00:00Z"]).to_record(
            &alpha(),
            &text("team"),
            Moment::parse("2026-12-02T13:00:00Z").unwrap(),
        );
        let log = Log::new(vec![OfBranch {
            name: "main".into(),
            contents: Ok(marked.to_json().as_str().into()),
        }]);
        let setting: Setting = Ok(None);
        let marks = Marks::new(&log, &setting);

        let (subject, session) = (alpha(), text("local_1"));
        let notice = Notice::new(&store, &listeners, &subject, &session);
        let count = || std::fs::read_to_string(&told).map_or(0, |told| told.matches('{').count());

        assert_eq!(notice.deliver(&marks).unwrap(), []);
        assert_eq!(count(), 0);

        notice.prepare().unwrap();

        // Whoever isn't to tell anyone leaves it to those who are.
        let nobody = Listeners::default();
        let other = Notice::new(&store, &nobody, &subject, &session);
        other.deliver(&marks).unwrap();

        for _ in 0..2 {
            assert_eq!(notice.deliver(&marks).unwrap(), []);
            assert_eq!(count(), 1);
        }

        other.prepare().unwrap();
        notice.deliver(&marks).unwrap();

        assert_eq!(count(), 1);
    }

    #[test]
    fn deliver_is_done_without_a_mark_to_tell_of() {
        let repo = Repo::new();
        let store = Store::open(repo.path()).unwrap();
        let listeners = Listeners {
            on_contamination: None,
            on_flag: Some(CommandLine::parse("false").unwrap()),
        };
        let (subject, session) = (alpha(), text("local_1"));
        let notice = Notice::new(&store, &listeners, &subject, &session);
        let (log, setting) = (Log::default(), Ok(None));

        notice.prepare().unwrap();

        assert!(notice.due.exists());
        assert_eq!(notice.deliver(&Marks::new(&log, &setting)).unwrap(), []);
        assert!(!notice.due.exists());
    }
}
