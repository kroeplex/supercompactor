//! Runs other programs, and ends them early if asked.

use std::borrow::Cow;
use std::io;
use std::io::Read;
use std::io::Write;
use std::process::Child;
use std::process::Command;
use std::process::ExitStatus;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;

use crate::secrets;

/// Held as a program starts. macOS makes a pipe first, and only then keeps it from being
/// inherited, so a program that another thread starts in between would hold the first
/// one's pipes open for as long as it runs.
pub(crate) static STARTING: Mutex<()> = Mutex::new(());

/// How often a program is looked at while it runs.
const INTERVAL: Duration = Duration::from_millis(20);

/// How long the output of a program that ended is waited for. Something that it started
/// can hold that open for as long as it likes.
const REST: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(2)
};

/// How many characters are kept of what a program says went wrong, from the end.
const ERROR: usize = 500;

/// Starts a program. Every one has to be started by this, also one without a pipe, as it
/// would hold the others' open.
pub fn start(command: &mut Command) -> io::Result<Child> {
    let _starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);

    #[expect(clippy::disallowed_methods, reason = "this has the lock")]
    command.spawn()
}

/// What ends with a program that's ended early.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ends {
    /// Everything that it started and that's still in its process group, which is its own.
    Group,

    /// The program alone. It stays in the group of what started it, and so gets the
    /// signals that are sent to that.
    Program,
}

impl Ends {
    /// How long it has to end once it's asked to, before it's killed. A program can itself
    /// be in a group that's being ended, so it has less.
    fn grace(self) -> Duration {
        match self {
            _ if cfg!(test) => Duration::from_millis(300),
            Self::Group => Duration::from_secs(5),
            Self::Program => Duration::from_secs(2),
        }
    }
}

/// What came out of a pipe so far.
#[derive(Clone, Default)]
struct Output(Arc<Mutex<Vec<u8>>>);

impl Output {
    fn take(&self) -> Vec<u8> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(bytes);

        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Reads all that a program writes to a pipe.
fn read(pipe: Option<impl Read + Send + 'static>) -> (Output, JoinHandle<()>) {
    let output = Output::default();
    let mut copy = output.clone();

    let thread = std::thread::spawn(move || {
        if let Some(mut pipe) = pipe {
            // What came before a failure is still what it wrote.
            let _ = io::copy(&mut pipe, &mut copy);
        }
    });

    (output, thread)
}

/// A program that's running, which is ended if this is dropped before.
struct Running {
    child: Child,
    ends: Ends,
}

impl Running {
    fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Waits until it has ended, or for this long.
    fn wait_for(&mut self, time: Duration) {
        let deadline = Instant::now() + time;

        while self.is_running() && Instant::now() < deadline {
            std::thread::sleep(INTERVAL);
        }
    }

