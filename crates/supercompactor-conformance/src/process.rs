//! Running a command to its end, with its input given and its output kept, never for longer
//! than [`TIMEOUT`].

use std::fs::Permissions;
use std::io::Read;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Child;
use std::process::Command;
use std::process::ExitStatus;
use std::process::Stdio;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;

use nix::sys::signal::Signal;
use nix::unistd::Pid;

/// The longest a command or a wait may take: generous, for a loaded machine.
pub const TIMEOUT: Duration = Duration::from_secs(60);

/// How often a wait checks on its condition.
const PACE: Duration = Duration::from_millis(5);

/// Held as a command starts. macOS makes a pipe first, and only then keeps it from being
/// inherited, so a command that another thread starts in between would hold the first one's
/// pipes open for as long as it runs.
static STARTING: Mutex<()> = Mutex::new(());

/// The exit status a shell would report: the code, or 128 plus the signal that ended it.
fn code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .expect("a command that exited has a code or a signal")
}

/// Everything `pipe` gives until it closes, read on a thread of its own, so that a command
/// never waits for its output to be read.
fn drain(mut pipe: impl Read + Send + 'static) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();

        pipe.read_to_end(&mut bytes)
            .expect("reading a command's output");

        bytes
    })
}

/// Whether `condition` comes to hold by `deadline`, checked at least once.
pub fn holds_by(deadline: Instant, mut condition: impl FnMut() -> bool) -> bool {
    let mut holds = condition();

    while !holds && Instant::now() < deadline {
        std::thread::sleep(PACE);
        holds = condition();
    }

    holds
}

/// Waits until `condition` holds, or fails the test, saying that `what` didn't happen.
#[track_caller]
pub fn wait_until(what: &str, condition: impl FnMut() -> bool) {
    assert!(
        holds_by(Instant::now() + TIMEOUT, condition),
        "waited in vain until {what}"
    );
}

/// Writes `script` to `path`, to be run as a program. Linux refuses to run a file that's
/// still open for writing, as a command that another thread starts meanwhile would have it. And
/// macOS kills a program at times if its file was written to after it ran, so each takes the
/// place of the one before as a new file.
pub fn write_program(path: &Path, script: &str) {
    let _starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);

    let new = path.with_extension("new");

    std::fs::write(&new, script).expect("writing a program");
    std::fs::set_permissions(&new, Permissions::from_mode(0o755)).expect("making it a program");
    std::fs::rename(&new, path).expect("putting a program in place");
}

/// How a command ended, and what it printed.
pub struct Finished {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Finished {
    /// What it printed, as text.
    pub fn text(&self) -> &str {
        std::str::from_utf8(&self.stdout).expect("stdout is UTF-8")
    }

    /// What it printed, as one JSON value.
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(self.text()).expect("stdout is JSON")
    }

    /// Each line it printed, as a JSON value.
    pub fn json_lines(&self) -> Vec<serde_json::Value> {
        self.text()
            .lines()
            .map(|line| serde_json::from_str(line).expect("each line of stdout is JSON"))
            .collect()
    }

    /// Checks that it ended with `code`, showing its stderr if it didn't.
    #[track_caller]
    pub fn assert_code(&self, code: i32) -> &Self {
        assert_eq!(self.code, code, "its stderr: {}", self.stderr);

        self
    }
}

/// A command that's running, killed if it's dropped before it ends.
pub struct Running {
    child: Child,
    stdout: Option<JoinHandle<Vec<u8>>>,
    stderr: Option<JoinHandle<Vec<u8>>>,
}

impl Running {
    /// Starts `command`, with `input` as its stdin.
    pub fn start(command: &mut Command, input: &[u8]) -> Self {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = {
            let _starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner);

            #[expect(clippy::disallowed_methods, reason = "this has the lock")]
            command.spawn().expect("starting a command")
        };

        let mut stdin = child.stdin.take().expect("its stdin is piped");
        let stdout = drain(child.stdout.take().expect("its stdout is piped"));
        let stderr = drain(child.stderr.take().expect("its stderr is piped"));
        let input = input.to_owned();

        // A command that fails early may leave its input unread.
        std::thread::spawn(move || stdin.write_all(&input));

        Self {
            child,
            stdout: Some(stdout),
            stderr: Some(stderr),
        }
    }

    fn status(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().expect("checking on a command")
    }

    /// Whether it's still running `duration` from now.
    pub fn outlasts(&mut self, duration: Duration) -> bool {
        !holds_by(Instant::now() + duration, || self.status().is_some())
    }

    /// Sends it `signal`.
    pub fn signal(&self, signal: Signal) {
        let id = i32::try_from(self.child.id()).expect("a process ID fits");

        nix::sys::signal::kill(Pid::from_raw(id), signal).expect("signalling a command");
    }

    /// Waits for it to end, and for every process it started to let go of its output.
    pub fn wait(mut self) -> Finished {
        let deadline = Instant::now() + TIMEOUT;

        assert!(
            holds_by(deadline, || self.status().is_some()),
            "a command is still running"
        );

        let status = self.status().expect("the command has ended");
        let output = |reader: Option<JoinHandle<Vec<u8>>>| {
            let reader = reader.expect("a command is waited for once");

            assert!(
                holds_by(deadline, || reader.is_finished()),
                "a command has ended, but one that it started still holds its output"
            );

            reader.join().expect("its output was read")
        };

        Finished {
            code: code(status),
            stdout: output(self.stdout.take()),
            stderr: String::from_utf8_lossy(&output(self.stderr.take())).into_owned(),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // It has usually ended, and then there's nothing to kill.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
