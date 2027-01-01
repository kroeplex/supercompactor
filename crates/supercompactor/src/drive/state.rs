//! A subject's state directory: small files that say where `drive` is with it, which
//! people and other programs read and write too.

use std::fs::File;
use std::fs::TryLockError;
use std::io;
use std::io::ErrorKind;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use crate::files;
use crate::files::Identity;
use crate::files::Place;
use crate::files::Unreadable;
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

/// Why and when `drive` stopped with the subject, until a person removes it. A person can write
/// it too.
pub const STOPPED: &str = "driver-stopped";

/// Where the window ends that a model call is on, from before the call until its answer
/// is read. If it's there after a restart, a call was cut off.
pub const CALLING: &str = "driver-calling";

/// A line for each model call.
pub const USAGE: &str = "usage.jsonl";

/// The session that summarizes the subject in place of `drive`, from an earlier version.
pub const SUMMARIZER: &str = "summarizer";

/// What's locked by whoever drives the subject.
const LOCK: &str = "driver";

/// How often a lock is tried for, as somebody may only be looking whether it's held.
const TRIES: usize = 5;

/// How long after each other it's tried for.
const BETWEEN_TRIES: Duration = Duration::from_millis(200);

/// A state directory can't be used.
#[derive(Debug, thiserror::Error)]
pub enum StateError {
    /// The subject was removed, or its directory isn't the one any more that was locked. So
    /// nothing may be written for it.
    #[error("{} was removed or replaced", .0.display())]
    Gone(PathBuf),

    #[error(transparent)]
    Unreadable(#[from] Unreadable),

    #[error("{}: {error}", .path.display())]
    Io { path: PathBuf, error: io::Error },
}

impl StateError {
    /// What it means that something in the directory at `path` couldn't be used.
    fn of(path: &Path, name: &str, error: io::Error) -> Self {
        match error.kind() {
            ErrorKind::NotFound | ErrorKind::NotADirectory => Self::Gone(path.to_path_buf()),
            _ => Self::Io {
                path: path.join(name),
                error,
            },
        }
    }
}

/// Writes a file, and waits for the disk to have it. What a crash left at `path` is written over.
fn create(path: &Path, text: &str) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// Waits for the disk to have what was done to the names in a directory.
#[cfg(unix)]
fn sync(directory: &Path) -> io::Result<()> {
    File::open(directory)?.sync_all()
}

#[cfg(not(unix))]
fn sync(_: &Path) -> io::Result<()> {
    Ok(())
}

/// A subject's state directory, which this program drives for as long as it has this. Nothing
/// else can write to it.
#[derive(Debug)]
pub struct LockedDirectory {
    directory: StateDirectory,
    lock: File,
}

impl LockedDirectory {
    pub fn directory(&self) -> &StateDirectory {
        &self.directory
    }

    fn error(&self, name: &str) -> impl Fn(io::Error) -> StateError {
        let path = &self.directory.path;

        move |error| StateError::of(path, name, error)
    }

    /// Makes sure that this is still the directory that was locked. If it was removed and made
    /// again, or only the locked file was, another program can have the new one's lock.
    pub fn check(&self) -> Result<(), StateError> {
        let found = self.directory.path(LOCK).metadata();
        let found = Identity::of(&found.map_err(self.error(LOCK))?);
        let locked = Identity::of(&self.lock.metadata().map_err(self.error(LOCK))?);

        if found.is_file(&locked) {
            Ok(())
        } else {
            Err(StateError::Gone(self.directory.path.clone()))
        }
    }

    /// Makes the file `name` have `value`, all at once, so that nobody reads half of it. It's on
    /// the disk then, as a call that was made could be forgotten otherwise if the power fails.
    pub fn write(&self, name: &str, value: &str) -> Result<(), StateError> {
        self.check()?;

        files::replace(&self.directory.path(name), |path| {
            create(path, &format!("{value}\n"))
        })
        .and_then(|()| sync(&self.directory.path))
        .map_err(self.error(name))
    }

