//! A subject's state directory: small files that say where `drive` is with it, which people and
//! other programs read and write too.

use std::fs::File;
use std::io;
use std::io::ErrorKind;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use crate::name::Subject;

/// The subject's settings. Only a directory that has them is driven.
pub const CONFIG: &str = "driver.yaml";

/// The ID of the session that the subject is.
pub const SESSION: &str = "session";

/// The last message that was read.
pub const CURSOR: &str = "cursor";

/// The time of the first message that was ever read.
pub const START: &str = "start";

/// The last failure and its time, while the subject fails.
pub const ERROR: &str = "driver-error";

/// Why and when `drive` stopped with the subject, until a person removes it.
pub const STOPPED: &str = "driver-stopped";

/// Where the window ends that a model call is on, from before the call until its answer is
/// read. If it's there after a restart, a call was cut off.
pub const CALLING: &str = "driver-calling";

/// A line for each model call.
pub const USAGE: &str = "usage.jsonl";

/// The session that summarizes the subject in place of `drive`, from an earlier version.
pub const SUMMARIZER: &str = "summarizer";

/// What's locked by whoever drives the subject.
const LOCK: &str = "driver";

/// How often a lock is tried for, and how long after each other. Somebody may only be looking
/// whether it's held.
const TRIES: usize = 5;
const BETWEEN_TRIES: Duration = Duration::from_millis(200);

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    /// The subject was removed, so nothing may be written for it any more.
    #[error("{} is gone", .0.display())]
    Gone(PathBuf),

    #[error("{}: {error}", .path.display())]
    Io { path: PathBuf, error: io::Error },
}

/// A subject's state directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StateDirectory {
    path: PathBuf,
    subject: Subject,
}

impl StateDirectory {
    /// The one at `path`, or `None` if its name isn't a subject's ID.
    pub fn new(path: &Path) -> Option<Self> {
        Some(Self {
            path: path.to_path_buf(),
            subject: Subject::parse(path.file_name()?.to_str()?)?,
        })
    }

    pub fn subject(&self) -> &Subject {
        &self.subject
    }

    /// Where the file `name` is.
    pub fn path(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn io(&self, name: &str) -> impl FnOnce(io::Error) -> StateError {
        let path = self.path(name);

        |error| StateError::Io { path, error }
    }

    /// Makes sure that the directory is still there.
    pub fn check(&self) -> Result<(), StateError> {
        if self.path.is_dir() {
            Ok(())
        } else {
            Err(StateError::Gone(self.path.clone()))
        }
    }

    /// Whether there's a file `name`.
    pub fn has(&self, name: &str) -> bool {
        self.path(name).is_file()
    }

    /// What the file `name` has, without the space around it, or `None` if that's nothing.
    pub fn read(&self, name: &str) -> Result<Option<String>, StateError> {
        match std::fs::read_to_string(self.path(name)) {
            Ok(text) => Ok(Some(text.trim().to_owned()).filter(|text| !text.is_empty())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(self.io(name)(error)),
        }
    }

    /// Makes the file `name` have `value`, all at once, so that nobody reads half of it.
    pub fn write(&self, name: &str, value: &str) -> Result<(), StateError> {
        self.check()?;

        let whole = self.path(&format!(".{name}.{}", std::process::id()));

        std::fs::write(&whole, format!("{value}\n"))
            .and_then(|()| std::fs::rename(&whole, self.path(name)))
            .map_err(self.io(name))
    }

    /// Adds a line to the file `name`.
    pub fn add_line(&self, name: &str, line: &str) -> Result<(), StateError> {
        self.check()?;

        File::options()
            .create(true)
            .append(true)
            .open(self.path(name))
            .and_then(|mut file| file.write_all(format!("{line}\n").as_bytes()))
            .map_err(self.io(name))
    }

    /// Removes the file `name`, if it's there.
    pub fn remove(&self, name: &str) -> Result<(), StateError> {
        match std::fs::remove_file(self.path(name)) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(self.io(name)(error)),
            _ => Ok(()),
        }
    }

    /// Takes the lock of whoever drives the subject, for as long as the file is open, or gives
    /// `None` if another program has it.
    pub fn lock(&self) -> Result<Option<File>, StateError> {
        self.check()?;

        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path(LOCK))
            .map_err(self.io(LOCK))?;

        for attempt in 1..=TRIES {
            match file.try_lock() {
                Ok(()) => return Ok(Some(file)),
                Err(std::fs::TryLockError::WouldBlock) if attempt < TRIES => {
                    std::thread::sleep(BETWEEN_TRIES);
                }
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(error)) => Err(self.io(LOCK)(error))?,
            }
        }

        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree with the state directory `alpha`.
    fn state() -> (tempfile::TempDir, StateDirectory) {
        let tree = tempfile::tempdir().unwrap();
        let path = tree.path().join("alpha");
        std::fs::create_dir(&path).unwrap();

        (tree, StateDirectory::new(&path).unwrap())
    }

    #[test]
    fn new_takes_only_a_subjects_name() {
        assert!(StateDirectory::new(Path::new("/states/alpha-1")).is_some());
        assert!(StateDirectory::new(Path::new("/states/.hidden")).is_none());
        assert!(StateDirectory::new(Path::new("/")).is_none());
    }

    #[test]
    fn write_replaces_what_read_gives() {
        let (_tree, state) = state();

        assert_eq!(state.read(CURSOR).unwrap(), None);

        state.write(CURSOR, "m1").unwrap();
        state.write(CURSOR, "m2").unwrap();

        assert_eq!(state.read(CURSOR).unwrap().as_deref(), Some("m2"));
        assert_eq!(std::fs::read(state.path(CURSOR)).unwrap(), b"m2\n");

        state.write(CURSOR, " ").unwrap();

        assert_eq!(state.read(CURSOR).unwrap(), None);

        // Nothing else is left behind.
        let names = std::fs::read_dir(state.path("")).unwrap().count();
        assert_eq!(names, 1);

        state.remove(CURSOR).unwrap();
        state.remove(CURSOR).unwrap();

        assert!(!state.has(CURSOR));
    }

    #[test]
    fn write_makes_no_directory_again_thats_gone() {
        let (_tree, state) = state();
        std::fs::remove_dir(state.path("")).unwrap();

        for written in [
            state.write(CURSOR, "m1"),
            state.add_line(USAGE, "{}"),
            state.lock().map(|_| ()),
        ] {
            assert!(matches!(written, Err(StateError::Gone(_))), "{written:?}");
        }

        assert!(!state.path("").exists());
        assert_eq!(state.read(CURSOR).unwrap(), None);
    }

    #[test]
    fn add_line_keeps_the_lines_before() {
        let (_tree, state) = state();
        state.add_line(USAGE, "one").unwrap();
        state.add_line(USAGE, "two").unwrap();

        assert_eq!(std::fs::read(state.path(USAGE)).unwrap(), b"one\ntwo\n");
    }

    #[test]
    fn lock_is_one_programs_until_its_dropped() {
        let (_tree, state) = state();
        let lock = state.lock().unwrap();

        assert!(lock.is_some());
        assert!(state.lock().unwrap().is_none());

        drop(lock);

        assert!(state.lock().unwrap().is_some());
    }
}
