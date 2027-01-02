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
use crate::time::Moment;

/// The subject's settings. Only a directory that has them is driven. Beside the directories, a
/// file with this name has the settings for all subjects.
pub const CONFIG: &str = "driver.yaml";

/// The ID of the session that the subject is.
pub const SESSION: &str = "session";

/// The last message that was read.
pub const CURSOR: &str = "cursor";

/// The time of the first message that was ever read.
pub const START: &str = "start";

/// The last failure and its time, while the subject fails.
pub const ERROR: &str = "driver-error";

/// The time of the first failure in a row, while the subject fails.
pub const FAILING_SINCE: &str = "driver-failing-since";

/// Why and when `drive` stopped with the subject, or a person paused it, until it's
/// resumed.
pub const STOPPED: &str = "driver-stopped";

/// That file, while a person resumes the subject.
const TAKEN: &str = "driver-stopped.taken";

/// What a pause says for itself in that file, after its time. Anything else there is a
/// failure that a person has to look into.
const PAUSED: &str = "paused";

/// Where the window ends that a model call is on, from before the call until its answer
/// is read. If it's there after a restart, a call was cut off.
pub const CALLING: &str = "driver-calling";

/// What came of that call, from then until it has been carried out.
pub const OUTCOME: &str = "driver-outcome";

/// A line for each time that the cursor moved: when, from where, to where, and why.
pub const MOVES: &str = "moves.jsonl";

/// A line for each model call.
pub const USAGE: &str = "usage.jsonl";

/// The session that summarizes the subject in place of `drive`, from an earlier version.
pub const SUMMARIZER: &str = "summarizer";

/// What's locked by whoever drives the subject. It has the time at which the last one let go of it,
/// and nothing while it's locked, or if that one was killed.
pub const LOCK: &str = "driver";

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

/// Makes sure that the directory at `path` still has the file `lock`. If it was removed and made
/// again, or only the file was, another program can have the new one's lock.
fn check(path: &Path, lock: &File) -> Result<(), StateError> {
    let error = |error| StateError::of(path, LOCK, error);
    let found = Identity::of(&path.join(LOCK).metadata().map_err(error)?);
    let locked = Identity::of(&lock.metadata().map_err(error)?);

    if found.is_file(&locked) {
        Ok(())
    } else {
        Err(StateError::Gone(path.to_path_buf()))
    }
}

/// A file that this program has locked.
#[derive(Debug)]
struct Lock(File);

impl Drop for Lock {
    /// Lets go of the lock. A program that's just being started has a copy of each open file, so
    /// it isn't enough to close this one.
    fn drop(&mut self) {
        // If it fails, the lock ends with the copies.
        let _ = self.0.unlock();
    }
}

/// A subject's state directory, which this program drives for as long as it has this.
/// Nothing else writes to it but a person, who can pause the subject at any time.
#[derive(Debug)]
pub struct LockedDirectory {
    directory: StateDirectory,
    lock: Lock,
}

impl LockedDirectory {
    /// Starts to drive the subject. Until it lets go of it, the locked file is empty. If that fails,
    /// it's only logged, as nothing but `status` goes by what's in there.
    fn take(directory: StateDirectory, lock: Lock) -> Self {
        if let Err(error) = lock.0.set_len(0) {
            log::warn!("{}", StateError::of(&directory.path, LOCK, error));
        }

        Self { directory, lock }
    }

    pub fn directory(&self) -> &StateDirectory {
        &self.directory
    }

    fn error(&self, name: &str) -> impl Fn(io::Error) -> StateError {
        let path = &self.directory.path;

        move |error| StateError::of(path, name, error)
    }

    /// Makes sure that this is still the directory that was locked.
    pub fn check(&self) -> Result<(), StateError> {
        check(&self.directory.path, &self.lock.0)
    }

    /// Makes the file `name` have `value`, all at once, so that nobody reads half of it. It's on
    /// the disk then, as a call that was made could be forgotten otherwise if the power fails.
    pub fn write(&self, name: &str, value: &str) -> Result<(), StateError> {
        self.check()?;

        files::save(&self.directory.path(name), &format!("{value}\n")).map_err(self.error(name))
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
    /// Writes down when it lets go of the subject, in the locked file itself, as another one in its
    /// place could be locked at once.
    fn drop(&mut self) {
        if let Err(error) = writeln!(self.lock.0, "{}", Moment::now()) {
            log::warn!("{}", self.error(LOCK)(error));
        }
    }
}

/// What came of resuming a subject. Each says what the file said that stopped it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Resumed {
    Resumed(String),
    NotStopped,

    /// It wasn't paused, but stopped for another reason.
    Left(String),
}

