//! Adds records to a store: a commit with a line for each on the branch that's checked out, and if
//! one of them is a new ask, a commit on the chain that whoever answers asks waits on.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs::File;
use std::io;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::git::Files;
use crate::git::GitError;
use crate::git::NewCommit;
use crate::log;
use crate::log::LogLine;
use crate::log::UnreadableLog;
use crate::name::Slug;
use crate::name::Subject;
use crate::record::Kind;
use crate::record::Record;
use crate::store;
use crate::store::ASKS;
use crate::store::BRANCHES;
use crate::store::Branch;
use crate::store::LOG;
use crate::store::OnBranch;
use crate::store::Store;
use crate::store::StoreError;

/// The file in git's directory that every program locks while it adds to a store.
const LOCK: &str = "supercompactor.lock";

/// How long after one of git's own locks was made its process has to be dead.
const DEAD_AFTER: Duration = Duration::from_secs(60);

/// What's between the records that a commit's message names.
const SEPARATOR: &str = "; ";

/// What a message has only if it names a new ask.
const NEW_ASK: &str = ": needs_";

/// What a line of a chain's message starts with, before the commit that has the asks. The second
/// is in chains from when a store had one branch.
const COMMIT_LINES: [&str; 2] = ["Commit: ", "Main: "];

/// What went wrong beside adding records, which are in the store all the same.
#[derive(Debug, thiserror::Error)]
pub enum Problem {
    #[error("{subject}: every ask counts as a new one: {error}")]
    Repeats {
        subject: Subject,
        error: Arc<UnreadableLog>,
    },

    #[error("the files in the store's directory don't have the new records yet: {0}")]
    Files(GitError),

    #[error("{name} has no commit for the new asks yet; the next append adds it: {error}")]
    Asks { name: String, error: GitError },

    #[error("tidying up in the store: {0}")]
    Tidying(GitError),
}

/// What became of records that were added to a store.
#[derive(Debug)]
pub struct Appended {
    /// The commit that has them, to read on from.
    pub cursor: String,

    pub problems: Vec<Problem>,
}

/// Whether a record asks for something now, and not as a part of catching up.
fn is_ask(record: &Record) -> bool {
    matches!(record.kind, Kind::NeedsUser(_) | Kind::NeedsOrchestrator(_)) && !record.backfill
}

/// The latest record on each of a subject's topics, as one view of its log has them.
#[derive(Debug, Default)]
struct Latest<'a>(BTreeMap<&'a Slug, &'a Record>);

impl<'a> Latest<'a> {
    fn of(lines: &'a [LogLine]) -> Self {
        let mut latest = Self::default();

        for record in lines.iter().filter_map(|line| line.record.as_ref().ok()) {
            latest.add(record);
        }

        latest
    }

    fn add(&mut self, record: &'a Record) {
        let is_latest = self
            .0
            .get(&record.topic)
            .is_none_or(|latest| record.happened() >= latest.happened());

        if is_latest {
            self.0.insert(&record.topic, record);
        }
    }

    /// Whether the topic of `record` already waits for what it asks for.
    fn has(&self, record: &Record) -> bool {
        self.0.get(&record.topic).is_some_and(|latest| {
            is_ask(latest) && latest.kind.record_type() == record.kind.record_type()
        })
    }
}

/// How a commit's message names a record. Only a new ask's name has [`NEW_ASK`] in it.
fn name(record: &Record, is_repeated: bool) -> String {
    let marker = if record.backfill {
        "backfill "
    } else if is_repeated {
        "still "
    } else {
        ""
    };

    format!(
        "{}: {marker}{} {}",
        record.subject,
        record.kind.record_type().name(),
        record.topic
    )
}

/// The commit for a chain that tells of the new asks in `commit`, whose message names them.
fn link(commit: &str, message: &str) -> NewCommit<'static> {
    let asks: Vec<&str> = message
        .split(SEPARATOR)
        .filter(|name| name.contains(NEW_ASK))
        .collect();

    let [commit_line, _] = COMMIT_LINES;

    NewCommit {
        message: format!("{}\n\n{commit_line}{commit}\n", asks.join(SEPARATOR)),
        files: Files::None,
    }
}

/// Removes the lock that git has at `path` if its process is dead. Tells whether one that may not
/// be is still there.
fn is_locked(path: &Path) -> io::Result<bool> {
    let made = match path.metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        metadata => Some(metadata?.modified()?),
    };

    // One from the future may be a second old, by a clock that was just set back.
    let is_dead = made.is_some_and(|made| made.elapsed().is_ok_and(|age| age > DEAD_AFTER));

    if is_dead {
        std::fs::remove_file(path)?;
    }

    Ok(made.is_some() && !is_dead)
}

