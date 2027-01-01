//! Tells whoever asked for it of each new stop. A notice is kept in the store from before the
//! stop's mark is, until a command was told and took it well, whatever becomes of the process in
//! between. None says anything of what was said in the session.

use std::collections::BTreeSet;
use std::io;
use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use chrono::Utc;

use crate::command_line::CommandLine;
use crate::files;
use crate::files::Place;
use crate::files::Unreadable;
use crate::json::Builder;
use crate::json::Json;
use crate::json::Object;
use crate::marks::Marks;
use crate::marks::Verdict;
use crate::name::Slug;
use crate::name::Subject;
use crate::process;
use crate::process::Ends;
use crate::process::RunError;
use crate::record::Evidence;
use crate::record::Mark;
use crate::record::State;
use crate::record::Text;
use crate::store::Store;
use crate::time;

/// The directory in git's own that has the notices that are due, in one for each subject.
const DUE: &str = "supercompactor-notices";

/// The extension of a notice's file. Any other file there is one that's still being written.
const EXTENSION: &str = "json";

/// How many notices this process has kept, which tells their files apart.
static KEPT: AtomicU64 = AtomicU64::new(0);

/// How long a command that's told of a new stop may take.
const LONGEST: Duration = if cfg!(test) {
    Duration::from_secs(4)
} else {
    Duration::from_secs(60)
};

/// By which names a command is told of a mark.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Names {
    Current,

    /// Those from before marks had reasons.
    Earlier,
}

/// The earlier name of the state of a mark that stands.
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

/// What a command is told of a mark.
fn describe(subject: &Subject, mark: &Mark, is_held: bool, names: Names) -> Json {
    let stops: Vec<&Evidence> = mark
        .evidence
        .iter()
        .filter(|evidence| ![Slug::HOLD, Slug::MARK].contains(&evidence.kind))
        .collect();
    let times = times(&stops);
    let time = |time: Option<&&str>| time.map_or_else(Json::null, |time| Json::text(time));

    let state = match mark.state {
        State::Contaminated if names == Names::Earlier => FLAGGED,
        state => state.name(),
    };

    let mut json = Builder::default();
    json.text("subject", subject.as_str());
    json.text("session", mark.session.as_str());

    if names == Names::Current {
        json.text("reason", mark.reason.as_str());
    }

    json.text("state", state);
    json.add("count", &Json::number(stops.len()));
    json.add("first", &time(times.first()));
    json.add("last", &time(times.last()));
    json.add("held", &Json::boolean(is_held));

    json.finish()
}

/// What went wrong with a notice. If it's kept, it's still due.
#[derive(Debug, thiserror::Error)]
pub enum NoticeError {
    /// It's delivered all the same, if this process isn't killed before.
    #[error("the notice of a new stop can't be kept in {}", .path.display())]
    Unkept {
        path: PathBuf,
        #[source]
        error: io::Error,
    },