/// Whether what stopped a subject, as its file says it, is a pause.
fn is_pause(stop: &str) -> bool {
    stop.split_once(' ')
        .and_then(|(_, what)| what.strip_prefix(PAUSED))
        .is_some_and(|reason| reason.is_empty() || reason.starts_with(": "))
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

/// The text of the file at `path`, as it is, or `None` if there's no file.
pub fn read_text(path: &Path) -> Result<Option<String>, StateError> {
    let text = Place::new(path).read()?.map(String::from_utf8);

    text.transpose().map_err(|error| StateError::Io {
        path: path.to_path_buf(),
        error: io::Error::new(ErrorKind::InvalidData, error),
    })
}

/// A subject's state directory, to look at, and to pause and resume the subject.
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

    /// The value that the file `name` has, without the space around it, or `None` if that's
    /// nothing.
    pub fn read(&self, name: &str) -> Result<Option<String>, StateError> {
        let text = read_text(&self.path(name))?.unwrap_or_default();

        Ok(Some(text.trim().to_owned()).filter(|value| !value.is_empty()))
    }

    /// The files with the subject's settings, its own and the one for all subjects.
    pub fn configs(&self) -> [PathBuf; 2] {
        [self.path(CONFIG), self.path.with_file_name(CONFIG)]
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
    fn try_lock(&self, file: File) -> Result<Option<Lock>, StateError> {
        let lock = match file.try_lock() {
            Ok(()) => Some(Lock(file)),
            Err(TryLockError::WouldBlock) => None,
            Err(TryLockError::Error(error)) => Err(StateError::of(&self.path, LOCK, error))?,
        };
        let checked = lock
            .as_ref()
            .map_or(Ok(()), |lock| check(&self.path, &lock.0));

        match checked {
            Ok(()) => Ok(lock),
            Err(StateError::Gone(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// What the file that stops the subject says, or `None` if there's none.
    pub fn stop(&self) -> Result<Option<String>, StateError> {
        let stop = read_text(&self.path(STOPPED))?;

        Ok(stop.map(|stop| stop.trim().to_owned()))
    }

    /// Whether the subject is left to a person. What came of a call is carried out before
    /// that, as it can be a stop that nothing else tells of.
    pub fn is_stopped(&self) -> Result<bool, StateError> {
        Ok(self.has(STOPPED)? && !self.has(OUTCOME)?)
    }

    /// What a person does to have `drive` go on with the subject, if it was stopped with
    /// this.
    pub fn how_to_resume(&self, stop: &str) -> String {
        let option = if is_pause(stop) { "" } else { " --failed" };

        format!(
            "to go on, run supercompactor resume{option} --subject {}, or remove {}",
            self.subject,
            self.path(STOPPED).display()
        )
    }

    /// Has `drive` leave the subject alone until it's resumed, for this reason. If it was
    /// stopped before, that stays as it is, and what it says is given back.
    pub fn pause(&self, reason: Option<&str>) -> Result<Option<String>, StateError> {
        let error = |error| StateError::of(&self.path, STOPPED, error);
        let reason = reason.map_or_else(String::new, |reason| format!(": {reason}"));

        match File::create_new(self.path(STOPPED)) {
            Ok(mut file) => {
                let written = writeln!(file, "{} {PAUSED}{reason}", Moment::now())
                    .and_then(|()| file.sync_all())
                    .and_then(|()| files::sync(&self.path));

                if written.is_err() {
                    // The first failure is the one that matters.
                    let _ = std::fs::remove_file(self.path(STOPPED));
                }

                written.map_err(error)?;

                Ok(None)
            }

            Err(exists) if exists.kind() == ErrorKind::AlreadyExists => {
                Ok(Some(self.stop()?.unwrap_or_default()))
            }

            Err(failed) => Err(error(failed)),
        }
    }

    /// Removes the file that stops the subject, if it may go on by what that says. It's
    /// taken first, and read then, as `drive` can stop with the subject just now.
    fn take_stop(&self, may_go_on: impl Fn(&str) -> bool) -> Result<Resumed, StateError> {
        let error = |error| StateError::of(&self.path, STOPPED, error);
        let (path, taken) = (self.path(STOPPED), self.path(TAKEN));

        let is_there = match std::fs::rename(&path, &taken) {
            // Somebody else has resumed the subject just now.
            Err(gone) if gone.kind() == ErrorKind::NotFound => false,
            renamed => {
                renamed.map_err(error)?;

                true
            }
        };

        Ok(if is_there {
            match self.read(TAKEN).map(Option::unwrap_or_default) {
                Ok(stop) if may_go_on(&stop) => {
                    std::fs::remove_file(&taken).map_err(error)?;

                    Resumed::Resumed(stop)
                }

                other => {
                    std::fs::rename(&taken, &path).map_err(error)?;

                    Resumed::Left(other?)
                }
            }
        } else {
            Resumed::NotStopped
        })
    }

    /// Has `drive` go on with a subject that was paused, or also with one that was
    /// stopped for another reason, if `is_any` says so.
    pub fn resume(&self, is_any: bool) -> Result<Resumed, StateError> {
        let may_go_on = |stop: &str| is_any || is_pause(stop);

        Ok(match self.stop()? {
            None => Resumed::NotStopped,
            Some(stop) if may_go_on(&stop) => self.take_stop(may_go_on)?,
            Some(stop) => Resumed::Left(stop),
        })
    }

    /// Takes the lock of whoever drives the subject. Only what's read from then on is sure to
    /// still be so.
    pub fn lock(&self) -> Result<Locking, StateError> {
        let mut tries = 1;

        let lock = loop {
            match self.try_lock(self.open_lock()?)? {
                Some(lock) => break Some(lock),
                None if tries == TRIES => break None,
                None => std::thread::sleep(BETWEEN_TRIES),
            }

            tries += 1;
        };

        Ok(match lock {
            Some(_) if self.is_stopped()? => Locking::Stopped,
            Some(lock) => Locking::Locked(LockedDirectory::take(self.clone(), lock)),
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
    fn read_fails_on_what_isnt_text() {
        let (_tree, state) = state();
        std::fs::write(state.path(CURSOR), b"\xff\n").unwrap();

        assert!(state.read(CURSOR).is_err());
    }

    #[test]
    fn read_text_keeps_the_indentation() {
        let (_tree, state) = state();
        let [config, _] = state.configs();
        let text = "   audience:\n     team: The team\n";

        assert_eq!(read_text(&config).unwrap(), None);

        std::fs::write(&config, text).unwrap();

        assert_eq!(read_text(&config).unwrap().as_deref(), Some(text));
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
        let _copy = locked.lock.0.try_clone().unwrap();
        drop(locked);

        assert!(!state.is_driven().unwrap());
    }

    #[test]
    fn lock_leaves_behind_when_it_was_let_go_of() {
        let (_tree, state) = state();
        let before = Moment::now().to_string();
        let read = || std::fs::read_to_string(state.path(LOCK)).unwrap();

        // It's empty meanwhile, also if there was something longer.
        std::fs::write(state.path(LOCK), "x".repeat(100)).unwrap();
        let locked = lock(&state);

        assert_eq!(read(), "");

        drop(locked);
        let released = read();

        assert_eq!(released.lines().count(), 1);
        assert!(*before <= *released && *released <= *format!("{}\n", Moment::now()));

        // Nobody drives it from here on, so this stays.
        std::fs::write(state.path(LOCK), "2026-12-01T12:55:00Z\n").unwrap();
        std::fs::write(state.path(STOPPED), "").unwrap();

        assert!(matches!(state.lock().unwrap(), Locking::Stopped));
        assert_eq!(read(), "2026-12-01T12:55:00Z\n");
    }

    #[test]
    fn resume_goes_on_after_a_pause_alone_unless_its_told_to() {
        let (_tree, state) = state();

        assert_eq!(state.resume(true).unwrap(), Resumed::NotStopped);

        for (reason, end) in [(None, "Z paused"), (Some("A talk"), "Z paused: A talk")] {
            assert_eq!(state.pause(reason).unwrap(), None);
            assert!(matches!(state.lock().unwrap(), Locking::Stopped));

            let paused = state.stop().unwrap().unwrap();

            assert!(paused.ends_with(end), "{paused}");
            assert_eq!(state.pause(Some("Another")).unwrap(), Some(paused.clone()));
            assert_eq!(state.resume(false).unwrap(), Resumed::Resumed(paused));
            assert!(matches!(state.lock().unwrap(), Locking::Locked(_)));
        }

        // What `drive` or a person wrote, or nothing.
        for stop in [
            "2026-12-01T12:00:00Z the call failed",
            "pausedly",
            "x paused, or not",
            "",
        ] {
            std::fs::write(state.path(STOPPED), stop).unwrap();

            assert_eq!(state.pause(None).unwrap().as_deref(), Some(stop));
            assert_eq!(state.resume(false).unwrap(), Resumed::Left(stop.to_owned()));
            assert_eq!(state.stop().unwrap().as_deref(), Some(stop));
            assert_eq!(
                state.resume(true).unwrap(),
                Resumed::Resumed(stop.to_owned())
            );
            assert_eq!(state.stop().unwrap(), None);
        }

        assert!(!state.has(TAKEN).unwrap());

        // Another `resume` was faster.
        assert_eq!(state.take_stop(|_| true).unwrap(), Resumed::NotStopped);
    }

    #[test]
    fn lock_is_for_a_stopped_subject_too_while_it_has_what_came_of_a_call() {
        let (_tree, state) = state();
        state.pause(None).unwrap();
        std::fs::write(state.path(OUTCOME), "{").unwrap();

        assert!(matches!(state.lock().unwrap(), Locking::Locked(_)));

        std::fs::remove_file(state.path(OUTCOME)).unwrap();

        assert!(matches!(state.lock().unwrap(), Locking::Stopped));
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

            // `write` flushes it to the disk, which can take longer than the lock is tried for.
            std::fs::write(state.path(STOPPED), "for a reason\n").unwrap();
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