    /// Ends it, and its group if that's its own. They're asked to first.
    #[cfg(unix)]
    fn end(&mut self) {
        use rustix::process;

        let program = process::Pid::from_child(&self.child);

        if self.ends == Ends::Group {
            let _ = process::kill_process_group(program, process::Signal::TERM);
        } else if self.is_running() {
            let _ = process::kill_process(program, process::Signal::TERM);
        }

        self.wait_for(self.ends.grace());

        // While anything is left in the group, its ID isn't another's.
        if self.ends == Ends::Group && process::test_kill_process_group(program).is_ok() {
            let _ = process::kill_process_group(program, process::Signal::KILL);
        }

        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    #[cfg(not(unix))]
    fn end(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.is_running() {
            self.end();
        }
    }
}

/// The end of a text that says what went wrong, without keys and tokens. Those are blanked
/// first, as a part of one isn't known for what it is.
pub fn tail(text: &str) -> String {
    let text = secrets::blank(text.trim());
    let start = text.char_indices().rev().nth(ERROR - 1);

    text[start.map_or(0, |(start, _)| start)..].to_owned()
}

/// Why there's no telling what a program did.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// It never started, so it did nothing.
    #[error("it can't be started")]
    Unstarted(#[source] io::Error),

    /// It ran, but how it ended isn't known.
    #[error("there's no telling how it ended")]
    Lost(#[source] io::Error),
}

/// What a program that ended left.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Finished {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Finished {
    /// How it ended, where `name` says what it was, as in `claude exited 1`.
    pub fn outcome(&self, name: &str) -> String {
        self.status.code().map_or_else(
            || format!("{name} ended with {}", self.status),
            |code| format!("{name} exited {code}"),
        )
    }

    /// What it wrote to stderr. [`tail`] makes it fit for an error.
    pub fn error(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.stderr)
    }
}

/// Runs `command` with `input` as its stdin, until it ends and its output is read. What it
/// started can go on, and what that still writes soon after counts too. Once `is_over` says
/// so, it's ended, and this gives `None`.
pub fn run(
    mut command: Command,
    input: Vec<u8>,
    ends: Ends,
    is_over: impl Fn() -> bool,
) -> Result<Option<Finished>, RunError> {
    #[cfg(unix)]
    if ends == Ends::Group {
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
    }

    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = start(&mut command).map_err(RunError::Unstarted)?;

    let stdin = child.stdin.take();
    let (stdout, stdout_thread) = read(child.stdout.take());
    let (stderr, stderr_thread) = read(child.stderr.take());

    // Written beside the reads, as the program can write before it has read everything. It
    // fails if the program stops reading, whose status then says why.
    std::thread::spawn(move || stdin.map(|mut stdin| stdin.write_all(&input)));

    let mut running = Running { child, ends };
    let mut ended = None;

    let status = loop {
        let is_read = stdout_thread.is_finished() && stderr_thread.is_finished();

        if let Some(status) = running.child.try_wait().map_err(RunError::Lost)? {
            let ended: &mut Instant = ended.get_or_insert_with(Instant::now);

            if is_read || ended.elapsed() >= REST {
                break Some(status);
            }
        }

        if is_over() {
            break None;
        }

        std::thread::sleep(INTERVAL);
    };

    if status.is_none() {
        running.end();
    }

    Ok(status.map(|status| Finished {
        status,
        stdout: stdout.take(),
        stderr: stderr.take(),
    }))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);