    /// Adds a line to the file `name`.
    pub fn add_line(&self, name: &str, line: &str) -> Result<(), StateError> {
        self.check()?;

        File::options()
            .create(true)
            .append(true)
            .open(self.directory.path(name))
            .and_then(|mut file| file.write_all(format!("{line}\n").as_bytes()))
            .map_err(self.error(name))
    }

    /// Removes the file `name`, if it's there.
    pub fn remove(&self, name: &str) -> Result<(), StateError> {
        self.check()?;

        match std::fs::remove_file(self.directory.path(name)) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(self.error(name)(error)),
            _ => Ok(()),
        }
    }
}

impl Drop for LockedDirectory {
    /// Lets go of the lock. A program that's just being started has a copy of each open file, so
    /// it isn't enough to close this one.
    fn drop(&mut self) {
        // If it fails, the lock ends with the copies.
        let _ = self.lock.unlock();
    }
}

/// What came of asking for a subject's lock.
#[derive(Debug)]
pub enum Locking {
    Locked(LockedDirectory),

    /// Another program drives the subject.
    Taken,

    /// The subject is left to a person. Whoever drove it can have stopped with it just before
    /// the lock was free.
    Stopped,
}

/// A subject's state directory, to look at.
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

    /// Whether there's a file `name`. It's an error if that can't be told.
    pub fn has(&self, name: &str) -> Result<bool, StateError> {
        Ok(Place::new(&self.path(name)).read()?.is_some())
    }

    /// The text of the file `name`, as it is, or `None` if there's no file.
    fn text(&self, name: &str) -> Result<Option<String>, StateError> {
        let text = Place::new(&self.path(name)).read()?.map(String::from_utf8);

        text.transpose().map_err(|error| StateError::Io {
            path: self.path(name),
            error: io::Error::new(ErrorKind::InvalidData, error),
        })
    }

    /// The value that the file `name` has, without the space around it, or `None` if that's
    /// nothing.
    pub fn read(&self, name: &str) -> Result<Option<String>, StateError> {
        let text = self.text(name)?.unwrap_or_default();

        Ok(Some(text.trim().to_owned()).filter(|value| !value.is_empty()))
    }

    /// The subject's settings as they're written, since indentation means something in them.
    pub fn config(&self) -> Result<Option<String>, StateError> {
        self.text(CONFIG)
    }

    /// Whether a program drives the subject. This doesn't keep another one from looking too.
    pub fn is_driven(&self) -> Result<bool, StateError> {
        let io = |error| StateError::Io {
            path: self.path(LOCK),
            error,
        };

        let lock = match File::open(self.path(LOCK)) {
            Ok(lock) => Some(lock),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => Err(io(error))?,
        };

        let is_locked = |lock: File| match lock.try_lock_shared() {
            // As when a directory's lock is let go of.
            Ok(()) => lock.unlock().map(|()| false).map_err(io),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(error)) => Err(io(error)),
        };

        lock.map_or(Ok(false), is_locked)
    }

    /// The file that's locked, made if there's none.
    fn open_lock(&self) -> Result<File, StateError> {
        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path(LOCK))
            .map_err(|error| StateError::of(&self.path, LOCK, error))
    }

    /// Takes the lock on `file`, or gives `None` if another program has it, or if there's another
    /// file by now.
    fn try_lock(&self, file: File) -> Result<Option<LockedDirectory>, StateError> {
        let is_locked = match file.try_lock() {
            Ok(()) => true,
            Err(TryLockError::WouldBlock) => false,
            Err(TryLockError::Error(error)) => Err(StateError::of(&self.path, LOCK, error))?,
        };
        let locked = LockedDirectory {
            directory: self.clone(),
            lock: file,
        };

        match locked.check() {
            Ok(()) => Ok(is_locked.then_some(locked)),
            Err(StateError::Gone(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Takes the lock of whoever drives the subject. Only what's read from then on is sure to
    /// still be so.
    pub fn lock(&self) -> Result<Locking, StateError> {
        let mut tries = 1;

        let locked = loop {
            match self.try_lock(self.open_lock()?)? {
                Some(locked) => break Some(locked),
                None if tries == TRIES => break None,
                None => std::thread::sleep(BETWEEN_TRIES),
            }

            tries += 1;
        };

        Ok(match locked {
            Some(_) if self.has(STOPPED)? => Locking::Stopped,
            Some(locked) => Locking::Locked(locked),
            None => Locking::Taken,
        })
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

    fn lock(state: &StateDirectory) -> LockedDirectory {
        match state.lock().unwrap() {
            Locking::Locked(locked) => locked,
            other => panic!("{other:?}"),
        }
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
        let locked = lock(&state);

        assert_eq!(state.read(CURSOR).unwrap(), None);

        locked.write(CURSOR, "m1").unwrap();
        locked.write(CURSOR, "m2").unwrap();

        assert_eq!(state.read(CURSOR).unwrap().as_deref(), Some("m2"));
        assert_eq!(std::fs::read(state.path(CURSOR)).unwrap(), b"m2\n");

        locked.write(CURSOR, " ").unwrap();

        assert_eq!(state.read(CURSOR).unwrap(), None);

        // Nothing else is left behind.
        assert_eq!(state.path("").read_dir().unwrap().count(), 2);

        locked.remove(CURSOR).unwrap();
        locked.remove(CURSOR).unwrap();

        assert!(!state.has(CURSOR).unwrap());
    }

    #[test]
    fn write_leaves_whoever_reads_the_old_file_with_all_of_it() {
        let (_tree, state) = state();
        let locked = lock(&state);
        locked.write(CURSOR, "m1").unwrap();
        let before = File::open(state.path(CURSOR)).unwrap();

        locked.write(CURSOR, "m2").unwrap();

        assert_eq!(io::read_to_string(before).unwrap(), "m1\n");
    }

    #[test]
    fn create_writes_over_what_a_crash_left() {
        let (_tree, state) = state();
        let left = state.path("cursor.7-0.tmp");
        std::fs::write(&left, "message-1").unwrap();

        create(&left, "m2\n").unwrap();

        assert_eq!(std::fs::read(&left).unwrap(), b"m2\n");
    }

    #[test]
    fn read_fails_on_what_isnt_text() {
        let (_tree, state) = state();
        std::fs::write(state.path(CURSOR), b"\xff\n").unwrap();

        assert!(state.read(CURSOR).is_err());
    }

    #[test]
    fn config_keeps_the_indentation() {
        let (_tree, state) = state();
        let config = "   audience:\n     team: The team\n";

        assert_eq!(state.config().unwrap(), None);

        std::fs::write(state.path(CONFIG), config).unwrap();

        assert_eq!(state.config().unwrap().as_deref(), Some(config));
    }

    #[cfg(unix)]
    #[test]
    fn has_fails_on_what_it_cant_look_at() {
        let (tree, state) = state();
        let link = |leads_to: &Path| {
            std::os::unix::fs::symlink(leads_to, state.path(STOPPED)).unwrap();
            let has = state.has(STOPPED);
            std::fs::remove_file(state.path(STOPPED)).unwrap();

            has
        };

        assert!(!state.has(STOPPED).unwrap());
        assert!(link(Path::new("/dev/null")).unwrap());
        assert!(link(&tree.path().join("no-such-disk/stopped")).is_err());

        std::fs::create_dir(state.path(STOPPED)).unwrap();

        assert!(state.has(STOPPED).is_err());
        assert!(state.lock().is_err());
    }

    #[test]
    fn add_line_keeps_the_lines_before() {
        let (_tree, state) = state();
        let locked = lock(&state);
        locked.add_line(USAGE, "one").unwrap();
        locked.add_line(USAGE, "two").unwrap();

        assert_eq!(std::fs::read(state.path(USAGE)).unwrap(), b"one\ntwo\n");
    }

    #[test]
    fn check_keeps_everything_out_of_a_directory_that_was_removed_or_replaced() {
        let (tree, state) = state();
        let locked = lock(&state);
        let write_all = || {
            for written in [
                locked.write(CURSOR, "m1"),
                locked.add_line(USAGE, "{}"),
                locked.remove(CURSOR),
            ] {
                assert!(matches!(written, Err(StateError::Gone(_))), "{written:?}");
            }
        };

        std::fs::rename(state.path(""), tree.path().join("removed")).unwrap();
        write_all();

        assert!(matches!(state.lock(), Err(StateError::Gone(_))));
        assert!(!state.path("").exists());
        assert_eq!(state.read(CURSOR).unwrap(), None);

        // It's made again, and another program drives it.
        std::fs::create_dir(state.path("")).unwrap();
        write_all();
        let _other = lock(&state);
        write_all();

        assert_eq!(state.path("").read_dir().unwrap().count(), 1);
    }

    #[test]
    fn lock_is_one_programs_until_its_dropped() {
        let (_tree, state) = state();

        // Looking makes no file.
        assert!(!state.is_driven().unwrap());
        assert!(!state.has(LOCK).unwrap());

        let locked = lock(&state);

        assert!(matches!(state.lock().unwrap(), Locking::Taken));
        assert!(state.is_driven().unwrap());

        drop(locked);

        assert!(!state.is_driven().unwrap());

        lock(&state);
    }

    #[test]
    fn lock_ends_even_if_a_copy_of_its_file_is_open() {
        let (_tree, state) = state();
        let locked = lock(&state);
        let _copy = locked.lock.try_clone().unwrap();
        drop(locked);

        assert!(!state.is_driven().unwrap());
    }

    #[test]
    fn lock_waits_for_whoever_only_looks() {
        let (_tree, state) = state();
        drop(lock(&state));

        let looking = File::open(state.path(LOCK)).unwrap();
        looking.try_lock_shared().unwrap();

        // Another can look at the same time.
        assert!(!state.is_driven().unwrap());

        std::thread::scope(|scope| {
            let locked = scope.spawn(|| lock(&state));

            std::thread::sleep(BETWEEN_TRIES / 2);
            looking.unlock().unwrap();

            locked.join().unwrap();
        });
    }

    #[test]
    fn lock_tells_if_the_subject_was_stopped_while_it_waited() {
        let (_tree, state) = state();
        let other = lock(&state);

        std::thread::scope(|scope| {
            let locking = scope.spawn(|| state.lock().unwrap());

            std::thread::sleep(BETWEEN_TRIES / 2);
            other.write(STOPPED, "for a reason").unwrap();
            drop(other);

            assert!(matches!(locking.join().unwrap(), Locking::Stopped));
        });

        // It isn't held then.
        assert!(!state.is_driven().unwrap());
    }

    #[test]
    fn lock_is_on_the_file_thats_there_now() {
        let (tree, state) = state();
        let other = lock(&state);

        std::thread::scope(|scope| {
            let locked = scope.spawn(|| lock(&state));

            std::thread::sleep(BETWEEN_TRIES / 2);
            std::fs::rename(state.path(LOCK), tree.path().join("old")).unwrap();

            locked.join().unwrap().check().unwrap();
        });

        assert!(matches!(other.check(), Err(StateError::Gone(_))));

        // It can be replaced between being opened and being locked, too.
        drop(other);
        let file = state.open_lock().unwrap();
        std::fs::rename(state.path(LOCK), tree.path().join("older")).unwrap();
        drop(lock(&state));

        assert!(state.try_lock(file).unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn is_driven_fails_on_a_lock_that_cant_be_opened() {
        let (_tree, state) = state();
        drop(lock(&state));

        if let Some(_locked) = crate::testing::Locked::new(&state.path(LOCK)) {
            assert!(state.is_driven().is_err());
        }
    }
}