    #[error("there's no telling which notices are due")]
    Unreadable(#[from] Unreadable),

    #[error("{} isn't a notice", .0.display())]
    Invalid(PathBuf),

    /// It was delivered, and will be again.
    #[error("{} can't be removed", .path.display())]
    Unremoved {
        path: PathBuf,
        #[source]
        error: io::Error,
    },

    #[error("the {option} command {program} can't be run")]
    Unrun {
        option: &'static str,
        program: String,
        #[source]
        error: RunError,
    },

    /// The outcome ends with the end of what it wrote to stderr.
    #[error("the {option} command failed: {outcome}")]
    Failed {
        option: &'static str,
        outcome: String,
    },

    #[error("the {option} command took longer than {} s", LONGEST.as_secs())]
    TookTooLong { option: &'static str },

    #[error("the {option} command was ended, as this program had to end")]
    Ended { option: &'static str },
}

/// A command that's told of each new stop.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Listener {
    /// The option that it was given by.
    option: &'static str,
    command: CommandLine,
    names: Names,
}

impl Listener {
    /// Runs the command with `told` on its stdin. It's ended once `is_over` says so.
    fn tell(&self, told: &Json, is_over: &dyn Fn() -> bool) -> Result<(), NoticeError> {
        let option = self.option;
        let deadline = Instant::now() + LONGEST;

        let finished = process::run(
            self.command.command(),
            told.as_str().into(),
            Ends::Group,
            || is_over() || Instant::now() >= deadline,
        );

        match finished {
            Ok(Some(finished)) if finished.status.success() => Ok(()),
            Ok(Some(finished)) => {
                let outcome = [finished.outcome("it"), process::tail(&finished.error())];

                Err(NoticeError::Failed {
                    option,
                    outcome: outcome.join(": ").trim_end_matches(": ").to_owned(),
                })
            }
            Ok(None) if is_over() => Err(NoticeError::Ended { option }),
            Ok(None) => Err(NoticeError::TookTooLong { option }),
            Err(error) => Err(NoticeError::Unrun {
                option,
                program: self.command.program.clone(),
                error,
            }),
        }
    }
}

/// The commands that are told of each new stop.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Listeners(Vec<Listener>);

impl Listeners {
    /// Those of `--on-contamination` and of `--on-flag`, which goes by the names from before marks
    /// had reasons.
    pub fn new(on_contamination: Option<CommandLine>, on_flag: Option<CommandLine>) -> Self {
        let listeners = [
            ("--on-contamination", on_contamination, Names::Current),
            ("--on-flag", on_flag, Names::Earlier),
        ];

        Self(
            listeners
                .into_iter()
                .filter_map(|(option, command, names)| {
                    Some(Listener {
                        option,
                        command: command?,
                        names,
                    })
                })
                .collect(),
        )
    }
}

/// A notice that's due.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Due {
    /// The option whose command is to be told.
    option: String,
    session: Text,

    /// The messages of the stops that it's of.
    stops: BTreeSet<String>,

    /// Its file, or `None` if it couldn't be kept.
    path: Option<PathBuf>,
}

impl Due {
    fn to_json(&self) -> Json {
        let mut json = Builder::default();
        json.text("option", &self.option);
        json.text("session", self.session.as_str());
        json.add(
            "stops",
            &Json::array(self.stops.iter().map(|stop| Json::text(stop))),
        );

        json.finish()
    }

    /// The one that the file at `path` has, by its `contents`.
    fn parse(path: &Path, contents: &[u8]) -> Option<Self> {
        let object = Object::parse(contents)?;
        let text = |key| Some(object.get(key)?.text()?.into_owned());
        let stops = object.get("stops")?.items()?;

        Some(Self {
            option: text("option")?,
            session: Text::parse(&text("session")?)?,
            stops: stops
                .into_iter()
                .map(|stop| stop.text().map(Into::into))
                .collect::<Option<_>>()?,
            path: Some(path.to_path_buf()),
        })
    }

    /// Whether it's of stops in the session of `mark`, and this lists each of them. Until the mark
    /// of a new stop is in the store, it may not.
    fn is_of(&self, mark: &Mark) -> bool {
        let listed: BTreeSet<&str> = mark
            .evidence
            .iter()
            .map(|stop| stop.message.as_str())
            .collect();

        self.session == mark.session && self.stops.iter().all(|stop| listed.contains(stop.as_str()))
    }

    /// Whether it's for the same command and of the same stops as `other`.
    fn is_same(&self, other: &Self) -> bool {
        (&self.option, &self.session, &self.stops) == (&other.option, &other.session, &other.stops)
    }

    /// Removes its file, once it was delivered. Another program may have done so.
    fn remove(&self) -> Result<(), NoticeError> {
        let removed = self
            .path
            .as_ref()
            .map(|path| (path, std::fs::remove_file(path)));

        match removed {
            Some((path, Err(error))) if error.kind() != ErrorKind::NotFound => {
                Err(NoticeError::Unremoved {
                    path: path.clone(),
                    error,
                })
            }
            _ => Ok(()),
        }
    }
}

/// The notice at `place`, or `None` if another program has delivered it meanwhile.
fn read(place: &Place) -> Result<Option<Due>, NoticeError> {
    let path = place.path();
    let invalid = || NoticeError::Invalid(path.to_path_buf());

    place
        .read()?
        .map(|contents| Due::parse(path, &contents).ok_or_else(invalid))
        .transpose()
}

/// The notices of new stops in a subject's sessions. One can come twice, such as if two programs
/// deliver it at once.
#[derive(Debug)]
pub struct Notices<'a> {
    listeners: &'a Listeners,
    subject: &'a Subject,

    /// The session in which there are new stops.
    session: Text,

    /// The directory with the subject's notices.
    directory: PathBuf,