        command
    }

    /// Runs a script that writes the ID of a process that it starts, and ends it once that's
    /// there. Gives whether that process still runs, and how long it took to end them.
    fn end_early(script: &str, ends: Ends) -> (bool, Duration) {
        let tree = tempfile::tempdir().unwrap();
        let file = tree.path().join("started");
        let script = script.replace("FILE", file.to_str().unwrap());
        let started = || std::fs::read_to_string(&file).unwrap_or_default();

        let asked = std::cell::Cell::new(None);
        let is_over = || {
            let is_over = started().ends_with('\n');
            asked.set(asked.get().or(is_over.then(Instant::now)));

            is_over
        };

        assert_eq!(run(sh(&script), Vec::new(), ends, is_over).unwrap(), None);

        let took = asked.get().unwrap().elapsed();
        let pid = rustix::process::Pid::from_raw(started().trim().parse().unwrap()).unwrap();

        // An orphan may still have to be reaped by the system.
        std::thread::sleep(Duration::from_millis(50));
        let is_running = rustix::process::test_kill_process(pid).is_ok();

        if is_running {
            rustix::process::kill_process(pid, rustix::process::Signal::KILL).unwrap();
        }

        (is_running, took)
    }

    #[test]
    fn run_gives_what_a_program_writes_and_its_status() {
        let input = "a line\n".repeat(100_000).into_bytes();
        let command = sh("cat; echo no >&2; exit 3");
        let finished = run(command, input.clone(), Ends::Program, || false)
            .unwrap()
            .unwrap();

        assert_eq!(finished.status.code(), Some(3));
        assert_eq!(finished.stdout.len(), input.len());
        assert_eq!(finished.stderr, b"no\n");
    }

    #[test]
    fn run_needs_no_reader_of_its_input() {
        let finished = run(sh("exit 0"), vec![b'a'; 1 << 20], Ends::Group, || false);

        assert!(finished.unwrap().unwrap().status.success());
        assert!(run(Command::new("/no/such"), Vec::new(), Ends::Group, || false).is_err());
    }

    #[test]
    fn run_waits_for_what_a_program_started_and_left() {
        let output = |script| {
            let finished = run(sh(script), Vec::new(), Ends::Group, || false).unwrap();

            finished.unwrap().stdout
        };

        assert_eq!(output("(sleep 0.1; echo late) &"), b"late\n");

        // But only for so long, and then it has what came until then.
        let started = Instant::now();

        assert_eq!(output("echo early; (sleep 5; echo late) &"), b"early\n");
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn run_starts_no_program_while_another_one_starts() {
        let tree = tempfile::tempdir().unwrap();
        let started = tree.path().join("started");
        let script = format!("echo > {}", started.display());

        std::thread::scope(|scope| {
            let starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);
            let run = scope.spawn(|| run(sh(&script), Vec::new(), Ends::Program, || false));

            std::thread::sleep(Duration::from_millis(200));
            assert!(!started.exists());

            drop(starting);
            run.join().unwrap().unwrap();
        });

        assert!(started.exists());
    }

    #[test]
    fn run_gives_only_a_group_an_id_of_its_own() {
        let own = rustix::process::getpgrp().as_raw_nonzero().to_string();
        let group = |ends| {
            let finished = run(sh("ps -o pgid= -p $$"), Vec::new(), ends, || false).unwrap();

            String::from_utf8(finished.unwrap().stdout)
                .unwrap()
                .trim()
                .to_owned()
        };

        assert_eq!(group(Ends::Program), own);
        assert_ne!(group(Ends::Group), own);
    }

    #[test]
    fn run_ends_a_group_with_all_thats_in_it() {
        let (is_running, took) = end_early("sleep 60 & echo $! > FILE; wait", Ends::Group);
        assert!(!is_running);
        assert!(took < Ends::Group.grace(), "{took:?}");

        // One that doesn't end when it's asked to is killed.
        let (is_running, took) = end_early(
            "trap '' TERM; sleep 60 & echo $! > FILE; wait; sleep 60",
            Ends::Group,
        );
        assert!(!is_running);
        assert!(took >= Ends::Group.grace(), "{took:?}");
    }

    #[test]
    fn run_ends_a_program_alone_and_lets_it_finish_what_its_doing() {
        assert!(!end_early("echo $$ > FILE; exec sleep 60", Ends::Program).0);

        // What it started stays, as it's in this process's group.
        assert!(end_early("sleep 60 & echo $! > FILE; wait", Ends::Program).0);

        let tree = tempfile::tempdir().unwrap();
        let saved = tree.path().join("saved");
        let script = format!(
            "trap 'sleep 0.1; echo yes > {}; exit' TERM; echo $$ > FILE; while :; do sleep 0.01; done",
            saved.display()
        );

        assert!(!end_early(&script, Ends::Program).0);
        assert_eq!(std::fs::read_to_string(saved).unwrap(), "yes\n");

        // One that doesn't end when it's asked to is killed.
        let (is_running, took) = end_early(
            "trap '' TERM; echo $$ > FILE; while :; do sleep 0.01; done",
            Ends::Program,
        );

        assert!(!is_running);
        assert!(took >= Ends::Program.grace(), "{took:?}");
    }

    #[test]
    fn tail_keeps_whole_characters() {
        assert_eq!(tail(" short \n"), "short");
        assert_eq!(tail(&"\u{e9}".repeat(501)), "\u{e9}".repeat(500));
    }

    #[test]
    fn tail_has_no_keys_even_where_its_cut() {
        let token = format!("ghp_{}", "a1B2".repeat(9));

        assert_eq!(
            tail(&format!("Invalid key {token}\n")),
            "Invalid key [redacted github_token]"
        );

        let cut = tail(&format!("{token} {}", "a".repeat(480)));

        assert!(!cut.contains("a1B2"), "{cut}");
    }
}
