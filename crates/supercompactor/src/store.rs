//! The store: a git repo with a log of records for each subject. Each branch is one writer's,
//! such as one computer's, and is only added to.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use crate::git::Git;
use crate::git::GitError;
use crate::git::Refs;
use crate::log::Log;
use crate::log::OfBranch;
use crate::log::UnreadableLog;
use crate::name::Subject;

/// Where git has the writers' branches: every branch here is one.
const BRANCHES: &str = "refs/heads";

/// Where git has the refs of each branch's asks.
const ASKS: &str = "refs/needs";

/// The name of a log's file, in its subject's directory.
const LOG: &str = "log.jsonl";

/// A writer's branch.
struct Branch {
    name: String,

    /// The commit that it's at.
    commit: String,

    /// The subjects that it has a log of.
    subjects: BTreeSet<Subject>,
}

/// A subject's log on a branch.
struct OnBranch<'a, 'b> {
    subject: &'a Subject,
    branch: &'b Branch,
}

impl OnBranch<'_, '_> {
    fn path(&self) -> String {
        format!("{}/{LOG}", self.subject)
    }

    /// What it's called in an error.
    fn name(&self) -> Arc<str> {
        format!("{} on {}", self.path(), self.branch.name).into()
    }
}

/// What can be told of any subject's log on branches with this wrong with them.
fn of_broken(broken: &[String]) -> Vec<OfBranch> {
    broken
        .iter()
        .map(|error| OfBranch {
            name: Arc::default(),
            contents: Err(UnreadableLog::Branch(error.clone())),
        })
        .collect()
}