impl Store {
    /// Takes the lock that keeps every other program from adding to the store, once it's free, for
    /// as long as the file is open.
    fn lock(&self) -> Result<File, StoreError> {
        let path = self.git.directory().join(LOCK);

        let lock = || {
            let file = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&path)?;
            file.lock()?;

            Ok(file)
        };

        lock().map_err(|error| StoreError::Lock { path, error })
    }

    /// Clears what a git process that died has locked, and makes sure that no other one is at work
    /// on what adding to `branch` changes.
    fn clear_locks(&self, branch: &str) -> Result<(), StoreError> {
        let is_locked = |name: &str| {
            let path = self.git.directory().join(format!("{name}.lock"));

            match is_locked(&path) {
                Ok(true) => Err(StoreError::Busy(path)),
                Ok(false) => Ok(()),
                Err(error) => Err(StoreError::Lock { path, error }),
            }
        };

        is_locked("HEAD")?;
        is_locked("index")?;
        is_locked(&format!("{BRANCHES}/{branch}"))?;

        // The records don't need the chain, which can catch up later.
        match is_locked(&format!("{ASKS}/{branch}")) {
            Err(StoreError::Busy(_)) => Ok(()),
            cleared => cleared,
        }
    }

    /// What the branch `name` has, which is at `tip`, if it's there yet. None of it may be in the
    /// way of a log of `subjects`.
    fn own_branch(
        &self,
        name: &str,
        tip: Option<&str>,
        subjects: &BTreeSet<&Subject>,
    ) -> Result<Branch, StoreError> {
        let files = tip
            .map(|tip| self.git.files(tip))
            .transpose()?
            .unwrap_or_default();

        let is_in_the_way =
            |subject: &&&Subject| files.iter().any(|path| path == subject.as_str().as_bytes());

        if let Some(&subject) = subjects.iter().find(is_in_the_way) {
            Err(StoreError::InTheWay(subject.clone()))?;
        }

        Ok(Branch {
            name: name.to_owned(),
            commit: tip.unwrap_or_default().to_owned(),
            subjects: store::subjects(&files),
        })
    }

    /// What `branch` has of the log of each of `subjects`. One without a log has an empty one.
    fn own_logs<'a>(
        &self,
        branch: &Branch,
        subjects: BTreeSet<&'a Subject>,
    ) -> Result<BTreeMap<&'a Subject, Vec<u8>>, StoreError> {
        let on_branch: Vec<OnBranch<'_, '_>> = subjects
            .iter()
            .filter(|subject| branch.subjects.contains(**subject))
            .map(|subject| OnBranch { subject, branch })
            .collect();

        let contents = self.contents(&on_branch);

        let mut logs: BTreeMap<&Subject, Vec<u8>> = subjects
            .iter()
            .map(|subject| (*subject, Vec::new()))
            .collect();

        for (log, contents) in on_branch.iter().zip(contents) {
            let contents = contents?;

            if contents.last().is_some_and(|&byte| byte != b'\n') {
                Err(StoreError::HalfALine(log.name()))?;
            }

            logs.insert(log.subject, contents);
        }

        Ok(logs)
    }

    /// Which of `records` ask again for what their topic already waits for, both by this branch's
    /// logs, which are `own`, and by what all branches have together. Either may not have an answer
    /// yet that the other one has.
    fn find_repeated(
        &self,
        records: &[Record],
        own: &BTreeMap<&Subject, Vec<u8>>,
    ) -> Result<(Vec<bool>, Vec<Problem>), StoreError> {
        let asking: BTreeSet<Subject> = records
            .iter()
            .filter(|record| is_ask(record))
            .map(|record| record.subject.clone())
            .collect();

        let logs = self.logs(&asking)?;

        let mut problems = Vec::new();
        let mut lines: BTreeMap<&Subject, (Vec<LogLine>, &[LogLine])> = BTreeMap::new();

        for (&subject, log) in &logs {
            match log.whole() {
                Ok(merged) => {
                    let own = own.get(subject).map(Vec::as_slice).unwrap_or_default();
                    let own = log::lines(&"".into(), 1, own)
                        .filter_map(Result::ok)
                        .collect();

                    lines.insert(subject, (own, merged));
                }

                // Nothing counts as repeated then.
                Err(error) => problems.push(Problem::Repeats {
                    subject: subject.clone(),
                    error,
                }),
            }
        }

        let mut views: BTreeMap<&Subject, [Latest<'_>; 2]> = lines
            .iter()
            .map(|(subject, (own, merged))| (*subject, [Latest::of(own), Latest::of(merged)]))
            .collect();

        let mut are_repeated = Vec::new();

        for record in records {
            let views = views.get_mut(&record.subject);

            are_repeated.push(
                views
                    .as_ref()
                    .is_some_and(|views| views.iter().all(|view| view.has(record))),
            );

            for view in views.into_iter().flatten() {
                view.add(record);
            }
        }

        Ok((are_repeated, problems))
    }

    /// The commit whose asks the chain that's at `tip` has last.
    fn recorded(&self, tip: &str) -> Result<String, GitError> {
        let message = self.git.message(tip)?;

        let commit = message.lines().rev().find_map(|line| {
            COMMIT_LINES
                .iter()
                .find_map(|start| line.strip_prefix(start))
        });

        // In the oldest form, a chain is at that commit itself.
        Ok(commit.unwrap_or(tip).trim().to_owned())
    }

    /// Adds a commit to the chain `name` for each on the branch, which is at `tip`, that has a new
    /// ask and isn't on it yet. If there's no telling which those are, only the latest is added, so
    /// that nobody has to answer old asks again.
    fn add_asks(&self, name: &str, tip: &str) -> Result<(), GitError> {
        let chain = self.git.refs(ASKS)?.tips.remove(name);

        let recorded = chain
            .as_deref()
            .map(|chain| self.recorded(chain))
            .transpose()?;

        let recorded = match recorded {
            Some(commit) if self.commits(Some(&commit), Some(tip))?.is_some() => Some(commit),
            _ => None,
        };

        let links: Vec<NewCommit<'_>> = self
            .git
            .find(recorded.as_deref(), tip, NEW_ASK)?
            .iter()
            .map(|(commit, message)| link(commit, message))
            .collect();

        if !links.is_empty() {
            self.git.add(name, chain.as_deref(), &links)?;
        }

        Ok(())
    }

    /// Adds `records` to their subjects' logs, in their order and in one commit. It's made from what
    /// the branch has, and not from the files in the store's directory, which a program that died
    /// may have left half written.
    pub fn append(&self, records: &[Record]) -> Result<Appended, StoreError> {
        if records.is_empty() {
            Err(StoreError::NoRecords)?;
        }

        let lock = self.lock()?;
        let (branch, tip) = self.find_branch(None)?;
        self.clear_locks(&branch)?;

        let subjects = records.iter().map(|record| &record.subject).collect();
        let own = self.own_branch(&branch, tip.as_deref(), &subjects)?;
        let mut logs = self.own_logs(&own, subjects)?;
        let (are_repeated, mut problems) = self.find_repeated(records, &logs)?;

        let names: Vec<String> = records
            .iter()
            .zip(are_repeated)
            .map(|(record, is_repeated)| name(record, is_repeated))
            .collect();

        for record in records {
            let log = logs.entry(&record.subject).or_default();
            log.extend(record.to_json().as_str().bytes());
            log.push(b'\n');
        }

        let (paths, contents): (Vec<String>, Vec<Vec<u8>>) = logs
            .into_iter()
            .map(|(subject, log)| (format!("{subject}/{LOG}"), log))
            .unzip();

        let commit = NewCommit {
            message: names.join(SEPARATOR) + "\n",
            files: Files::With(paths.iter().map(String::as_str).zip(contents).collect()),
        };

        let name = format!("{BRANCHES}/{branch}");
        let cursor = self.git.add(&name, tip.as_deref(), &[commit])?;

        // From here on, the records are in the store, and the rest can wait for the next time.
        let checked_out = self.git.check_out(&cursor, &paths);
        problems.extend(checked_out.err().map(Problem::Files));

        let name = format!("{ASKS}/{branch}");
        let added = self.add_asks(&name, &cursor);
        problems.extend(added.err().map(|error| Problem::Asks { name, error }));

        drop(lock);

        problems.extend(self.git.tidy().err().map(Problem::Tidying));

        Ok(Appended { cursor, problems })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::SystemTime;

    use crate::testing;
    use crate::testing::Locked;
    use crate::testing::Repo;
    use crate::time::Moment;

    /// An empty store, where git knows who commits.
    fn repo() -> Repo {
        let repo = Repo::new();
        repo.git(&["config", "user.name", "Ada"]);
        repo.git(&["config", "user.email", "ada@example.com"]);

        repo
    }

    /// A record's JSON, of a minute after noon, with more fields if there are any.
    fn json(minute: u32, subject: &str, kind: &str, topic: &str, more: &str) -> String {
        format!(
            r#"{{"time":"2026-12-01T12:{minute:02}:00Z","subject":"{subject}","type":"{kind}","topic":"{topic}","title":"Notes","text":"Took notes.","audience":"team"{more}}}"#
        )
    }

    fn record(json: &str) -> Record {
        Record::read_new(json, None, Moment::now()).unwrap()
    }

    /// Adds records, each given by its JSON.
    fn append(repo: &Repo, records: &[String]) -> Result<Appended, StoreError> {
        let records: Vec<Record> = records.iter().map(|json| record(json)).collect();

        Store::open(repo.path()).unwrap().append(&records)
    }

    /// Adds records to a store where nothing goes wrong, and gives the cursor.
    fn add(repo: &Repo, records: &[String]) -> String {
        let Appended { cursor, problems } = append(repo, records).unwrap();

        assert!(problems.is_empty(), "{problems:?}");

        cursor
    }

    /// What each commit on a ref says, the latest first.
    fn messages(repo: &Repo, name: &str) -> Vec<String> {
        repo.git(&["log", "--format=%B%x00", name])
            .split('\0')
            .map(|message| message.trim().to_owned())
            .filter(|message| !message.is_empty())
            .collect()
    }

    #[test]
    fn append_adds_a_line_for_each_record_in_one_commit() {
        let repo = repo();
        let first = json(0, "alpha", "summary", "notes", "");

        let more = [
            json(1, "beta", "decision", "parser", ""),
            json(2, "alpha", "summary", "notes", r#","backfill":true"#),
        ];

        add(&repo, std::slice::from_ref(&first));
        repo.commit("alpha/notes.txt", "Mine");
        let cursor = add(&repo, &more);

        assert_eq!(repo.git(&["rev-parse", "main"]), cursor);
        assert_eq!(
            messages(&repo, "main"),
            [
                "beta: decision parser; alpha: backfill summary notes",
                "A commit",
                "alpha: summary notes"
            ]
        );
        assert_eq!(
            repo.git(&["show", "main:alpha/log.jsonl"]),
            [&first, &more[1]]
                .map(|json| record(json).to_json().to_string())
                .join("\n")
        );
        assert_eq!(repo.git(&["show", "main:alpha/notes.txt"]), "Mine");
        assert_eq!(repo.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn append_writes_a_log_as_it_is_in_the_commit() {
        let repo = repo();
        let attributes = repo.path().join(".git/attributes");
        testing::write(&attributes, "*.jsonl filter=upper");

        for (name, value) in [
            ("core.autocrlf", "true"),
            ("core.attributesFile", attributes.to_str().unwrap()),
            ("filter.upper.smudge", "tr a-z A-Z"),
        ] {
            repo.git(&["config", name, value]);
        }

        let first = json(0, "alpha", "summary", "notes", "");
        add(&repo, std::slice::from_ref(&first));

        assert_eq!(
            std::fs::read_to_string(repo.path().join("alpha/log.jsonl")).unwrap(),
            format!("{}\n", record(&first).to_json())
        );
    }

    /// Neither what a program that died left behind nor a filter of the user's gets in.
    #[test]
    fn append_takes_nothing_from_the_stores_directory() {
        let repo = repo();
        let first = json(0, "alpha", "summary", "notes", "");
        let next = json(1, "alpha", "summary", "notes", "");
        add(&repo, std::slice::from_ref(&first));

        testing::write(
            &repo.path().join(".git/info/attributes"),
            "*.jsonl filter=upper",
        );
        repo.git(&["config", "filter.upper.clean", "tr a-z A-Z"]);
        testing::write(&repo.path().join("alpha/log.jsonl"), "{\"half");
        testing::write(&repo.path().join("beta/log.jsonl"), "{}\n");
        repo.git(&["add", "-f", "beta"]);

        append(&repo, std::slice::from_ref(&next)).unwrap();

        assert_eq!(
            repo.git(&["show", "main:alpha/log.jsonl"]),
            [first, next]
                .map(|json| record(&json).to_json().to_string())
                .join("\n")
        );
        assert_eq!(
            repo.git(&["ls-tree", "-r", "--name-only", "main"]),
            "alpha/log.jsonl"
        );
    }

    #[cfg(unix)]
    #[test]
    fn append_runs_no_hook() {
        let repo = repo();
        let record = || [json(0, "alpha", "needs_user", "notes", "")];

        for hook in [
            "reference-transaction",
            "post-checkout",
            "post-index-change",
        ] {
            let path = repo.path().join(".git/hooks").join(hook);
            testing::write(
                &path,
                "#!/bin/sh\ntouch \"$(git rev-parse --git-dir)/ran\"\nexit 1\n",
            );
            testing::set_mode(&path, 0o755);
        }

        add(&repo, &record());

        assert!(!repo.path().join(".git/ran").exists());
    }

    #[test]
    fn append_refuses_what_it_cant_add_to() {
        let refusal = |repo: &Repo, records: &[String]| {
            let before = repo.git(&["for-each-ref"]);
            let refusal = append(repo, records).unwrap_err().to_string();

            assert_eq!(repo.git(&["for-each-ref"]), before);

            refusal
        };

        let records = [
            json(0, "beta", "summary", "notes", ""),
            json(0, "alpha", "summary", "notes", ""),
        ];

        let repo = repo();

        assert_eq!(refusal(&repo, &[]), "there are no records to add");

        repo.commit("alpha/log.jsonl", "{}");

        assert_eq!(
            refusal(&repo, &records),
            "alpha/log.jsonl on main doesn't end in a newline, so it can't be added to"
        );

        // Nor is a log replaced that can't be read.
        repo.commit("alpha/log.jsonl", "{}\n");
        repo.lose("main:alpha/log.jsonl");

        assert_eq!(
            refusal(&repo, &records),
            "git can't read alpha/log.jsonl on main"
        );

        repo.git(&["rm", "-q", "--cached", "alpha/log.jsonl"]);
        std::fs::remove_dir_all(repo.path().join("alpha")).unwrap();
        repo.commit("alpha", "Mine");

        assert_eq!(
            refusal(&repo, &records),
            "the store has a file where the directory of alpha's log has to be"
        );

        repo.git(&["checkout", "-q", "--detach"]);

        assert!(matches!(
            append(&repo, &records).unwrap_err(),
            StoreError::NoneCheckedOut
        ));
    }

    /// Another git process may be at work, unless its lock is older than one could take.
    #[test]
    fn append_clears_only_a_dead_processs_locks() {
        let record = || [json(0, "alpha", "summary", "notes", "")];

        for name in ["HEAD", "index", "refs/heads/main"] {
            let repo = repo();
            let lock = repo.path().join(format!(".git/{name}.lock"));
            let file = File::create(&lock).unwrap();
            let error = append(&repo, &record()).unwrap_err();

            assert!(
                matches!(&error, StoreError::Busy(path) if path.ends_with(format!("{name}.lock"))),
                "{error}"
            );

            file.set_modified(SystemTime::now() - Duration::from_secs(61))
                .unwrap();
            add(&repo, &record());

            assert!(!lock.exists());
        }
    }

    /// Once the records are in the store, nothing that goes wrong after it makes it fail.
    #[cfg(unix)]
    #[test]
    fn append_only_tells_of_a_problem_once_the_records_are_in() {
        let repo = repo();
        let asks = |minute| {
            [json(
                minute,
                "alpha",
                "needs_user",
                &format!("t{minute}"),
                "",
            )]
        };

        let directory = repo.path().join("alpha");
        std::fs::create_dir(&directory).unwrap();

        if let Some(locked) = Locked::new(&directory) {
            let unwritten = append(&repo, &asks(0)).unwrap();

            assert!(matches!(unwritten.problems[..], [Problem::Files(_)]));

            drop(locked);
        } else {
            add(&repo, &asks(0));
        }

        let lock = repo.path().join(".git/refs/needs/main.lock");
        testing::write(&lock, "");
        let stuck = append(&repo, &asks(1)).unwrap();

        assert!(matches!(
            &stuck.problems[..],
            [Problem::Asks { name, .. }] if name == "refs/needs/main"
        ));
        assert_eq!(stuck.cursor, repo.git(&["rev-parse", "main"]));
        assert_eq!(messages(&repo, "refs/needs/main").len(), 1);

        std::fs::remove_file(lock).unwrap();
        add(&repo, &asks(2));

        assert_eq!(messages(&repo, "refs/needs/main").len(), 3);
    }

    /// The chain has an empty commit for each commit with a new ask, which names it and its asks.
    #[test]
    fn append_adds_to_the_chain_for_each_new_ask() {
        let repo = repo();
        let ask = |minute, topic| json(minute, "alpha", "needs_user", topic, "");

        let first = add(
            &repo,
            &[
                ask(0, "deploy"),
                json(0, "alpha", "summary", "notes", ""),
                json(0, "beta", "needs_orchestrator", "merge", ""),
            ],
        );

        // It goes on waiting for the same.
        add(&repo, &[ask(1, "deploy")]);
        let changed = json(2, "alpha", "needs_orchestrator", "deploy", "");
        let second = add(&repo, &[changed, ask(3, "deploy"), ask(4, "deploy")]);
        add(
            &repo,
            &[ask(5, "late").replace('}', r#","backfill":true}"#)],
        );

        assert_eq!(
            messages(&repo, "refs/needs/main"),
            [
                format!(
                    "alpha: needs_orchestrator deploy; alpha: needs_user deploy\n\nCommit: {second}"
                ),
                format!(
                    "alpha: needs_user deploy; beta: needs_orchestrator merge\n\nCommit: {first}"
                ),
            ]
        );
        assert_eq!(repo.git(&["ls-tree", "-r", "refs/needs/main"]), "");
        assert_eq!(
            messages(&repo, "main")[..3],
            [
                "alpha: backfill needs_user late",
                "alpha: needs_orchestrator deploy; alpha: needs_user deploy; \
                 alpha: still needs_user deploy",
                "alpha: still needs_user deploy",
            ]
        );
    }

    /// An answer on another branch makes the next ask a new one, and so does what's only there.
    #[test]
    fn append_knows_a_repeated_ask_only_if_every_view_has_it() {
        let repo = repo();
        let ask = |minute| json(minute, "alpha", "needs_user", "deploy", "");

        repo.git(&["checkout", "-q", "--orphan", "studio"]);
        add(&repo, &[ask(0)]);
        repo.git(&["checkout", "-q", "--orphan", "main"]);
        repo.git(&["rm", "-rq", "--cached", "."]);
        add(&repo, &[ask(1)]);
        add(&repo, &[ask(2)]);

        repo.git(&["checkout", "-qf", "studio"]);
        add(&repo, &[json(3, "alpha", "decision", "deploy", "")]);
        repo.git(&["checkout", "-qf", "main"]);
        add(&repo, &[ask(4)]);

        assert_eq!(
            messages(&repo, "main"),
            [
                "alpha: needs_user deploy",
                "alpha: still needs_user deploy",
                "alpha: needs_user deploy",
            ]
        );
    }

    #[test]
    fn append_takes_an_ask_for_new_if_it_cant_tell() {
        let repo = repo();
        let ask = json(0, "alpha", "needs_user", "deploy", "");
        add(&repo, std::slice::from_ref(&ask));
        repo.git(&["checkout", "-q", "-b", "studio"]);
        repo.commit("alpha/log.jsonl", "{\n");
        repo.git(&["checkout", "-q", "main"]);

        let problems = append(&repo, std::slice::from_ref(&ask)).unwrap().problems;

        assert!(matches!(
            &problems[..],
            [Problem::Repeats { subject, .. }] if subject.as_str() == "alpha"
        ));
        assert_eq!(messages(&repo, "refs/needs/main").len(), 2);
    }

    /// With nothing to tell which asks are on the chain yet, old ones aren't told of again.
    #[test]
    fn append_starts_a_chain_at_the_latest_ask() {
        let asks = |minute| {
            [json(
                minute,
                "alpha",
                "needs_user",
                &format!("t{minute}"),
                "",
            )]
        };
        let elsewhere = "Asks\n\nCommit: 0123456789012345678901234567890123456789";

        for chain in [None, Some(elsewhere)] {
            let repo = repo();
            add(&repo, &asks(0));
            add(&repo, &asks(1));
            repo.git(&["update-ref", "-d", "refs/needs/main"]);

            if let Some(message) = chain {
                let tree = repo.git(&["hash-object", "-t", "tree", "-w", "/dev/null"]);
                let commit = repo.git(&["commit-tree", &tree, "-m", message]);
                repo.git(&["update-ref", "refs/needs/main", &commit]);
            }

            add(&repo, &[json(2, "alpha", "summary", "notes", "")]);

            assert!(messages(&repo, "refs/needs/main")[0].starts_with("alpha: needs_user t1\n"));
            assert_eq!(
                messages(&repo, "refs/needs/main").len(),
                1 + usize::from(chain.is_some())
            );
        }
    }
}
