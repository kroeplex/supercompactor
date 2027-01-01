//! Made-up trees of files, some of which can't be read, and git repos, for tests.

use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use crate::git;

/// A file with this text, with the directories above it.
pub fn write(path: &Path, text: &str) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();

    path.to_path_buf()
}

/// A file or a directory that can't be read until this is dropped.
#[cfg(unix)]
pub struct Locked(PathBuf);

#[cfg(unix)]
impl Locked {
    /// Takes away every permission on `path`, or gives `None` for a user, such as root, who
    /// can read it all the same.
    pub fn new(path: &Path) -> Option<Self> {
        let locked = Self(path.to_path_buf());
        locked.set_mode(0);

        let is_read = path.read_dir().is_ok() || std::fs::read(path).is_ok();

        (!is_read).then_some(locked)
    }

    fn set_mode(&self, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;

        let permissions = std::fs::Permissions::from_mode(mode);

        std::fs::set_permissions(&self.0, permissions).unwrap();
    }
}

#[cfg(unix)]
impl Drop for Locked {
    fn drop(&mut self) {
        self.set_mode(0o700);
    }
}

/// A git repo in a directory that's deleted with it, made by git itself.
pub struct Repo(tempfile::TempDir);

impl Repo {
    /// An empty one, with `main` checked out.
    pub fn new() -> Self {
        let repo = Self(tempfile::tempdir().unwrap());
        repo.git(&["init", "-q", "-b", "main"]);

        repo
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// What git prints for these arguments, without the newline at the end, whatever the
    /// user's own settings are and whatever repo the environment points it at.
    pub fn git(&self, arguments: &[&str]) -> String {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(self.path())
            .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com"])
            .args(arguments)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");

        for variable in git::REPO_VARIABLES {
            command.env_remove(variable);
        }

        let output = command.output().unwrap();

        let error = String::from_utf8_lossy(&output.stderr);

        assert!(output.status.success(), "git {arguments:?}: {error}");

        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }

    /// Commits this file with this text to the branch that's checked out, and gives the commit.
    pub fn commit(&self, path: &str, text: &str) -> String {
        write(&self.path().join(path), text);
        self.git(&["add", "-f", path]);
        self.git(&["commit", "-q", "-m", "A commit"]);

        self.git(&["rev-parse", "HEAD"])
    }

    /// Where git keeps what it has for `name`, such as `main:notes.txt`.
    fn object(&self, name: &str) -> PathBuf {
        let id = self.git(&["rev-parse", name]);
        let (directory, file) = id.split_at(2);

        self.path().join(".git/objects").join(directory).join(file)
    }

    /// Loses what git has for `name`.
    pub fn lose(&self, name: &str) {
        std::fs::remove_file(self.object(name)).unwrap();
    }

    /// Commits a log to this path of which git can only read the start.
    pub fn commit_damaged(&self, path: &str) {
        let lines: String = (0..1000).map(|i| format!("{{\"n\":{i}}}\n")).collect();
        self.commit(path, &lines);

        let object = self.object(&format!("HEAD:{path}"));
        let contents = std::fs::read(&object).unwrap();

        std::fs::remove_file(&object).unwrap();
        std::fs::write(&object, &contents[..contents.len() / 2]).unwrap();
    }
}
