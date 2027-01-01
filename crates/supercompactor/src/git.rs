//! Runs the `git` command on one repo, whatever repo the environment points it at.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;

/// The variables that would point git at another repo or index.
const REPO_VARIABLES: [&str; 7] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIR",
    "GIT_INDEX_FILE",
    "GIT_NAMESPACE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_WORK_TREE",
];

/// What git's warning on a ref that it leaves out says, such as one whose file holds no
/// commit's ID.
const BROKEN_REF: &str = "ignoring broken ref";

/// A git command that didn't work.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("running git: {0}")]
    Unstarted(#[from] io::Error),

    /// It failed, with this on its stderr.
    #[error("git failed: {0}")]
    Failed(String),
}

/// What a git command that worked printed.
struct Printed {
    stdout: Vec<u8>,

    /// Its warnings, in English.
    stderr: String,
}

/// The refs under a prefix.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Refs {
    /// Each ref's name without the prefix, and the commit that it's at, sorted by name.
    pub tips: Vec<(String, String)>,

    /// Git's warning on each ref that it can't read.
    pub broken: Vec<String>,
}

/// The file that `printed`, from `git cat-file --batch`, starts with, or `None` in place of one
/// that isn't there, and what comes after it. There's nothing if it was cut short.
fn split_file(printed: &[u8]) -> Option<(Option<Vec<u8>>, &[u8])> {
    let end = printed.iter().position(|&byte| byte == b'\n')?;
    let (header, rest) = (&printed[..end], &printed[end + 1..]);

    if header.ends_with(b" missing") {
        Some((None, rest))
    } else {
        let size = str::from_utf8(header).ok()?.rsplit(' ').next()?;
        let size: usize = size.parse().ok()?;

        Some((Some(rest.get(..size)?.to_vec()), rest.get(size + 1..)?))
    }
}

/// A repo, as the `git` command works on it.
#[derive(Clone, Debug)]
pub struct Git {
    repo: PathBuf,
}

impl Git {
    /// The repo whose working tree is at `repo`, an absolute path.
    pub fn new(repo: &Path) -> Self {
        Self {
            repo: repo.to_path_buf(),
        }
    }

    /// A command that runs git on this repo and no other.
    fn command(&self) -> Command {
        let option = |name: &str, path: &Path| {
            let mut option = OsString::from(name);
            option.push(path);

            option
        };

        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(&self.repo)
            .arg(option("--git-dir=", &self.repo.join(".git")))
            .arg(option("--work-tree=", &self.repo));

        for variable in REPO_VARIABLES {
            command.env_remove(variable);
        }

        command.env("LC_ALL", "C");
        command
    }

