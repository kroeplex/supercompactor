//! The store: a git repo with a log of records for each subject. Each branch is one writer's,
//! such as one computer's, and is only added to.

mod append;

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use crate::git::Git;
use crate::git::GitError;
use crate::git::Refs;
use crate::log::AllLogs;
use crate::log::Log;
use crate::log::LogName;
use crate::log::OfBranch;
use crate::log::UnreadableLog;
use crate::name::Subject;
use crate::record::Record;
use crate::stream;
use crate::stream::Entry;
use crate::stream::UnreadableStream;

pub use append::Appended;
pub use append::LockedStore;
pub use append::Problem;

/// Where git has the writers' branches: every branch here is one.
const BRANCHES: &str = "refs/heads";

/// The branch that a store writes unless it's told another.
const MAIN: &str = "main";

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

    fn name(&self) -> LogName {
        LogName {
            path: self.path().into(),
            branch: self.branch.name.as_str().into(),
        }
    }
}

/// What can be told of any subject's log on branches with this wrong with them.
fn of_broken(broken: &[String]) -> Vec<OfBranch> {
    broken
        .iter()
        .map(|error| OfBranch {
            name: LogName::default(),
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

    #[error("the store has no branch {0}")]
    NoBranch(String),

    #[error("the store has no branch checked out")]
    NoneCheckedOut,

    #[error("{since:?} is not a commit of {branch}, or came into it with a merge")]
    NotACursor { since: String, branch: String },

    #[error(transparent)]
    Stream(#[from] UnreadableStream),

    #[error(
        "{} writes {current}, not {branch}: rename the branch and its asks with every writer \
         stopped",
        .path.display(),
    )]
    OtherBranch {
        path: PathBuf,
        current: String,
        branch: String,
    },

    #[error("locking the store with {}: {error}", .path.display())]
    Lock { path: PathBuf, error: io::Error },

    #[error("another git process is at work in the store: it has the lock {}", .0.display())]
    Busy(PathBuf),

    #[error("there are no records to add")]
    NoRecords,

    #[error("{0} doesn't end in a newline, so it can't be added to")]
    HalfALine(LogName),

    #[error("the store has a file where the directory of {0}'s log has to be")]
    InTheWay(Subject),

    #[error("{} is in the way of a subject's log, and would have to be replaced", .0.display())]
    Occupied(PathBuf),

    #[error(
        "the store already has {other}, and its files can't be told from those of {subject} on \
         this computer"
    )]
    SameFiles { subject: Subject, other: Subject },

    #[error(transparent)]
    Log(#[from] UnreadableLog),

    #[error("finding the store at {}: {error}", .path.display())]
    Path { path: PathBuf, error: io::Error },

    #[error(transparent)]
    Git(#[from] GitError),
}

/// What to read of a branch.
#[derive(Clone, Copy, Debug, Default)]
pub struct Query<'a> {
    /// The branch, or else the one that's checked out.
    pub branch: Option<&'a str>,

    /// A commit on the branch: what it and those before it added is left out.
    pub since: Option<&'a str>,

    /// The subjects to read the logs of, or else all.
    pub subjects: Option<&'a BTreeSet<Subject>>,
}

/// The subjects whose logs are among the files at `paths`.
fn subjects(paths: &[Vec<u8>]) -> BTreeSet<Subject> {
    paths
        .iter()
        .filter_map(|path| {
            let mut parts = str::from_utf8(path).ok()?.split('/');
            let subject = parts.next()?;

            // A directory in a log's place counts too, and can't be read as one.
            (parts.next() == Some(LOG))
                .then(|| Subject::parse(subject))
                .flatten()
        })
        .collect()
}

/// The whole path of a store at `path`.
fn absolute(path: &Path) -> Result<PathBuf, StoreError> {
    std::path::absolute(path).map_err(|error| StoreError::Path {
        path: path.to_path_buf(),
        error,
    })
}