    /// Those that couldn't be kept in a file, and so are due only for as long as this is there.
    unkept: Vec<Due>,
}

impl<'a> Notices<'a> {
    pub fn new(
        store: &Store,
        listeners: &'a Listeners,
        subject: &'a Subject,
        session: &Text,
    ) -> Self {
        Self {
            listeners,
            subject,
            session: session.clone(),
            directory: store.directory().join(DUE).join(subject.as_str()),
            unkept: Vec::new(),
        }
    }

    /// Writes a notice to a file of its own.
    fn keep(&self, due: &Due) -> Result<(), NoticeError> {
        let number = KEPT.fetch_add(1, Ordering::Relaxed);
        let now = Utc::now().timestamp_micros();
        let name = format!("{now}-{}-{number}.{EXTENSION}", std::process::id());
        let path = self.directory.join(name);

        std::fs::create_dir_all(&self.directory)
            .and_then(|()| files::save(&path, due.to_json().as_str()))
            .map_err(|error| NoticeError::Unkept { path, error })
    }

    /// The subject's notices that are due, and what went wrong with reading them.
    fn read_due(&self) -> (Vec<Due>, Vec<NoticeError>) {
        let mut due = self.unkept.clone();
        let mut problems = Vec::new();

        let places = match Place::new(&self.directory).inside() {
            Ok(places) => places,
            Err(error) => {
                problems.push(error.into());

                Vec::new()
            }
        };
        let is_notice = |place: &&Place| {
            place
                .path()
                .extension()
                .is_some_and(|extension| extension == EXTENSION)
        };

        for place in places.iter().filter(is_notice) {
            match read(place) {
                Ok(read) => due.extend(read),
                Err(problem) => problems.push(problem),
            }
        }

        (due, problems)
    }

    /// Makes a notice of `stops` due for each command, if there are any. That's for before the mark
    /// that lists them is in the store.
    pub fn prepare(&mut self, stops: &[Text]) -> Vec<NoticeError> {
        let mut problems = Vec::new();

        // The mark may not have got into the store the last time. What can't be read isn't said
        // here, but once they're delivered.
        let (known, _) = self.read_due();

        for listener in self.listeners.0.iter().filter(|_| !stops.is_empty()) {
            let due = Due {
                option: listener.option.to_owned(),
                session: self.session.clone(),
                stops: stops.iter().map(|stop| stop.as_str().to_owned()).collect(),
                path: None,
            };

            let is_kept = known.iter().any(|known| known.is_same(&due));

            if !is_kept && let Err(problem) = self.keep(&due) {
                problems.push(problem);
                self.unkept.push(due);
            }
        }

        problems
    }

    /// Whether there may be anything to deliver, also if that can't be told.
    pub fn are_due(&self) -> bool {
        let kept = Place::new(&self.directory).inside();
        let is_any_kept = kept.map_or(true, |places| !places.is_empty());

        !self.listeners.0.is_empty() && (is_any_kept || !self.unkept.is_empty())
    }

    /// Tells each command of `mark`, if one of these notices is for it and of stops that this lists.
    fn tell(
        &mut self,
        due: &[Due],
        mark: &Mark,
        is_held: bool,
        is_over: &dyn Fn() -> bool,
    ) -> Vec<NoticeError> {
        let mut problems = Vec::new();

        for listener in &self.listeners.0 {
            let due: Vec<&Due> = due
                .iter()
                .filter(|due| due.option == listener.option && due.is_of(mark))
                .collect();

            let told = (!due.is_empty() && !is_over()).then(|| {
                let told = describe(self.subject, mark, is_held, listener.names);

                listener.tell(&told, is_over)
            });

            match told {
                Some(Ok(())) => {
                    problems.extend(due.iter().filter_map(|due| due.remove().err()));
                    self.unkept.retain(|kept| !due.contains(&kept));
                }
                Some(Err(problem)) => problems.push(problem),
                None => {}
            }
        }

        problems
    }

