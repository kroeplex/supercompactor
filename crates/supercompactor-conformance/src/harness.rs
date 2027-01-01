//! The fixture every test runs in: the command under test, and a scratch directory that
//! stands in for its user's home.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use tempfile::TempDir;

use crate::process::Finished;
use crate::process::Running;

/// The variable naming the command under test.
const BINARY: &str = "SUPERCOMPACTOR_BIN";

/// The directory for temporary files, in the scratch directory.
const TEMPORARY: &str = "tmp";

/// The path that `SUPERCOMPACTOR_BIN` names, a relative one being taken from the workspace's
/// root, or `None` when it's unset.
fn binary() -> Option<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");

    std::env::var_os(BINARY).map(|binary| root.join(binary))
}

/// The command under test, and a scratch directory that's removed when the test ends.
pub struct Harness {
    binary: PathBuf,
    root: PathBuf,

    /// The environment variables set for every command, over the harness's own.
    environment: RefCell<BTreeMap<String, String>>,

    _scratch: TempDir,
}

impl Harness {
    fn new(binary: PathBuf) -> Self {
        let scratch = tempfile::tempdir().expect("creating a scratch directory");
        let root = std::fs::canonicalize(scratch.path()).expect("resolving the scratch path");
        std::fs::create_dir(root.join(TEMPORARY)).expect("creating a directory in it");

        Self {
            binary,
            root,
            environment: RefCell::default(),
            _scratch: scratch,
        }
    }

    /// Runs `body` on the command under test in a fresh scratch directory. Each test that
    /// calls it is ignored unless asked for, as it needs `SUPERCOMPACTOR_BIN`.
    pub fn test(body: impl FnOnce(&Self)) {
        let binary = binary().expect("SUPERCOMPACTOR_BIN names the command to test");

        body(&Self::new(binary));
    }

    /// Sets the environment variable `name` to `value` for every command from now on.
    pub fn set_env(&self, name: &str, value: &str) {
        self.environment
            .borrow_mut()
            .insert(name.to_owned(), value.to_owned());
    }

    /// Undoes `set_env` for `name`.
    pub fn unset_env(&self, name: &str) {
        self.environment.borrow_mut().remove(name);
    }

    /// The path of the command under test.
    pub fn binary(&self) -> &Path {
        &self.binary
    }

    /// The path of `name` in the scratch directory.
    pub fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// Writes `contents` to `name` in the scratch directory, with its parent directories.
    pub fn write(&self, name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(name);
        let parent = path.parent().expect("a scratch file has a parent");

        std::fs::create_dir_all(parent).expect("creating a scratch directory");
        std::fs::write(&path, contents).expect("writing a scratch file");

        path
    }

    /// `program`, to run in the scratch directory as a user whose home it is, with none of
    /// the tester's own environment but `PATH`.
    pub fn command(&self, program: impl AsRef<Path>) -> Command {
        let mut command = Command::new(program.as_ref());
        command
            .current_dir(&self.root)
            .env_clear()
            .envs(std::env::var_os("PATH").map(|path| ("PATH", path)))
            .env("HOME", &self.root)
            .env("TMPDIR", self.root.join(TEMPORARY))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Sam Writer")
            .env("GIT_AUTHOR_EMAIL", "sam@example.com")
            .env("GIT_COMMITTER_NAME", "Kim Keeper")
            .env("GIT_COMMITTER_EMAIL", "kim@example.com")
            .envs(self.environment.borrow().iter());
        command
    }

    /// Starts the command under test with `arguments`, and `input` as its stdin.
    pub fn start(&self, arguments: &[&str], input: impl AsRef<[u8]>) -> Running {
        Running::start(self.command(&self.binary).args(arguments), input.as_ref())
    }

    /// Runs the command under test with `arguments` and `input` to its end.
    pub fn run_with(&self, arguments: &[&str], input: impl AsRef<[u8]>) -> Finished {
        self.start(arguments, input).wait()
    }

    /// Runs the command under test with `arguments`, and nothing on stdin, to its end.
    pub fn run(&self, arguments: &[&str]) -> Finished {
        self.run_with(arguments, "")
    }

    /// Runs the command under test with `arguments`, expecting it to succeed.
    #[track_caller]
    pub fn succeed(&self, arguments: &[&str]) -> Finished {
        let finished = self.run(arguments);

        finished.assert_code(0);

        finished
    }
}