/// These logs, which are of all subjects that a store is known to have.
fn collect(logs: BTreeMap<&Subject, Log>) -> AllLogs {
    AllLogs::new(
        logs.into_iter()
            .map(|(subject, log)| (subject.clone(), log))
            .collect(),
    )
}

/// The logs of all subjects as they were last read.
struct Kept {
    /// The commit that each branch was at.
    tips: BTreeMap<String, String>,
    logs: Arc<AllLogs>,
}

/// A store on this computer.
pub struct Store {
    git: Git,

    /// What `all_logs` gives for as long as no branch moves, as reading all of them takes long.
    kept: Mutex<Option<Kept>>,
}

impl Store {
    /// Git's own directory in the store, where programs keep what isn't for other machines.
    pub fn directory(&self) -> PathBuf {
        self.git.directory()
    }

    /// The store at `path`.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let path = absolute(path)?;
        let in_git = path.join(".git");

        if !in_git.is_dir() {
            Err(StoreError::NotAStore(path))
        } else if in_git.join("refs/heads").is_file() {
            // Git leaves a file there if it keeps a repo's refs in tables.
            Err(StoreError::Tables(path))
        } else {
            Ok(Self {
                git: Git::new(&path),
                kept: Mutex::default(),
            })
        }
    }

    /// Makes a store at `path` that adds to `branch`, or else to `main`. One that's already there
    /// is opened, unless it adds to another branch than `branch`.
    pub fn init(path: &Path, branch: Option<&str>) -> Result<Self, StoreError> {
        let path = absolute(path)?;

        std::fs::create_dir_all(&path).map_err(|error| StoreError::Path {
            path: path.clone(),
            error,
        })?;

        Git::init(&path, branch.unwrap_or(MAIN))?;

        let store = Self::open(&path)?;

        if let Some(branch) = branch {
            let (current, _) = store.find_branch(None)?;

            if current != branch {
                Err(StoreError::OtherBranch {
                    path,
                    current,
                    branch: branch.to_owned(),
                })?;
            }
        }

        Ok(store)
    }

    /// The ref of each branch's asks, and what of them git can't read. What reads every
    /// writer's asks waits on each of these refs.
    pub fn asks(&self) -> Result<Refs, StoreError> {
        Ok(self.git.refs(ASKS)?)
    }

    /// The subjects with a log in `commit`.
    fn subjects_in(&self, commit: &str) -> Result<BTreeSet<Subject>, GitError> {
        Ok(subjects(&self.git.files(commit)?))
    }

    /// Each of these branches that can be read, and what's wrong with the others.
    fn branches(&self, refs: Refs) -> (Vec<Branch>, Vec<String>) {
        let prefix = format!("{BRANCHES}/");
        let Refs { tips, mut broken } = refs;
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

        (branches, broken)
    }

    /// The same, if all of them can be read.
    fn whole_branches(&self, refs: Refs) -> Result<Vec<Branch>, StoreError> {
        let (branches, broken) = self.branches(refs);

        if broken.is_empty() {
            Ok(branches)
        } else {
            Err(StoreError::BrokenBranch(broken.join("; ")))
        }
    }

    /// The subjects with a log on any branch.
    pub fn subjects(&self) -> Result<BTreeSet<Subject>, StoreError> {
        let branches = self.whole_branches(self.git.refs(BRANCHES)?)?;

        Ok(branches
            .into_iter()
            .flat_map(|branch| branch.subjects)
            .collect())
    }

    /// The name of the branch `name`, or else of the one that's checked out, and the commit that
    /// it's at, if it has one yet.
    fn find_branch(&self, name: Option<&str>) -> Result<(String, Option<String>), StoreError> {
        let prefix = format!("{BRANCHES}/");
        let checked_out = self.git.checked_out()?;

        let branch = name
            .or_else(|| checked_out.as_deref()?.strip_prefix(&prefix))
            .ok_or(StoreError::NoneCheckedOut)?
            .to_owned();

        let Refs { mut tips, broken } = self.git.refs(BRANCHES)?;
        let tip = tips.remove(&format!("{prefix}{branch}"));

        match tip {
            None if !broken.is_empty() => Err(StoreError::BrokenBranch(broken.join("; "))),
            None if name.is_some() => Err(StoreError::NoBranch(branch)),
            tip => Ok((branch, tip)),
        }
    }

    /// The name of the branch that it adds to.
    pub fn branch(&self) -> Result<String, StoreError> {
        Ok(self.find_branch(None)?.0)
    }

    /// The commits of a branch at `tip`, or else after the one that `since` names. There's
    /// nothing if that isn't one of them.
    fn commits(
        &self,
        since: Option<&str>,
        tip: Option<&str>,
    ) -> Result<Option<Vec<String>>, GitError> {
        let cursor = since.map(|since| self.git.commit(since)).transpose()?;

        match (cursor, tip) {
            (None, None) => Ok(Some(Vec::new())),
            (None, Some(tip)) => self.git.commits(None, tip),
            (Some(Some(since)), Some(tip)) => self.git.commits(Some(&since), tip),
            (Some(_), _) => Ok(None),
        }
    }

    /// Each line that was added to a log on one branch, in the order of the commits. A program
    /// that keeps the last one's cursor can read on from there.
    pub fn read(&self, query: Query<'_>) -> Result<Vec<Entry>, StoreError> {
        let Query {
            branch,
            since,
            subjects,
        } = query;

        let (branch, tip) = self.find_branch(branch)?;

        let commits =
            self.commits(since, tip.as_deref())?
                .ok_or_else(|| StoreError::NotACursor {
                    since: since.unwrap_or_default().to_owned(),
                    branch: branch.clone(),
                })?;

        let paths = subjects.map_or_else(
            || vec![format!(":(glob)*/{LOG}")],
            |subjects| {
                subjects
                    .iter()
                    .map(|subject| format!("{subject}/{LOG}"))
                    .collect()
            },
        );

        let mut changes = self.git.changes(&commits, &paths)?;

        // A path also matches what's in a directory of that name.
        changes.retain(|change| match change.path.split_once('/') {
            Some((subject, LOG)) => Subject::parse(subject).is_some(),
            _ => false,
        });

        Ok(stream::read(&self.git, &branch, &changes)?)
    }

    /// What each of `logs` holds.
    fn contents(&self, logs: &[OnBranch<'_, '_>]) -> Vec<Result<Vec<u8>, UnreadableLog>> {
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

                [self.contents(one), self.contents(other)]
                    .into_iter()
                    .flatten()
                    .collect()
            }
        }
    }

    /// The latest record that a window of `subject`'s session gave, on the branch that this store
    /// adds to. Anything can have been added after it, such as a mark.
    pub fn latest_of_window(&self, subject: &Subject) -> Result<Option<Record>, StoreError> {
        let (name, tip) = self.find_branch(None)?;
        let subjects = BTreeSet::from([subject]);
        let own = self.own_branch(&name, tip.as_deref(), &subjects)?;
        let logs = self.own_logs(&own, subjects)?;

        let has_end = |record: &Record| {
            let source = record.source.as_ref();

            source.is_some_and(|source| source.end.is_some())
        };

        Ok(logs
            .values()
            .flat_map(|log| log.rsplit(|&byte| byte == b'\n'))
            .filter_map(|line| Record::read_stored(line).ok())
            .find(has_end))
    }

    /// The log of each of `subjects` from these branches, with what's wrong with the others.
    fn logs_on<'a>(
        &self,
        branches: &[Branch],
        broken: &[String],
        subjects: &'a BTreeSet<Subject>,
    ) -> BTreeMap<&'a Subject, Log> {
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
            .map(|subject| (subject, of_broken(broken)))
            .collect();

        for (log, contents) in on_branches.iter().zip(self.contents(&on_branches)) {
            of_branches.entry(log.subject).or_default().push(OfBranch {
                name: log.name(),
                contents,
            });
        }

        of_branches
            .into_iter()
            .map(|(subject, of_branches)| (subject, Log::new(of_branches)))
            .collect()
    }

    /// The log of each of `subjects`, from every branch. One without a log has an empty one.
    pub(crate) fn logs<'a>(
        &self,
        subjects: &'a BTreeSet<Subject>,
    ) -> Result<BTreeMap<&'a Subject, Log>, StoreError> {
        let (branches, broken) = self.branches(self.git.refs(BRANCHES)?);

        Ok(self.logs_on(&branches, &broken, subjects))
    }

    /// Reads the logs of all subjects on these branches, and keeps them. If one can't be read in
    /// full, they're read again the next time, as somebody may have mended it.
    fn read_all_logs(&self, refs: Refs) -> Result<Arc<AllLogs>, StoreError> {
        let tips = refs.tips.clone();
        let branches = self.whole_branches(refs)?;

        let subjects = branches
            .iter()
            .flat_map(|branch| branch.subjects.iter().cloned())
            .collect();

        let logs = Arc::new(collect(self.logs_on(&branches, &[], &subjects)));

        let kept = logs.are_whole().then(|| Kept {
            tips,
            logs: Arc::clone(&logs),
        });
        *self.kept.lock().unwrap_or_else(PoisonError::into_inner) = kept;

        Ok(logs)
    }

    /// The logs of all subjects with one on any branch. What git has lost since they were last read
    /// is noticed only once a branch moves.
    pub fn all_logs(&self) -> Result<Arc<AllLogs>, StoreError> {
        let refs = self.git.refs(BRANCHES)?;

        let kept = self
            .kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|kept| refs.broken.is_empty() && kept.tips == refs.tips)
            .map(|kept| Arc::clone(&kept.logs));

        kept.map_or_else(|| self.read_all_logs(refs), Ok)
    }

    /// The logs of all subjects with one on a branch that can be read, and those of `named`. Each
    /// says if there's a branch that can't be.
    pub fn legible_logs(&self, named: &BTreeSet<Subject>) -> Result<AllLogs, StoreError> {
        let (branches, broken) = self.branches(self.git.refs(BRANCHES)?);

        let subjects = branches
            .iter()
            .flat_map(|branch| &branch.subjects)
            .chain(named)
            .cloned()
            .collect();

        Ok(collect(self.logs_on(&branches, &broken, &subjects)))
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
                let texts: Vec<&[u8]> = lines.iter().map(|line| &line.text[..]).collect();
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
    fn init_makes_a_store_once() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("stores/mine");
        let branch = |store: Store| store.find_branch(None).unwrap().0;

        assert_eq!(
            branch(Store::init(&path, Some("studio")).unwrap()),
            "studio"
        );
        assert_eq!(branch(Store::init(&path, None).unwrap()), "studio");
        assert_eq!(
            branch(Store::init(&path, Some("studio")).unwrap()),
            "studio"
        );
        assert!(matches!(
            Store::init(&path, Some("laptop")),
            Err(StoreError::OtherBranch { current, .. }) if current == "studio"
        ));

        let other = directory.path().join("other");

        assert_eq!(branch(Store::init(&other, None).unwrap()), "main");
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
    fn legible_logs_gives_those_that_are_there_and_says_if_there_could_be_more() {
        let repo = Repo::new();

        repo.commit("alpha/log.jsonl", "{}\n");
        repo.git(&["checkout", "-q", "-b", "laptop"]);
        repo.commit("gamma/log.jsonl", "{}\n");
        repo.git(&["checkout", "-q", "main"]);

        let logs = || {
            let logs = open(&repo).legible_logs(&subjects(&["alpha", "beta"]));

            logs.unwrap()
                .by_subject()
                .map(|(subject, log)| (subject.as_str().to_owned(), log.whole().is_ok()))
                .collect::<Vec<_>>()
        };
        let named = |names: &[&str], is_whole: bool| -> Vec<(String, bool)> {
            names
                .iter()
                .map(|name| ((*name).to_owned(), is_whole))
                .collect()
        };

        assert_eq!(logs(), named(&["alpha", "beta", "gamma"], true));

        repo.lose("laptop");

        assert_eq!(logs(), named(&["alpha", "beta"], false));
    }

    /// The cursor and the text of each line that's read.
    fn stream(store: &Store, query: Query<'_>) -> Vec<(String, String)> {
        store
            .read(query)
            .unwrap()
            .into_iter()
            .map(|entry| {
                let text = String::from_utf8(entry.line.text).unwrap();

                (entry.cursor.to_string(), text)
            })
            .collect()
    }

    /// Those that were added after `since`.
    fn stream_after(store: &Store, since: &str) -> Vec<(String, String)> {
        stream(
            store,
            Query {
                since: Some(since),
                ..Query::default()
            },
        )
    }

    /// An entry of a stream.
    fn entry(commit: &str, text: &str) -> (String, String) {
        (commit.to_owned(), text.to_owned())
    }

    #[test]
    fn read_gives_each_line_with_its_commit() {
        let repo = Repo::new();

        assert_eq!(stream(&open(&repo), Query::default()), []);

        let first = repo.commit("beta/log.jsonl", "{\"b\":1}\n");
        let second = repo.commit("alpha/log.jsonl", "{\"a\":1}\n\n{\"a\":2}\n");
        repo.commit("alpha/notes.txt", "Not a log.\n");
        repo.commit("a b/log.jsonl", "No subject has this name.\n");
        repo.commit("alpha/deeper/log.jsonl", "{\"a\":\"deeper\"}\n");
        repo.commit("gamma/log.jsonl/part", "{\"c\":\"part\"}\n");

        testing::write(
            &repo.path().join("beta/log.jsonl"),
            "{\"b\":1}\n{\"b\":2}\n",
        );
        repo.git(&["add", "beta"]);

        let third = repo.commit("alpha/log.jsonl", "{\"a\":1}\n\n{\"a\":2}\n{\"a\":3}\n");
        let store = open(&repo);

        assert_eq!(
            stream(&store, Query::default()),
            [
                entry(&first, r#"{"b":1}"#),
                entry(&second, r#"{"a":1}"#),
                entry(&second, r#"{"a":2}"#),
                entry(&third, r#"{"a":3}"#),
                entry(&third, r#"{"b":2}"#),
            ]
        );

        let last = store.read(Query::default()).unwrap().remove(3);

        assert_eq!(
            last.line.place.to_string(),
            "line 4 of alpha/log.jsonl on main"
        );
    }

    #[test]
    fn read_goes_on_from_a_commit() {
        let repo = Repo::new();
        let unborn = open(&repo).read(Query {
            since: Some("HEAD"),
            ..Query::default()
        });

        assert!(matches!(unborn, Err(StoreError::NotACursor { .. })));

        let first = repo.commit("alpha/log.jsonl", "{\"a\":1}\n");
        let second = repo.commit("alpha/log.jsonl", "{\"a\":1}\n{\"a\":2}\n");
        let notes = repo.commit("notes.txt", "Not a log.\n");
        let store = open(&repo);
        let added = [entry(&second, r#"{"a":2}"#)];

        assert_eq!(stream_after(&store, &first), added);
        assert_eq!(stream_after(&store, &first[..12]), added);
        assert_eq!(stream_after(&store, &second), []);
        assert_eq!(stream_after(&store, &notes), []);

        let places: Vec<String> = store
            .read(Query {
                since: Some(&first),
                ..Query::default()
            })
            .unwrap()
            .iter()
            .map(|entry| entry.line.place.to_string())
            .collect();

        assert_eq!(places, ["line 2 of alpha/log.jsonl on main"]);

        repo.git(&["checkout", "-q", "-b", "laptop"]);
        let other = repo.commit("beta/log.jsonl", "{\"b\":1}\n");
        repo.git(&["checkout", "-q", "main"]);

        for since in [&other, "gone", "", "-n1", "--all", "HEAD:alpha/log.jsonl"] {
            let failed = store.read(Query {
                since: Some(since),
                ..Query::default()
            });

            assert!(
                matches!(failed, Err(StoreError::NotACursor { .. })),
                "{since:?}: {failed:?}"
            );
        }
    }

    #[test]
    fn read_reads_one_branch() {
        let repo = Repo::new();
        let first = repo.commit("alpha/log.jsonl", "{\"a\":1}\n");
        repo.git(&["checkout", "-q", "-b", "refs/heads/laptop"]);
        let second = repo.commit("alpha/log.jsonl", "{\"a\":1}\n{\"a\":2}\n");

        let of_main = [entry(&first, r#"{"a":1}"#)];
        let of_laptop = [entry(&first, r#"{"a":1}"#), entry(&second, r#"{"a":2}"#)];

        let named = |name| Query {
            branch: Some(name),
            ..Query::default()
        };

        assert_eq!(stream(&open(&repo), Query::default()), of_laptop);
        assert_eq!(stream(&open(&repo), named("refs/heads/laptop")), of_laptop);
        assert_eq!(stream(&open(&repo), named("main")), of_main);

        assert!(matches!(
            open(&repo).read(named("laptop")),
            Err(StoreError::NoBranch(name)) if name == "laptop"
        ));

        repo.git(&["checkout", "-q", "--detach"]);

        assert_eq!(stream(&open(&repo), named("main")), of_main);
        assert!(matches!(
            open(&repo).read(Query::default()),
            Err(StoreError::NoneCheckedOut)
        ));

        testing::write(&repo.path().join(".git/refs/heads/studio"), "?");

        assert_eq!(stream(&open(&repo), named("main")), of_main);
        assert!(matches!(
            open(&repo).read(named("studio")),
            Err(StoreError::BrokenBranch(_))
        ));
    }

    #[test]
    fn read_reads_only_the_subjects_asked_for() {
        let repo = Repo::new();

        // That another log is damaged doesn't matter then.
        for text in ["{\"b\":1}\n", "Rewritten.\n"] {
            repo.commit("beta/log.jsonl", text);
        }

        let alpha = repo.commit("alpha/log.jsonl", "{\"a\":1}\n");
        let gamma = repo.commit("gamma/log.jsonl", "{\"c\":1}\n");

        // A directory in a log's place isn't one.
        repo.commit("delta/log.jsonl/part", "{\"d\":1}\n");

        let store = open(&repo);

        for (names, expected) in [
            (
                &["alpha", "gamma", "delta"][..],
                &[entry(&alpha, r#"{"a":1}"#), entry(&gamma, r#"{"c":1}"#)][..],
            ),
            (&["gamma"], &[entry(&gamma, r#"{"c":1}"#)]),
            (&[], &[]),
        ] {
            let subjects = subjects(names);
            let query = Query {
                subjects: Some(&subjects),
                ..Query::default()
            };

            assert_eq!(stream(&store, query), expected, "{names:?}");
        }

        assert!(store.read(Query::default()).is_err());
    }

    #[test]
    fn latest_of_window_is_the_last_one_of_the_branch_thats_checked_out() {
        let repo = Repo::new();
        let line = |topic: &str, more: &str| {
            format!(
                concat!(
                    r#"{{"time":"2026-12-01T12:00:00Z","subject":"alpha","type":"summary""#,
                    r#","topic":"{}","title":"T","text":"T","audience":"team"{}}}"#
                ),
                topic, more
            ) + "\n"
        };
        let of_window = |topic| line(topic, r#","source":{"transcript":"t1","end":"m1"}"#);
        let latest = |subject: &str| {
            let latest = open(&repo).latest_of_window(&Subject::parse(subject).unwrap());

            latest.map(|record| record.map(|record| record.topic.to_string()))
        };

        assert_eq!(latest("alpha").unwrap(), None);

        // What came after it is no window's: one that a person added, and one that can't be read.
        let log = of_window("one")
            + &of_window("two")
            + &line("three", r#","source":{"transcript":"t1"}"#)
            + "{}\n";
        repo.commit("alpha/log.jsonl", &log);
        repo.git(&["checkout", "-q", "-b", "laptop"]);
        repo.commit("alpha/log.jsonl", &(log.clone() + &of_window("four")));
        repo.git(&["checkout", "-q", "main"]);

        assert_eq!(latest("alpha").unwrap().as_deref(), Some("two"));
        assert_eq!(latest("beta").unwrap(), None);

        // Nothing can be added to this one, so there's no use in going on.
        repo.commit("alpha/log.jsonl", log.trim_end());

        assert!(matches!(latest("alpha"), Err(StoreError::HalfALine(_))));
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
    fn all_logs_reads_them_again_once_a_branch_has_moved() {
        let repo = Repo::new();
        repo.commit("alpha/log.jsonl", "{\"a\":1}\n");

        let store = open(&repo);
        let count = |logs: &AllLogs| logs.iter().map(|log| log.whole().unwrap().len()).sum();
        let mut last = store.all_logs().unwrap();
        let mut counts: Vec<usize> = vec![count(&last)];

        let moves: [&dyn Fn(); 5] = [
            &|| {
                repo.commit("alpha/log.jsonl", "{\"a\":1}\n{\"a\":2}\n");
            },
            &|| {
                repo.commit("beta/log.jsonl", "{\"b\":1}\n");
            },
            &|| {
                repo.git(&["checkout", "-q", "-b", "laptop"]);
                repo.commit("beta/log.jsonl", "{\"b\":2}\n");
            },
            &|| {
                repo.git(&["checkout", "-q", "main"]);
                repo.git(&["branch", "-q", "-D", "laptop"]);
            },
            &|| {
                repo.git(&["branch", "-m", "main", "studio"]);
            },
        ];

        for act in moves {
            assert!(Arc::ptr_eq(&last, &store.all_logs().unwrap()));

            act();
            let logs = store.all_logs().unwrap();
            counts.push(count(&logs));

            assert!(!Arc::ptr_eq(&last, &logs));
            last = logs;
        }

        assert_eq!(counts, [1, 2, 3, 4, 3, 3]);
    }

    #[test]
    fn all_logs_reads_what_came_while_it_read() {
        let repo = Repo::new();
        repo.commit("alpha/log.jsonl", "{\"a\":1}\n");

        let store = open(&repo);
        let refs = store.git.refs(BRANCHES).unwrap();
        repo.commit("alpha/log.jsonl", "{\"a\":1}\n{\"a\":2}\n");
        store.read_all_logs(refs).unwrap();

        let logs = store.all_logs().unwrap();
        let counts: Vec<usize> = logs.iter().map(|log| log.whole().unwrap().len()).collect();

        assert_eq!(counts, [2]);
    }

    #[test]
    fn all_logs_keeps_none_while_something_cant_be_read() {
        let repo = Repo::new();
        repo.commit("alpha/log.jsonl", "{\"a\":1}\n");

        let store = open(&repo);
        let is_whole = || store.all_logs().unwrap().are_whole();
        repo.lose("main:alpha/log.jsonl");

        assert!(!is_whole());

        // Somebody mends it, and no branch moves for that.
        repo.git(&["hash-object", "-w", "alpha/log.jsonl"]);

        assert!(is_whole());

        testing::write(&repo.path().join(".git/refs/heads/laptop"), "?");

        assert!(matches!(store.all_logs(), Err(StoreError::BrokenBranch(_))));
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
            ["!git can't read alpha/log.jsonl on main"]
        );
    }
}