/// Why a store can't do what was asked.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{} is not a store; create it with `supercompactor init`", .0.display())]
    NotAStore(PathBuf),

    #[error(
        "{} keeps its branches in tables, and git doesn't tell if those are damaged; \
         with every writer stopped, convert it with `git refs migrate --ref-format=files`",
        .0.display(),
    )]
    Tables(PathBuf),

    #[error("git can't read a branch: {0}")]
    BrokenBranch(String),

    #[error("finding the store: {0}")]
    Path(#[from] io::Error),

    #[error(transparent)]
    Git(#[from] GitError),
}

/// A store on this computer.
pub struct Store {
    git: Git,
}

impl Store {
    /// The store at `path`.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let path = std::path::absolute(path)?;
        let in_git = path.join(".git");

        if !in_git.is_dir() {
            Err(StoreError::NotAStore(path))
        } else if in_git.join("refs/heads").is_file() {
            // Git leaves a file there if it keeps a repo's refs in tables.
            Err(StoreError::Tables(path))
        } else {
            Ok(Self {
                git: Git::new(&path),
            })
        }
    }

    /// The ref of each branch's asks, and what of them git can't read. What reads every
    /// writer's asks waits on each of these refs.
    pub fn asks(&self) -> Result<Refs, StoreError> {
        Ok(self.git.refs(ASKS)?)
    }

    /// The subjects with a log in `commit`.
    fn subjects_in(&self, commit: &str) -> Result<BTreeSet<Subject>, GitError> {
        let files = self.git.files(commit)?;

        Ok(files
            .iter()
            .filter_map(|path| {
                let mut parts = str::from_utf8(path).ok()?.split('/');
                let subject = parts.next()?;

                // A directory in a log's place counts too, and can't be read as one.
                (parts.next() == Some(LOG))
                    .then(|| Subject::parse(subject))
                    .flatten()
            })
            .collect())
    }

    /// Each branch that can be read, and what's wrong with the others.
    fn branches(&self) -> Result<(Vec<Branch>, Vec<String>), GitError> {
        let prefix = format!("{BRANCHES}/");
        let Refs { tips, mut broken } = self.git.refs(BRANCHES)?;
        let mut branches = Vec::new();

        for (name, commit) in tips {
            match self.subjects_in(&commit) {
                Ok(subjects) => branches.push(Branch {
                    name: name.strip_prefix(&prefix).unwrap_or(&name).to_owned(),
                    commit,
                    subjects,
                }),

                Err(error) => broken.push(format!("{name}: {error}")),
            }
        }

        Ok((branches, broken))
    }

    /// The subjects with a log on any branch.
    pub fn subjects(&self) -> Result<BTreeSet<Subject>, StoreError> {
        let (branches, broken) = self.branches()?;

        if broken.is_empty() {
            Ok(branches
                .into_iter()
                .flat_map(|branch| branch.subjects)
                .collect())
        } else {
            Err(StoreError::BrokenBranch(broken.join("; ")))
        }
    }

    /// What each of `logs` holds.
    fn read(&self, logs: &[OnBranch<'_, '_>]) -> Vec<Result<Vec<u8>, UnreadableLog>> {
        let names: Vec<String> = logs
            .iter()
            .map(|log| format!("{}:{}", log.branch.commit, log.path()))
            .collect();

        match (self.git.files_at(&names), logs) {
            (Ok(files), _) => logs
                .iter()
                .zip(files)
                .map(|(log, contents)| contents.ok_or_else(|| UnreadableLog::Lost(log.name())))
                .collect(),

            (Err(_), []) => Vec::new(),

            (Err(error), [log]) => vec![Err(UnreadableLog::Git {
                log: log.name(),
                error,
            })],

            // Git gives up at the first one that's damaged, and the others may be fine.
            (Err(_), _) => {
                let (one, other) = logs.split_at(logs.len() / 2);

                [self.read(one), self.read(other)]
                    .into_iter()
                    .flatten()
                    .collect()
            }
        }
    }

    /// The log of each of `subjects`, from every branch. One without a log has an empty one.
    pub fn logs<'a>(
        &self,
        subjects: &'a BTreeSet<Subject>,
    ) -> Result<BTreeMap<&'a Subject, Log>, StoreError> {
        let (branches, broken) = self.branches()?;

        let on_branches: Vec<OnBranch<'_, '_>> = branches
            .iter()
            .flat_map(|branch| {
                subjects
                    .iter()
                    .filter(|subject| branch.subjects.contains(subject))
                    .map(move |subject| OnBranch { subject, branch })
            })
            .collect();

        let mut of_branches: BTreeMap<&Subject, Vec<OfBranch>> = subjects
            .iter()
            .map(|subject| (subject, of_broken(&broken)))
            .collect();

        for (log, contents) in on_branches.iter().zip(self.read(&on_branches)) {
            of_branches.entry(log.subject).or_default().push(OfBranch {
                name: log.name(),
                contents,
            });
        }

        Ok(of_branches
            .into_iter()
            .map(|(subject, of_branches)| (subject, Log::new(of_branches)))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;
    use crate::testing::Repo;

    fn open(repo: &Repo) -> Store {
        Store::open(repo.path()).unwrap()
    }

    /// These subjects.
    fn subjects(names: &[&str]) -> BTreeSet<Subject> {
        names
            .iter()
            .map(|name| Subject::parse(name).unwrap())
            .collect()
    }

    /// What can be read of each of these subjects' logs, with a `!` and the error if there's
    /// one.
    fn read(store: &Store, names: &[&str]) -> Vec<String> {
        let subjects = subjects(names);

        store
            .logs(&subjects)
            .unwrap()
            .into_values()
            .map(|log| {
                let (lines, unreadable) = log.legible();
                let texts: Vec<Vec<u8>> = lines.into_iter().map(|line| line.text).collect();
                let error = unreadable.map_or(String::new(), |error| format!("!{error}"));

                format!("{}{error}", String::from_utf8(texts.concat()).unwrap())
            })
            .collect()
    }

    #[test]
    fn open_needs_a_store() {
        let repo = Repo::new();
        let inner = repo.path().join("inner");
        std::fs::create_dir(&inner).unwrap();

        let failed = Store::open(&inner).err().unwrap();

        assert_eq!(
            failed.to_string(),
            format!(
                "{} is not a store; create it with `supercompactor init`",
                inner.display()
            )
        );
    }

    #[test]
    fn open_refuses_branches_in_tables() {
        let repo = Repo::new();
        repo.commit("alpha/log.jsonl", "{}\n");
        repo.git(&["refs", "migrate", "--ref-format=reftable"]);

        assert!(matches!(
            Store::open(repo.path()),
            Err(StoreError::Tables(_))
        ));

        repo.git(&["refs", "migrate", "--ref-format=files"]);

        assert_eq!(open(&repo).subjects().unwrap(), subjects(&["alpha"]));
    }

    #[test]
    fn asks_lists_each_branchs_ref() {
        let repo = Repo::new();
        let commit = repo.commit("alpha/log.jsonl", "{}\n");

        for branch in ["main", "laptop"] {
            repo.git(&["update-ref", &format!("refs/needs/{branch}"), "HEAD"]);
        }

        testing::write(&repo.path().join(".git/refs/needs/studio"), "?");

        let names = ["refs/needs/laptop", "refs/needs/main"];
        let asks = open(&repo).asks().unwrap();

        assert_eq!(
            asks.tips,
            names.map(|name| (name.to_owned(), commit.clone())).into()
        );
        assert_eq!(asks.broken, ["refs/needs/studio"]);
    }

    #[test]
    fn subjects_are_those_with_a_log_on_any_branch() {
        let repo = Repo::new();

        assert_eq!(open(&repo).subjects().unwrap(), BTreeSet::new());

        for path in [
            "alpha/log.jsonl",
            "log.jsonl",
            "beta/notes.txt",
            "beta/deeper/log.jsonl",
            "a b/log.jsonl",
        ] {
            repo.commit(path, "{}\n");
        }

        repo.git(&["checkout", "-q", "-b", "laptop"]);
        repo.commit("gamma/log.jsonl", "{}\n");
        repo.git(&["checkout", "-q", "main"]);

        assert_eq!(
            open(&repo).subjects().unwrap(),
            subjects(&["alpha", "gamma"])
        );

        repo.lose("laptop");

        let fails = || matches!(open(&repo).subjects(), Err(StoreError::BrokenBranch(_)));

        assert!(fails(), "a commit that's lost");

        testing::write(&repo.path().join(".git/refs/heads/laptop"), "?");

        assert!(fails(), "a ref that isn't a commit");
    }

    #[test]
    fn logs_reads_what_every_branch_has() {
        let repo = Repo::new();

        assert_eq!(read(&open(&repo), &["alpha"]), [""]);

        repo.commit("alpha/log.jsonl", "{\"a\":1}\n");
        repo.commit("beta/log.jsonl", "{\"b\":1}\n");
        repo.git(&["checkout", "-q", "-b", "laptop"]);
        repo.commit("alpha/log.jsonl", "{\"a\":1}\n{\"a\":2}\n");
        testing::write(&repo.path().join("alpha/log.jsonl"), "not committed");

        assert_eq!(
            read(&open(&repo), &["alpha", "beta", "gamma"]),
            [r#"{"a":1}{"a":2}"#, r#"{"b":1}"#, ""]
        );
    }

    #[test]
    fn logs_tells_which_cant_be_read() {
        let repo = Repo::new();

        for subject in ["alpha", "beta", "delta"] {
            repo.commit(
                &format!("{subject}/log.jsonl"),
                &format!("{{\"on\":\"{subject}\"}}\n"),
            );
        }

        repo.lose("main:alpha/log.jsonl");

        let names = ["alpha", "beta", "delta"];
        let lost = "!git can't read alpha/log.jsonl on main";

        assert_eq!(
            read(&open(&repo), &names),
            [lost, r#"{"on":"beta"}"#, r#"{"on":"delta"}"#]
        );

        repo.commit_damaged("beta/log.jsonl");
        let damaged = read(&open(&repo), &names);

        assert!(
            damaged[1].starts_with("!beta/log.jsonl on main: git failed: "),
            "{damaged:?}"
        );
        assert_eq!([&damaged[0], &damaged[2]], [lost, r#"{"on":"delta"}"#]);
    }

    #[test]
    fn logs_tells_of_a_branch_that_cant_be_read() {
        let repo = Repo::new();
        repo.commit("alpha/log.jsonl", "{\"a\":1}\n");
        repo.git(&["checkout", "-q", "-b", "laptop"]);
        repo.commit("alpha/log.jsonl", "{\"a\":1}\n{\"a\":2}\n");
        repo.lose("laptop");

        let is_told = || {
            let read = read(&open(&repo), &["alpha", "beta"]);

            read[0].starts_with("{\"a\":1}!git can't read a branch: refs/heads/laptop")
                && read[1].starts_with("!git can't read a branch: refs/heads/laptop")
        };

        assert!(is_told(), "a commit that's lost");

        testing::write(&repo.path().join(".git/refs/heads/laptop"), "?");

        assert!(is_told(), "a ref that isn't a commit");
    }

    #[test]
    fn logs_tells_of_a_directory_in_a_logs_place() {
        let repo = Repo::new();
        repo.commit("alpha/log.jsonl/part", "{}\n");

        assert_eq!(
            read(&open(&repo), &["alpha"]),
            ["!line 1 of alpha/log.jsonl on main isn't a JSON object"]
        );
    }
}
