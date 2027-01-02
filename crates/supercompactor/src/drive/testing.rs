//! A subject to drive, with everything that takes: a store, a state directory, a session, and a
//! shell script in place of the model.

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use crate::command_line::CommandLine;
use crate::drive::pace::Shutdown;
use crate::drive::shared::Options;
use crate::drive::shared::Shared;
use crate::drive::state;
use crate::drive::state::Locking;
use crate::drive::state::StateDirectory;
use crate::drive::wake::Driven;
use crate::drive::wake::WakeError;
use crate::drive::wake::Woken;
use crate::environment::Environment;
use crate::environment::System;
use crate::index::cache::Cache;
use crate::log::Log;
use crate::name::Subject;
use crate::notice::Listeners;
use crate::projects::Projects;
use crate::record::Kind;
use crate::record::Record;
use crate::session::Records;
use crate::store::Store;
use crate::testing;
use crate::testing::Repo;

/// Has marked sessions held since the start of December.
pub fn held(name: &str) -> Option<OsString> {
    (name == "SUPERCOMPACTOR_ENFORCE_FLAGS_FROM").then(|| "2026-12-01T00:00:00Z".into())
}

/// Says since when marked sessions are held, but not as a time.
pub fn unclear(name: &str) -> Option<OsString> {
    (name == "SUPERCOMPACTOR_ENFORCE_FLAGS_FROM").then(|| "soon".into())
}

/// The subject `alpha`, whose session is `local_1`.
pub struct World {
    repo: Repo,
    pub options: Options,
    pub shutdown: Shutdown,
}

impl World {
    /// The session has these lines in the transcript `t1`. Each call keeps its prompt, and then
    /// runs `answer`.
    pub fn new(lines: &[String], answer: &str) -> Self {
        let repo = Repo::new();
        let path = |name: &str| repo.path().join("world").join(name);
        let script = format!(
            "n=1; until mkdir {0}/$n 2> /dev/null; do n=$((n + 1)); done; cat > {0}/$n/prompt; \
             {answer}",
            path("calls").display()
        );

        std::fs::create_dir_all(path("calls")).unwrap();
        testing::write(&path("states/alpha/session"), "local_1\n");
        testing::write(
            &path("states/alpha/driver.yaml"),
            "audience: {team: The team}\nskip: Waiting",
        );

        let options = Options {
            store: Store::open(repo.path()).unwrap(),
            states: path("states"),
            call: CommandLine {
                program: "sh".to_owned(),
                arguments: vec!["-c".to_owned(), script],
            },
            listeners: Listeners::default(),
            max_chars: 100_000,
            concurrency: 1,
            call_timeout: Duration::from_secs(20),
            rescan: Duration::from_millis(100),
            retry_delay: Duration::from_millis(10),
            max_retry_delay: Duration::from_millis(10),
            records: Records::Directory(path("records")),
            projects: Projects(path("projects")),
            cache: Cache(None),
            environment: Environment {
                system: System::Other,
                home: Some(path("home")),
                variable: |_| None,
            },
        };

        let world = Self {
            repo,
            options,
            shutdown: Shutdown::new(Duration::from_secs(20)),
        };

        world.write_session("t1", lines);

        world
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.repo.path().join("world").join(name)
    }

    /// Has the session write these lines in this transcript.
    pub fn write_session(&self, transcript: &str, lines: &[String]) {
        testing::write(
            &self.path(&format!("projects/p/{transcript}.jsonl")),
            &(lines.join("\n") + "\n"),
        );
        testing::write(
            &self.path("records/a/b/local_1.json"),
            &format!(r#"{{"sessionId": "local_1", "cliSessionId": "{transcript}"}}"#),
        );
    }

    pub fn state(&self) -> StateDirectory {
        StateDirectory::new(&self.options.states.join("alpha")).unwrap()
    }

    /// What the file `name` of the state directory has.
    pub fn read(&self, name: &str) -> Option<String> {
        self.state().read(name).unwrap()
    }

    /// Writes a file of the state directory, as a person or another program does.
    pub fn write(&self, name: &str, value: &str) {
        testing::write(&self.state().path(name), &format!("{value}\n"));
    }

    /// Removes a file of the state directory.
    pub fn remove(&self, name: &str) {
        std::fs::remove_file(self.state().path(name)).unwrap();
    }

    pub fn has(&self, name: &str) -> bool {
        self.state().has(name).unwrap()
    }

    /// What `act` makes of the subject, as it's driven.
    pub fn with<T>(&self, act: impl FnOnce(&Driven<'_>) -> T) -> T {
        let shared = Shared::new(&self.options, &self.shutdown);

        let locked = match self.state().lock().unwrap() {
            Locking::Locked(locked) => Some(locked),
            Locking::Taken | Locking::Stopped => None,
        }
        .unwrap();

        act(&Driven {
            shared: &shared,
            locked: &locked,
            is_over: &|| self.shutdown.is_asked(),
        })
    }

    pub fn wake(&self) -> Result<Woken, WakeError> {
        self.with(|driven| driven.wake())
    }

    /// Wakes the subject, and does this once the model was asked for the first time.
    pub fn wake_while(&self, act: impl FnOnce() + Send) -> Result<Woken, WakeError> {
        let prompt = self.path("calls/1/prompt");

        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !prompt.exists() {
                    std::thread::sleep(Duration::from_millis(5));
                }

                act();
            });

            self.wake()
        })
    }

    /// The prompt of each call so far.
    pub fn prompts(&self) -> Vec<String> {
        (1..)
            .map_while(|n| std::fs::read_to_string(self.path(&format!("calls/{n}/prompt"))).ok())
            .collect()
    }

    /// Has the log of another subject say this.
    pub fn commit_log(&self, subject: &str, text: &str) {
        self.repo
            .commit(&format!("{subject}/log.jsonl"), &format!("{text}\n"));
    }

    /// The records in the store.
    pub fn stored(&self) -> Vec<Record> {
        let subjects = [Subject::parse("alpha").unwrap()].into();
        let mut logs = self.options.store.logs(&subjects).unwrap();

        logs.pop_first()
            .map_or_else(Log::default, |(_, log)| log)
            .whole()
            .unwrap()
            .iter()
            .map(|line| line.record.as_ref().unwrap().clone())
            .collect()
    }

    /// The kinds of what each mark in the store lists.
    pub fn marked(&self) -> Vec<Vec<String>> {
        self.stored()
            .into_iter()
            .filter_map(|record| match record.kind {
                Kind::Contaminated(mark) => Some(mark.evidence),
                _ => None,
            })
            .map(|evidence| evidence.iter().map(|stop| stop.kind.to_string()).collect())
            .collect()
    }

    /// Whether the subject was left to a person, for a reason that has `reason` in it.
    pub fn is_stopped_for(&self, reason: &str) -> bool {
        self.read(state::STOPPED)
            .is_some_and(|stopped| stopped.contains(reason))
    }
}