    /// Tells the commands of each session's mark, which is the latest in `marks`, if that's due. The
    /// subject can have moved on to another session since. A notice that a command didn't take well
    /// stays due for the next time, and so does what's left once `is_over` says to end.
    pub fn deliver(&mut self, marks: &Marks<'_>, is_over: &dyn Fn() -> bool) -> Vec<NoticeError> {
        let mut problems = Vec::new();

        if !self.listeners.0.is_empty() {
            let (due, unread) = self.read_due();
            problems.extend(unread);

            let sessions: BTreeSet<&Text> = due.iter().map(|due| &due.session).collect();

            for mark in sessions
                .into_iter()
                .filter_map(|session| marks.latest(session))
            {
                let is_held = matches!(marks.judge(&mark.session), Verdict::Held { .. });

                problems.extend(self.tell(&due, mark, is_held, is_over));
            }
        }

        problems
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::holding::Holding;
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
            lists_all: false,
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
        let told = |mark: &Mark, names| describe(&alpha(), mark, true, names).to_string();

        assert_eq!(
            told(&mark(State::Contaminated, &times), Names::Current),
            concat!(
                r#"{"subject":"alpha","session":"local_1","reason":"refusal""#,
                r#","state":"contaminated","count":4,"first":"2026-12-02T12:30:00+01:00""#,
                r#","last":"2026-12-02T13:00:00Z","held":true}"#
            )
        );
        assert_eq!(
            told(&mark(State::Contaminated, &["unknown"]), Names::Earlier),
            concat!(
                r#"{"subject":"alpha","session":"local_1","state":"flagged","count":1"#,
                r#","first":null,"last":null,"held":true}"#
            )
        );
        assert!(
            told(&mark(State::LooksClean, &[]), Names::Earlier)
                .contains(r#""state":"looks_clean""#)
        );

        let free = describe(
            &alpha(),
            &mark(State::Contaminated, &[]),
            false,
            Names::Current,
        );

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

        let told = describe(&alpha(), &mark, true, Names::Current).to_string();

        assert!(
            told.contains(concat!(
                r#""count":1,"first":"2026-12-02T12:00:00Z""#,
                r#","last":"2026-12-02T12:00:00Z""#
            )),
            "{told}"
        );
    }

    /// A command that runs this script.
    fn script(script: &str) -> CommandLine {
        CommandLine {
            program: "sh".to_owned(),
            arguments: vec!["-c".to_owned(), script.to_owned()],
        }
    }

    /// A store, whose directory also has what the commands were told.
    struct World {
        repo: Repo,
        store: Store,
    }

    impl World {
        fn new() -> Self {
            let repo = Repo::new();
            let store = Store::open(repo.path()).unwrap();

            Self { repo, store }
        }

        /// A command that adds what it's told to the file `name`.
        fn keep(&self, name: &str) -> CommandLine {
            script(&format!("cat >> {}", self.repo.path().join(name).display()))
        }

        /// How often the command that adds to the file `name` was told.
        fn count(&self, name: &str) -> usize {
            std::fs::read_to_string(self.repo.path().join(name))
                .map_or(0, |told| told.matches('{').count())
        }

        /// How many notices are due.
        fn count_due(&self) -> usize {
            Place::new(&self.store.directory().join(DUE).join("alpha"))
                .inside()
                .unwrap()
                .len()
        }

        /// Makes a notice of these stops in `local_1` due for the commands.
        fn prepare(&self, listeners: &Listeners, stops: &[&str]) {
            let stops: Vec<Text> = stops.iter().map(|stop| text(stop)).collect();
            let (subject, session) = (alpha(), text("local_1"));
            let mut notices = Notices::new(&self.store, listeners, &subject, &session);

            assert_eq!(notices.prepare(&stops).len(), 0);
        }

        /// Delivers what's due if this session's mark lists these stops, and says what went wrong.
        fn deliver(&self, listeners: &Listeners, session: &str, stops: &[&str]) -> Vec<String> {
            let (subject, session) = (alpha(), text(session));
            let mut notices = Notices::new(&self.store, listeners, &subject, &session);
            let log = log_of(&session, stops);

            notices
                .deliver(&Marks::new(&log, &Holding::NEVER), &|| false)
                .into_iter()
                .map(|problem| chain(&problem))
                .collect()
        }
    }

    /// An error and its causes.
    fn chain(error: &dyn std::error::Error) -> String {
        let causes = std::iter::successors(Some(error), |error| error.source());

        causes
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(": ")
    }

    /// A log with a mark on `session` that lists these stops, or an empty one without any.
    fn log_of(session: &Text, stops: &[&str]) -> Log {
        let mut mark = mark(
            State::Contaminated,
            &vec!["2026-12-02T12:00:00Z"; stops.len()],
        );
        mark.session = session.clone();

        for (evidence, stop) in mark.evidence.iter_mut().zip(stops) {
            evidence.message = text(stop);
        }

        let record = mark.to_record(
            &alpha(),
            &text("team"),
            Moment::parse("2026-12-02T13:00:00Z").unwrap(),
        );
        let lines = if stops.is_empty() {
            String::new()
        } else {
            record.to_json().as_str().to_owned()
        };

        Log::new(vec![OfBranch {
            name: "main".into(),
            contents: Ok(lines.into()),
        }])
    }

    #[test]
    fn deliver_tells_each_command_once() {
        let world = World::new();
        let listeners = Listeners::new(Some(world.keep("marks")), Some(world.keep("flags")));

        // Nothing is due yet.
        assert_eq!(world.deliver(&listeners, "local_1", &["m1"]), [""; 0]);
        assert_eq!(world.count("marks"), 0);

        world.prepare(&listeners, &["m1"]);

        for _ in 0..2 {
            assert_eq!(world.deliver(&listeners, "local_1", &["m1"]), [""; 0]);
            assert_eq!((world.count("marks"), world.count("flags")), (1, 1));
        }

        let read = |name: &str| std::fs::read_to_string(world.repo.path().join(name)).unwrap();

        assert!(read("marks").contains(r#""reason":"refusal","state":"contaminated""#));
        assert!(read("flags").contains(r#""state":"flagged""#));
        assert_eq!(world.count_due(), 0);
    }

    #[test]
    fn deliver_leaves_what_isnt_its_own() {
        let world = World::new();
        let listeners = Listeners::new(Some(world.keep("marks")), None);
        world.prepare(&listeners, &["m1", "m2"]);

        for (listeners, session, stops) in [
            // The mark isn't in the store yet, or not with each stop.
            (&listeners, "local_1", &[][..]),
            (&listeners, "local_1", &["m1"]),
            (&listeners, "local_2", &["m1", "m2"]),
            (&Listeners::default(), "local_1", &["m1", "m2"]),
            (
                &Listeners::new(None, Some(world.keep("marks"))),
                "local_1",
                &["m1", "m2"],
            ),
        ] {
            assert_eq!(world.deliver(listeners, session, stops), [""; 0]);
            assert_eq!(world.count("marks"), 0, "{session} {stops:?}");
            assert_eq!(world.count_due(), 1, "{session} {stops:?}");
        }

        world.deliver(&listeners, "local_1", &["m1", "m2", "m3"]);

        assert_eq!(world.count("marks"), 1);
    }

    #[test]
    fn deliver_tells_of_each_session_by_itself() {
        let world = World::new();
        let listeners = Listeners::new(Some(world.keep("marks")), None);
        let (subject, sessions) = (alpha(), [text("local_1"), text("local_2")]);
        let logs = sessions.each_ref().map(|session| log_of(session, &["m1"]));

        // A session and its fork have the same stop, and the subject has moved on from both.
        for session in &sessions {
            let mut notices = Notices::new(&world.store, &listeners, &subject, session);

            assert_eq!(notices.prepare(&[text("m1")]).len(), 0);
        }

        let now = text("local_3");
        let mut notices = Notices::new(&world.store, &listeners, &subject, &now);

        // The mark of the second isn't in the store yet.
        for (log, count) in logs.iter().zip(1..) {
            assert_eq!(
                notices
                    .deliver(&Marks::new(log, &Holding::NEVER), &|| false)
                    .len(),
                0
            );
            assert_eq!(
                (world.count("marks"), world.count_due()),
                (count, 2 - count)
            );
        }
    }

    #[test]
    fn prepare_keeps_only_one_of_the_same_stops() {
        let world = World::new();
        let listeners = Listeners::new(Some(world.keep("marks")), Some(world.keep("flags")));

        for (stops, count) in [(&["m1"][..], 2), (&["m1"], 2), (&["m1", "m2"], 4)] {
            world.prepare(&listeners, stops);

            assert_eq!(world.count_due(), count, "{stops:?}");
        }
    }

    #[test]
    fn deliver_keeps_one_that_comes_due_while_it_tells_of_another() {
        let world = World::new();
        let (started, done) = (world.repo.path().join("started"), world.keep("marks"));
        let slow = script(&format!(
            "touch {}; sleep 0.5; {}",
            started.display(),
            done.arguments[1]
        ));
        let listeners = Listeners::new(Some(slow), None);
        world.prepare(&listeners, &["m1"]);

        std::thread::scope(|scope| {
            scope.spawn(|| world.deliver(&listeners, "local_1", &["m1"]));

            while !started.exists() {
                std::thread::sleep(Duration::from_millis(5));
            }

            world.prepare(&listeners, &["m2"]);
        });

        assert_eq!((world.count("marks"), world.count_due()), (1, 1));

        world.deliver(&listeners, "local_1", &["m1", "m2"]);

        assert_eq!((world.count("marks"), world.count_due()), (2, 0));
    }

    #[test]
    fn deliver_tries_again_until_the_command_takes_it() {
        let world = World::new();
        let failing =
            |command: CommandLine| Listeners::new(Some(command), Some(world.keep("flags")));
        world.prepare(&failing(world.keep("marks")), &["m1"]);

        for (command, problem) in [
            (
                script("echo No >&2; exit 3"),
                "the --on-contamination command failed: it exited 3: No",
            ),
            (
                CommandLine::parse("/no/such/command").unwrap(),
                "the --on-contamination command /no/such/command can't be run: it can't be \
                 started: No such file or directory (os error 2)",
            ),
            (
                script("sleep 60"),
                "the --on-contamination command took longer than 4 s",
            ),
        ] {
            let problems = world.deliver(&failing(command), "local_1", &["m1"]);

            assert_eq!(problems, [problem]);
        }

        world.deliver(&failing(world.keep("marks")), "local_1", &["m1"]);

        // The one that took it wasn't told again meanwhile.
        assert_eq!((world.count("marks"), world.count("flags")), (1, 1));
    }

    #[test]
    fn prepare_says_if_it_cant_keep_one_which_is_delivered_all_the_same() {
        let world = World::new();
        let once = world.repo.path().join("once");
        let fails_once = script(&format!(
            "if mkdir {}; then exit 1; fi; {}",
            once.display(),
            world.keep("marks").arguments[1]
        ));
        let listeners = Listeners::new(Some(fails_once), None);
        std::fs::write(world.store.directory().join(DUE), "").unwrap();

        let (subject, session) = (alpha(), text("local_1"));
        let mut notices = Notices::new(&world.store, &listeners, &subject, &session);
        let problems = notices.prepare(&[text("m1")]);

        assert!(
            matches!(problems[..], [NoticeError::Unkept { .. }]),
            "{problems:?}"
        );

        assert!(notices.are_due());

        let log = log_of(&session, &["m1"]);
        let marks = Marks::new(&log, &Holding::NEVER);

        // It stays due for as long as there are `notices`.
        assert_eq!(notices.deliver(&marks, &|| false).len(), 1);
        assert!(notices.are_due());
        assert_eq!(notices.deliver(&marks, &|| false).len(), 0);
        assert!(!notices.are_due());
        assert_eq!(world.count("marks"), 1);
    }

    #[test]
    fn deliver_ends_a_command_with_this_program() {
        let world = World::new();
        let slow = Listeners::new(Some(script("sleep 60")), Some(world.keep("flags")));
        world.prepare(&slow, &["m1"]);

        let (subject, session) = (alpha(), text("local_1"));
        let mut notices = Notices::new(&world.store, &slow, &subject, &session);
        let log = log_of(&session, &["m1"]);
        let started = Instant::now();
        let is_over = || started.elapsed() > Duration::from_millis(500);
        let problems = notices.deliver(&Marks::new(&log, &Holding::NEVER), &is_over);

        assert!(
            matches!(problems[..], [NoticeError::Ended { .. }]),
            "{problems:?}"
        );
        assert!(started.elapsed() < LONGEST);

        // Nobody else is told then, and both are still due.
        assert_eq!((world.count("flags"), world.count_due()), (0, 2));
    }

    #[test]
    fn deliver_says_what_isnt_a_notice() {
        let world = World::new();
        let listeners = Listeners::new(Some(world.keep("marks")), None);
        world.prepare(&listeners, &["m1"]);

        let directory = world.store.directory().join(DUE).join("alpha");
        std::fs::write(directory.join("0.json"), "{}").unwrap();
        std::fs::write(directory.join("1.json.7-0.tmp"), "{").unwrap();

        let problems = world.deliver(&listeners, "local_1", &["m1"]);

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("0.json isn't a notice"),
            "{problems:?}"
        );
        assert_eq!(world.count("marks"), 1);
    }
}
