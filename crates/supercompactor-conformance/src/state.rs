//! The state directories of subjects, as `drive` and the programs around it keep them.

use std::fs::File;
use std::path::PathBuf;

use nix::fcntl::Flock;
use nix::fcntl::FlockArg;

use crate::harness::Harness;
use crate::store::Store;

/// The state directories under `states`, in a harness's scratch directory.
pub struct States<'a> {
    harness: &'a Harness,
}

impl<'a> States<'a> {
    pub fn new(harness: &'a Harness) -> Self {
        std::fs::create_dir_all(harness.path("states")).expect("making the states directory");

        Self { harness }
    }

    /// The path of `name` in `subject`'s directory.
    pub fn path(&self, subject: &str, name: &str) -> PathBuf {
        self.harness.path(&format!("states/{subject}/{name}"))
    }

    /// Writes `contents` and a newline to `name` in `subject`'s directory.
    pub fn write(&self, subject: &str, name: &str, contents: &str) {
        self.harness
            .write(&format!("states/{subject}/{name}"), format!("{contents}\n"));
    }

    /// What `name` in `subject`'s directory holds, without its last newline, or `None` if it
    /// isn't there.
    pub fn read(&self, subject: &str, name: &str) -> Option<String> {
        std::fs::read_to_string(self.path(subject, name))
            .ok()
            .map(|contents| contents.trim_end().to_owned())
    }

    /// Writes what has `subject` driven, with the session `session`.
    pub fn add_driven(&self, subject: &str, session: &str) {
        self.write(subject, "session", session);
        self.write(subject, "driver.yaml", "audience: {team: The team}");
    }

    /// Takes the lock that a program driving `subject` holds, until it's dropped.
    pub fn lock(&self, subject: &str) -> Flock<File> {
        let file = File::options()
            .create(true)
            .append(true)
            .open(self.path(subject, "driver"))
            .expect("opening the driver's lock");

        Flock::lock(file, FlockArg::LockExclusiveNonblock)
            .map_err(|(_, error)| error)
            .expect("taking the driver's lock")
    }

    /// What `status --json` says of each subject, with `extra` arguments.
    #[track_caller]
    pub fn status(&self, store: &Store, extra: &[&str]) -> Vec<serde_json::Value> {
        let states = self.harness.path("states");
        let states = states.to_str().expect("a scratch path is UTF-8");
        let arguments = [&["--states", states, "--json"], extra].concat();

        store
            .succeed(&["status"], &arguments)
            .json()
            .as_array()
            .expect("the statuses are an array")
            .clone()
    }
}
