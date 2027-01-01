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
use crate::log::Log;
use crate::log::OfBranch;
use crate::log::UnreadableLog;
use crate::name::Subject;

/// What the names of the writers' branches start with: every branch here is one.
const BRANCHES: &str = "refs/heads/";

/// What the names of the refs of each branch's asks start with.
const ASKS: &str = "refs/needs/";

/// The name of a log's file, in its subject's directory.
const LOG: &str = "log.jsonl";

/// A subject's log on a branch.
struct OnBranch<'a, 'b> {
    subject: &'a Subject,
    branch: &'b str,

    /// The commit that the branch is at.
    commit: &'b str,
}

impl OnBranch<'_, '_> {
    fn path(&self) -> String {
        format!("{}/{LOG}", self.subject)
    }

    /// What it's called in an error.
    fn name(&self) -> Arc<str> {
        format!("{} on {}", self.path(), self.branch).into()
    }
}

/// Why a store can't do what was asked.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{} is not a store; create it with `supercompactor init`", .0.display())]
    NotAStore(PathBuf),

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

        if path.join(".git").is_dir() {
            Ok(Self {
                git: Git::new(&path),
            })
        } else {
            Err(StoreError::NotAStore(path))
        }
    }

    /// The ref of each branch's asks, sorted, with the commit that it's at. What reads every
    /// writer's asks waits on each of them.
    pub fn asks(&self) -> Result<Vec<(String, String)>, StoreError> {
        let refs = self.git.refs(ASKS)?;

        Ok(refs
            .tips
            .into_iter()
            .map(|(branch, commit)| (format!("{ASKS}{branch}"), commit))
            .collect())
    }

    /// The subjects with a log in `commit`.
    fn subjects_in(&self, commit: &str) -> Result<BTreeSet<Subject>, GitError> {
        let files = self.git.files(commit)?;

        Ok(files
            .iter()
            .filter_map(|path| {
                let (subject, name) = str::from_utf8(path).ok()?.split_once('/')?;

                (name == LOG).then(|| Subject::parse(subject)).flatten()
            })
            .collect())
    }

    /// The subjects with a log on any branch.
    pub fn subjects(&self) -> Result<BTreeSet<Subject>, StoreError> {
        let branches = self.git.refs(BRANCHES)?;
        let mut subjects = BTreeSet::new();

        if !branches.broken.is_empty() {
            Err(StoreError::BrokenBranch(branches.broken.join("; ")))?;
        }

        for (_, commit) in &branches.tips {
            subjects.append(&mut self.subjects_in(commit)?);
        }

        Ok(subjects)
    }

    /// What each of `logs` holds.
    fn read(&self, logs: &[OnBranch<'_, '_>]) -> Vec<Result<Vec<u8>, UnreadableLog>> {
        let names: Vec<String> = logs
            .iter()
            .map(|log| format!("{}:{}", log.commit, log.path()))
            .collect();

        match (self.git.files_at(&names), logs) {
            (Ok(files), _) => logs
                .iter()
                .zip(files)
                .map(|(log, contents)| contents.ok_or_else(|| UnreadableLog::Lost(log.name())))
                .collect(),

            (Err(error), [_]) => vec![Err(error.into())],

            // Git gives up at the first one that's damaged, and the others may be fine.
            (Err(_), _) => logs
                .iter()
                .flat_map(|log| self.read(std::slice::from_ref(log)))
                .collect(),
        }
    }

    /// The log of each of `subjects`, from every branch. One without a log has an empty one.
    pub fn logs<'a>(
        &self,
        subjects: &'a BTreeSet<Subject>,
    ) -> Result<BTreeMap<&'a Subject, Log>, StoreError> {
        let branches = self.git.refs(BRANCHES)?;
        let mut broken = branches.broken;
        let mut on_branches = Vec::new();

        for (branch, commit) in &branches.tips {
            match self.subjects_in(commit) {
                Ok(listed) => {
                    let with_log = subjects.iter().filter(|subject| listed.contains(subject));

                    on_branches.extend(with_log.map(|subject| OnBranch {
                        subject,
                        branch,
                        commit,
                    }));
                }

                Err(error) => broken.push(format!("{branch}: {error}")),
            }
        }

        let mut of_branches: BTreeMap<&Subject, Vec<OfBranch>> = subjects
            .iter()
            .map(|subject| {
                let broken = broken.iter().map(|error| OfBranch {
                    name: Arc::default(),
                    contents: Err(UnreadableLog::Branch(error.clone())),
                });

                (subject, broken.collect())
            })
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
                let texts = lines.into_iter().map(|line| line.text).collect::<Vec<_>>();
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
    fn asks_lists_each_branchs_ref() {
        let repo = Repo::new();
        let commit = repo.commit("alpha/log.jsonl", "{}\n");

        for branch in ["main", "laptop"] {
            repo.git(&["update-ref", &format!("refs/needs/{branch}"), "HEAD"]);
        }

        let names = ["refs/needs/laptop", "refs/needs/main"];

        assert_eq!(
            open(&repo).asks().unwrap(),
            names.map(|name| (name.to_owned(), commit.clone()))
        );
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

        testing::write(&repo.path().join(".git/refs/heads/broken"), "?");

        assert!(matches!(
            open(&repo).subjects(),
            Err(StoreError::BrokenBranch(_))
        ));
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

        assert!(damaged[1].starts_with("!git failed: "), "{damaged:?}");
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

            read[0].starts_with("{\"a\":1}!git can't read a branch: ")
                && read[1].starts_with("!git can't read a branch: ")
        };

        assert!(is_told(), "a commit that's lost");

        testing::write(&repo.path().join(".git/refs/heads/laptop"), "?");

        assert!(is_told(), "a ref that isn't a commit");
    }
}
