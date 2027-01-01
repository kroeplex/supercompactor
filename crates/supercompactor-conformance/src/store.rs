//! A store under test, made by the command itself, and looked at with git, as another program
//! that shares it would.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;

use crate::harness::Harness;
use crate::process::Finished;
use crate::process::Running;
use crate::record;

/// A store in a harness's scratch directory.
pub struct Store<'a> {
    harness: &'a Harness,
    path: PathBuf,
}

impl<'a> Store<'a> {
    /// The store at `name`, not made yet.
    pub fn at(harness: &'a Harness, name: &str) -> Self {
        Self {
            harness,
            path: harness.path(name),
        }
    }

    /// A new store, writing `main`.
    pub fn new(harness: &'a Harness) -> Self {
        let store = Self::at(harness, "store");

        harness.succeed(&["init", store.name()]);

        store
    }

    /// A new store named for the branch it writes.
    pub fn on_branch(harness: &'a Harness, branch: &str) -> Self {
        let store = Self::at(harness, branch);

        harness.succeed(&["init", "--branch", branch, store.name()]);

        store
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Its path, as an argument.
    pub fn name(&self) -> &str {
        self.path.to_str().expect("a scratch path is UTF-8")
    }

    /// The arguments of `command` on this store, with `extra` ones.
    fn arguments<'b>(&'b self, command: &[&'b str], extra: &[&'b str]) -> Vec<&'b str> {
        [command, &["--store", self.name()], extra].concat()
    }

    /// Runs `command` on this store with `extra` arguments.
    pub fn run(&self, command: &[&str], extra: &[&str]) -> Finished {
        self.harness.run(&self.arguments(command, extra))
    }

    /// Runs `command` on this store with `extra` arguments, expecting it to succeed.
    #[track_caller]
    pub fn succeed(&self, command: &[&str], extra: &[&str]) -> Finished {
        self.harness.succeed(&self.arguments(command, extra))
    }

    /// Runs `append` with `input` as its stdin.
    pub fn append_input(&self, input: &str, extra: &[&str]) -> Finished {
        self.harness
            .run_with(&self.arguments(&["append"], extra), input)
    }

    /// Starts an append of `records`.
    pub fn start_append(&self, records: &[serde_json::Value]) -> Running {
        self.harness
            .start(&self.arguments(&["append"], &[]), record::lines(records))
    }

    /// Appends `records` as one batch, returning the cursor after it.
    #[track_caller]
    pub fn append(&self, records: &[serde_json::Value]) -> String {
        let finished = self.append_input(&record::lines(records), &[]);

        finished.assert_code(0);

        finished.text().trim_end().to_owned()
    }

    /// Each entry `read` prints, with `extra` arguments.
    #[track_caller]
    pub fn read(&self, extra: &[&str]) -> Vec<serde_json::Value> {
        self.succeed(&["read"], extra).json_lines()
    }

    /// The field `name` of each record `read` prints, with `extra` arguments.
    #[track_caller]
    pub fn read_field(&self, name: &str, extra: &[&str]) -> Vec<serde_json::Value> {
        self.read(extra)
            .iter()
            .map(|entry| entry["record"][name].clone())
            .collect()
    }

    /// Runs git in the store, returning how it ended.
    pub fn try_git(&self, arguments: &[&str]) -> Finished {
        let mut command = self.harness.command("git");
        command.arg("-C").arg(&self.path).args(arguments);

        Running::start(&mut command, b"").wait()
    }

    /// What git prints in the store, without its last newline.
    #[track_caller]
    pub fn git(&self, arguments: &[&str]) -> String {
        let finished = self.try_git(arguments);

        finished.assert_code(0);

        finished.text().trim_end_matches('\n').to_owned()
    }

    /// The path of `subject`'s log.
    pub fn log(&self, subject: &str) -> PathBuf {
        self.path.join(subject).join("log.jsonl")
    }

    /// Adds `text` to `subject`'s log without committing it, as a writer that crashes does.
    pub fn leave(&self, subject: &str, text: &str) {
        let log = self.log(subject);
        let directory = log.parent().expect("a log is in its subject's directory");

        std::fs::create_dir_all(directory).expect("creating a subject's directory");

        OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .and_then(|mut log| log.write_all(text.as_bytes()))
            .expect("writing what a crash leaves");
    }

    /// Replaces `subject`'s log with `contents`, and commits it, as a program other than
    /// supercompactor would.
    pub fn commit_log(&self, subject: &str, contents: &str) {
        let log = self.log(subject);
        let directory = log.parent().expect("a log is in its subject's directory");

        std::fs::create_dir_all(directory).expect("creating a subject's directory");
        std::fs::write(&log, contents).expect("writing a log");

        self.git(&["add", "--force", subject]);
        self.git(&["commit", "-q", "-m", "Write a log by hand"]);
    }

    /// Copies `other`'s `branch` into this store, as a program that shares stores between
    /// machines does.
    pub fn fetch(&self, other: &Self, branch: &str) {
        self.git(&[
            "fetch",
            "-q",
            other.name(),
            &format!("refs/heads/{branch}:refs/heads/{branch}"),
            &format!("refs/needs/{branch}*:refs/needs/{branch}*"),
        ]);
    }

    /// The asks on `branch`'s chain, the latest first: each commit's subject, and the commit
    /// on the branch it names.
    pub fn asks(&self, branch: &str) -> Vec<(String, String)> {
        let log = self.git(&[
            "log",
            "--format=%s%x09%b%x00",
            &format!("refs/needs/{branch}"),
        ]);

        log.split('\0')
            .filter_map(|entry| entry.trim().split_once('\t'))
            .map(|(subject, body)| {
                let commit = body
                    .lines()
                    .find_map(|line| line.strip_prefix("Commit: "))
                    .expect("an asks commit names its commit on the branch");

                (subject.to_owned(), commit.to_owned())
            })
            .collect()
    }
}