    /// Runs git with these arguments and `stdin`.
    fn run(&self, arguments: &[&str], stdin: &[u8]) -> Result<Printed, GitError> {
        let mut child = self
            .command()
            .args(arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;

        let pipe = child.stdin.take();

        // Written beside the read, as git prints before it has read everything.
        let output = std::thread::scope(|scope| {
            scope.spawn(move || {
                // It fails if git stops reading, and then git says why.
                pipe.map(|mut pipe| pipe.write_all(stdin))
            });

            child.wait_with_output()
        })?;

        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();

        if output.status.success() {
            Ok(Printed {
                stdout: output.stdout,
                stderr,
            })
        } else {
            Err(GitError::Failed(stderr))
        }
    }

    /// The refs whose names start with `prefix`.
    pub fn refs(&self, prefix: &str) -> Result<Refs, GitError> {
        let format = "--format=%(refname) %(objectname)";
        let printed = self.run(&["for-each-ref", format, prefix], b"")?;

        let tips: BTreeSet<(String, String)> = String::from_utf8_lossy(&printed.stdout)
            .lines()
            .filter_map(|line| line.strip_prefix(prefix)?.split_once(' '))
            .map(|(name, commit)| (name.to_owned(), commit.to_owned()))
            .collect();

        Ok(Refs {
            tips: tips.into_iter().collect(),
            broken: printed
                .stderr
                .lines()
                .filter(|line| line.contains(BROKEN_REF))
                .map(str::to_owned)
                .collect(),
        })
    }

    /// The path of each file in `commit`.
    pub fn files(&self, commit: &str) -> Result<Vec<Vec<u8>>, GitError> {
        let printed = self.run(&["ls-tree", "-r", "-z", "--name-only", commit], b"")?;

        Ok(printed
            .stdout
            .split(|&byte| byte == 0)
            .filter(|path| !path.is_empty())
            .map(<[u8]>::to_vec)
            .collect())
    }

    /// What the file at each of `names` holds, such as `COMMIT:PATH`, or `None` for one that
    /// isn't there or has been lost. No name has a newline.
    pub fn files_at(&self, names: &[String]) -> Result<Vec<Option<Vec<u8>>>, GitError> {
        let mut stdin = names.join("\n").into_bytes();
        stdin.push(b'\n');

        let printed = self.run(&["cat-file", "--batch"], &stdin)?;
        let mut rest = &printed.stdout[..];

        names
            .iter()
            .map(|name| {
                let (file, after) = split_file(rest)
                    .ok_or_else(|| GitError::Failed(format!("it didn't print {name} whole")))?;

                rest = after;

                Ok(file)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;
    use crate::testing::Repo;

    #[test]
    fn refs_are_sorted_and_tell_what_is_broken() {
        let repo = Repo::new();
        let git = Git::new(repo.path());

        assert_eq!(git.refs("refs/heads/").unwrap(), Refs::default());

        let commit = repo.commit("notes.txt", "Notes");

        for branch in ["team/b", "a"] {
            repo.git(&["branch", branch]);
        }

        testing::write(&repo.path().join(".git/refs/heads/broken"), "?");

        let refs = git.refs("refs/heads/").unwrap();
        let names = ["a", "main", "team/b"];

        assert_eq!(
            refs.tips,
            names.map(|name| (name.to_owned(), commit.clone()))
        );
        assert_eq!(refs.broken.len(), 1);
        assert!(refs.broken[0].contains("refs/heads/broken"));
        assert!(git.refs("refs/needs/").unwrap().broken.is_empty());
    }

    #[test]
    fn files_gives_each_path_as_it_is() {
        let repo = Repo::new();
        let names = ["a b/log.jsonl", "alpha/log.jsonl", "caf\u{e9}/new\nline"];

        for name in names {
            repo.commit(name, "");
        }

        let files = Git::new(repo.path()).files("main").unwrap();

        assert_eq!(files, names.map(|name| name.as_bytes().to_vec()));
    }

    #[test]
    fn files_at_gives_whole_contents() {
        let repo = Repo::new();
        let text = "{}\n\nalpha missing\n\u{e9}";
        repo.commit("alpha/log.jsonl", text);
        repo.commit("empty", "");
        repo.commit("lost", "Lost");
        repo.lose("main:lost");

        let git = Git::new(repo.path());
        let names = ["alpha/log.jsonl", "empty", "gone", "lost", "empty"];
        let files = git.files_at(&names.map(|name| format!("main:{name}")));

        assert_eq!(
            files.unwrap(),
            [Some(text), Some(""), None, None, Some("")].map(|file| file.map(Vec::from))
        );
        assert_eq!(git.files_at(&[]).unwrap(), [] as [Option<Vec<u8>>; 0]);
    }

    /// Git prints while it's still being told what to read, and both ways can fill up.
    #[test]
    fn files_at_reads_more_than_a_pipe_holds() {
        let repo = Repo::new();
        let text = "A line of a log.\n".repeat(100);
        repo.commit("alpha/log.jsonl", &text);

        let names = vec!["main:alpha/log.jsonl".to_owned(); 20_000];
        let files = Git::new(repo.path()).files_at(&names).unwrap();

        assert_eq!(files.len(), names.len());
        assert!(
            files
                .iter()
                .all(|file| file.as_deref() == Some(text.as_bytes()))
        );
    }

    #[test]
    fn run_tells_why_git_failed() {
        let repo = Repo::new();
        let git = Git::new(repo.path());

        let failed = git.files("gone").unwrap_err().to_string();

        assert!(failed.starts_with("git failed: fatal: "), "{failed}");

        repo.commit_damaged("alpha/log.jsonl");

        assert!(git.files_at(&["main:alpha/log.jsonl".to_owned()]).is_err());
    }

    #[test]
    fn run_works_on_no_repo_but_its_own() {
        let outer = Repo::new();
        outer.commit("alpha/log.jsonl", "{}\n");

        let inner = outer.path().join("inner");
        std::fs::create_dir(&inner).unwrap();

        assert!(Git::new(&inner).refs("refs/heads/").is_err());
    }
}
