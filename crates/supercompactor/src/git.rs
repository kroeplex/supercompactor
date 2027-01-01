//! Runs the `git` command on one repo, whatever repo the environment points it at.

mod write;

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Output;
use std::process::Stdio;
use std::sync::Arc;

use sha1::Digest;
use sha1::Sha1;
use sha2::Sha256;

use crate::files::Place;
use crate::files::Unreadable;
use crate::process;

pub use write::Files;
pub use write::NewCommit;

/// The variables that would point git at another repo or index, change which files a path stands
/// for, or have git refuse to move a branch.
pub(crate) const IGNORED_VARIABLES: [&str; 13] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIR",
    "GIT_GLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
    "GIT_INDEX_FILE",
    "GIT_LITERAL_PATHSPECS",
    "GIT_NAMESPACE",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_OBJECT_DIRECTORY",
    "GIT_QUARANTINE_PATH",
    "GIT_REFERENCE_BACKEND",
    "GIT_WORK_TREE",
];

/// Settings that take the place of the user's and the repo's. None of them may run a hook, whether
/// it's in a directory or in git's config, as nobody is there to answer one, and a file is written
/// just as a commit has it. The events are those that the commands here have. What a branch moves to
/// is on the disk before it does, as a crash of the computer could leave it without that. And a
/// commit always has the same files, since nothing takes their place.
const SETTINGS: [&str; 10] = [
    "core.hooksPath=/dev/null",
    "hook.post-checkout.enabled=false",
    "hook.post-index-change.enabled=false",
    "hook.pre-auto-gc.enabled=false",
    "hook.reference-transaction.enabled=false",
    "core.autocrlf=false",
    "core.attributesFile=/dev/null",
    "core.fsmonitor=false",
    "core.fsync=loose-object,reference",
    "core.useReplaceRefs=false",
];

/// Git's file for the refs that have no file of their own.
const PACKED: &str = "packed-refs";

/// What git prints an ID as if there's no file.
const NO_FILE: char = '0';

/// A git command that didn't work.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("running git: {0}")]
    Unstarted(io::Error),

    /// It failed, for this reason.
    #[error("git failed: {0}")]
    Failed(String),

    #[error("git can't read the commit {0}")]
    LostCommit(String),
}

/// The names of the refs that have a file of their own in the directory `place`, which is
/// called `name` in git.
fn with_file(place: &Place, name: &str) -> Result<Vec<String>, Unreadable> {
    let mut names = Vec::new();

    for entry in place.inside()? {
        let file = entry.name().to_string_lossy();
        let name = format!("{name}/{file}");

        if file.starts_with('.') || file.ends_with(".lock") {
            // Git passes over these.
        } else if entry.path().is_dir() {
            names.extend(with_file(&entry, &name)?);
        } else {
            names.push(name);
        }
    }

    Ok(names)
}

/// The names of the refs in a `packed-refs` with these contents, and what of it can't be read.
fn packed(contents: &str) -> (Vec<String>, Vec<String>) {
    let mut names = Vec::new();
    let mut broken = Vec::new();

    if !contents.starts_with('#') {
        broken.push(format!("{PACKED}: its start is missing"));
    }

    for (i, line) in contents.lines().enumerate() {
        // The others are the start, and what a tag leads to.
        if !line.starts_with(['#', '^']) {
            match line.split_once(' ') {
                Some((_, name)) if name.starts_with("refs/") => names.push(name.to_owned()),
                _ => broken.push(format!("{PACKED}: line {} isn't a ref", i + 1)),
            }
        }
    }

    (names, broken)
}

/// The refs in one of git's directories.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Refs {
    /// Each ref's whole name, and the commit that it's at, sorted by name.
    pub tips: BTreeMap<String, String>,

    /// What git can't read, and so leaves out: a ref, or a directory with any number of them.
    pub broken: Vec<String>,
}

/// What a commit did to a file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Change {
    pub commit: Arc<str>,
    pub path: String,

    /// The ID of what the file held before, and after, or `None` if it wasn't there.
    pub before: Option<String>,
    pub after: Option<String>,
}

/// The commits that `printed`, from `git diff-tree --stdin --always -z`, tells of, and what they
/// changed. There's nothing if it was cut short.
fn split_changes(printed: &str) -> Option<(Vec<Arc<str>>, Vec<Change>)> {
    let id = |id: &str| (!id.trim_start_matches(NO_FILE).is_empty()).then(|| id.to_owned());
    let mut parts = printed.split_terminator('\0');
    let mut commits: Vec<Arc<str>> = Vec::new();
    let mut changes = Vec::new();

    while let Some(part) = parts.next() {
        match part.strip_prefix(':') {
            // Such as `100644 100644 BEFORE AFTER M`, and then the path.
            Some(change) => {
                let mut ids = change.split(' ').skip(2);

                changes.push(Change {
                    commit: Arc::clone(commits.last()?),
                    before: id(ids.next()?),
                    after: id(ids.next()?),
                    path: parts.next()?.to_owned(),
                });
            }

            None => commits.push(part.into()),
        }
    }

    Some((commits, changes))
}

/// Why a git command failed.
fn why(output: &Output) -> GitError {
    let error = String::from_utf8_lossy(&output.stderr);

    GitError::Failed(match error.trim() {
        "" => output.status.to_string(),
        error => error.to_owned(),
    })
}

/// What a git command that was to work printed.
fn printed(output: Output) -> Result<Vec<u8>, GitError> {
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(why(&output))
    }
}

/// What a git command that was asked something printed, or `None` if it said no.
fn answer(output: &Output) -> Result<Option<String>, GitError> {
    match output.status.code() {
        Some(0) => {
            let printed = String::from_utf8_lossy(&output.stdout);

            Ok(Some(printed.trim_end().to_owned()))
        }
        Some(1) => Ok(None),
        _ => Err(why(output)),
    }
}

/// Whether `contents` is what git has the ID `id` for.
pub fn is_file(id: &str, contents: &[u8]) -> bool {
    /// The ID by one kind of hash.
    fn with<D: Digest>(contents: &[u8]) -> String {
        D::new()
            .chain_update(format!("blob {}\0", contents.len()))
            .chain_update(contents)
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    // A repo has one of these kinds, which the ID's length tells.
    if id.len() == 64 {
        with::<Sha256>(contents) == id
    } else {
        with::<Sha1>(contents) == id
    }
}

/// The file that `printed`, from `git cat-file --batch`, starts with, and what comes after it. In
/// place of a file that isn't there, or that isn't what its ID says, there's `None`. There's
/// nothing at all if it was cut short.
fn split_file(printed: &[u8]) -> Option<(Option<Vec<u8>>, &[u8])> {
    let end = printed.iter().position(|&byte| byte == b'\n')?;
    let (header, rest) = (&printed[..end], &printed[end + 1..]);

    if header.ends_with(b" missing") {
        Some((None, rest))
    } else {
        // Such as `ID blob 12`.
        let header = str::from_utf8(header).ok()?;
        let size: usize = header.rsplit(' ').next()?.parse().ok()?;
        let contents = rest.get(..size)?;

        // Git doesn't check this.
        let is_whole = is_file(header.split(' ').next()?, contents);

        Some((is_whole.then(|| contents.to_vec()), rest.get(size + 1..)?))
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

    /// A command that runs git on this repo and no other, such as one that it's inside of, or that
    /// a setting of the environment leads to.
    fn command(&self) -> Command {
        let option = |name: &str, path: &Path| {
            let mut option = OsString::from(name);
            option.push(path);

            option
        };

        let mut command = Command::new("git");
        command
            .env("LC_ALL", "C")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .arg("-C")
            .arg(&self.repo);

        for setting in SETTINGS {
            command.args(["-c", setting]);
        }

        // That's only a cache of the commits, and git doesn't notice if it's damaged.
        command.args(["-c", "core.commitGraph=false"]);

        for variable in IGNORED_VARIABLES {
            command.env_remove(variable);
        }

        command
            .arg(option("--git-dir=", &self.directory()))
            .arg(option("--work-tree=", &self.repo));

        command
    }

    /// What becomes of `command` with this `stdin`.
    fn output(command: &mut Command, stdin: &[u8]) -> Result<Output, GitError> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = process::start(command).map_err(GitError::Unstarted)?;

        let pipe = child.stdin.take();

        // Written beside the read, as git prints before it has read everything.
        std::thread::scope(|scope| {
            scope.spawn(move || {
                // It fails if git stops reading, and then git says why.
                pipe.map(|mut pipe| pipe.write_all(stdin))
            });

            child.wait_with_output()
        })
        .map_err(GitError::Unstarted)
    }

    /// What `command` prints for this `stdin`.
    fn finish(command: &mut Command, stdin: &[u8]) -> Result<Vec<u8>, GitError> {
        printed(Self::output(command, stdin)?)
    }

    /// What git prints for these arguments and `stdin`.
    fn run(&self, arguments: &[&str], stdin: &[u8]) -> Result<Vec<u8>, GitError> {
        Self::finish(self.command().args(arguments), stdin)
    }

    /// What git prints for these arguments when it's told each of `names`, on a line of its own.
    /// Without any, it isn't run.
    fn run_on(&self, arguments: &[&str], names: &[impl AsRef<str>]) -> Result<Vec<u8>, GitError> {
        if names.is_empty() {
            Ok(Vec::new())
        } else {
            let lines = names.iter().flat_map(|name| [name.as_ref(), "\n"]);

            self.run(arguments, lines.collect::<String>().as_bytes())
        }
    }

    /// Runs git with these arguments, and with `lock` open. What that locks stays locked for as long
    /// as git runs, even if this process dies first.
    fn run_locked(&self, arguments: &[&str], lock: &File) -> Result<(), GitError> {
        let run = || {
            let mut command = self.command();

            // A lock is the open file's, and not the process's.
            command
                .args(arguments)
                .stdin(lock.try_clone()?)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            process::start(&mut command)?.wait_with_output()
        };

        printed(run().map_err(GitError::Unstarted)?)?;

        Ok(())
    }

    /// Whether the setting `name`, which is `default` if nobody set it, is on.
    pub fn is_set(&self, name: &str, default: bool) -> Result<bool, GitError> {
        let default = format!("--default={default}");
        let printed = self.run(&["config", "--type=bool", &default, "--get", name], b"")?;

        Ok(printed.trim_ascii() == b"true")
    }

    /// What git prints for these arguments, or `None` if it says no.
    fn ask(&self, arguments: &[&str]) -> Result<Option<String>, GitError> {
        answer(&Self::output(self.command().args(arguments), b"")?)
    }

    /// The names of the refs in `directory` that git's own files have, and what of those files
    /// can't be read.
    fn named(&self, directory: &str) -> Result<(BTreeSet<String>, Vec<String>), Unreadable> {
        let in_git = Place::new(&self.directory());
        let with_file = with_file(&in_git.join(directory), directory)?;

        let (packed, broken) = in_git
            .join(PACKED)
            .read()?
            .map_or_else(Default::default, |contents| {
                packed(&String::from_utf8_lossy(&contents))
            });

        let prefix = format!("{directory}/");
        let packed = packed.into_iter().filter(|name| name.starts_with(&prefix));

        Ok((with_file.into_iter().chain(packed).collect(), broken))
    }

    /// The refs in `directory`, such as `refs/heads`.
    pub fn refs(&self, directory: &str) -> Result<Refs, GitError> {
        // Before git is asked, as a ref that's made in between would seem to be one that it
        // can't read.
        let named = self.named(directory);

        let format = "--format=%(objectname) %(refname)";
        let printed = self.run(&["for-each-ref", format, directory], b"")?;

        let tips: BTreeMap<String, String> = String::from_utf8_lossy(&printed)
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(commit, name)| (name.to_owned(), commit.to_owned()))
            .collect();

        let broken = match named {
            Ok((names, broken)) => names
                .into_iter()
                .filter(|name| !tips.contains_key(name))
                .chain(broken)
                .collect(),

            Err(unreadable) => vec![unreadable.to_string()],
        };

        Ok(Refs { tips, broken })
    }

    /// The whole name of the branch that's checked out, such as `refs/heads/main`, even if it has
    /// no commit yet.
    pub fn checked_out(&self) -> Result<Option<String>, GitError> {
        self.ask(&["symbolic-ref", "-q", "HEAD"])
    }

    /// The commit that `revision` names.
    pub fn commit(&self, revision: &str) -> Result<Option<String>, GitError> {
        let commit = format!("{revision}^{{commit}}");

        self.ask(&["rev-parse", "-q", "--verify", "--end-of-options", &commit])
    }

    /// The commits of a branch after `since`, or else all, with `tip` last. Each is the first
    /// parent of the next one, as what a merge brought in counts as its own. There's nothing if
    /// `since` isn't one of them.
    pub fn commits(&self, since: Option<&str>, tip: &str) -> Result<Option<Vec<String>>, GitError> {
        let range = since.map_or_else(|| tip.to_owned(), |since| format!("{since}..{tip}"));
        let list = ["rev-list", "--first-parent", "--reverse", "--parents"];
        let printed = self.run(&[&list[..], &[&range]].concat(), b"")?;
        let printed = String::from_utf8_lossy(&printed);

        // The range leaves out all that `since` has in its history. So if it's on another side of
        // a merge, the first commit has another parent.
        let before = match printed.lines().next() {
            Some(first) => first.split(' ').nth(1),
            None => Some(tip),
        };

        let commits: Vec<String> = printed
            .lines()
            .filter_map(|line| line.split(' ').next())
            .map(ToOwned::to_owned)
            .collect();

        // Git lists nothing for a tip that isn't a commit, and doesn't fail.
        if since.is_none() && commits.is_empty() {
            Err(GitError::LostCommit(tip.to_owned()))?;
        }

        Ok((since.is_none() || since == before).then_some(commits))
    }

    /// The message of `commit`.
    pub fn message(&self, commit: &str) -> Result<String, GitError> {
        let printed = self.run(&["cat-file", "commit", commit], b"")?;
        let printed = String::from_utf8_lossy(&printed);

        // After what git has to say of it.
        Ok(printed
            .split_once("\n\n")
            .map_or_else(String::new, |(_, message)| message.to_owned()))
    }

    /// The commits after `since`, or else only the latest one, whose message has `text` in it, with
    /// `tip` last. Each comes with the first line of its message.
    pub fn find(
        &self,
        since: Option<&str>,
        tip: &str,
        text: &str,
    ) -> Result<Vec<(String, String)>, GitError> {
        let (limit, range) = match since {
            Some(since) => ("--reverse", format!("{since}..{tip}")),
            None => ("--max-count=1", tip.to_owned()),
        };

        let grep = format!("--grep={text}");
        let list = ["rev-list", "--fixed-strings", &grep, "--format=%s"];
        let printed = self.run(&[&list[..], &[limit, &range]].concat(), b"")?;
        let printed = String::from_utf8_lossy(&printed);
        let mut lines = printed.lines();
        let mut found = Vec::new();

        // Such as `commit ID`, and then the message's first line.
        while let (Some(commit), Some(subject)) = (lines.next(), lines.next()) {
            let commit = commit.strip_prefix("commit ").unwrap_or(commit);

            found.push((commit.to_owned(), subject.to_owned()));
        }

        Ok(found)
    }

    /// What each of `commits` did to the files that `paths` match, compared with its first
    /// parent.
    pub fn changes(&self, commits: &[String], paths: &[String]) -> Result<Vec<Change>, GitError> {
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        let options = ["--root", "-r", "-z", "--diff-merges=first-parent", "--"];
        let compare = ["diff-tree", "--stdin", "--always"];
        let arguments = [&compare[..], &options, &paths].concat();

        // Without a path, git would take all of them.
        let commits = if paths.is_empty() { &[] } else { commits };
        let printed = self.run_on(&arguments, commits)?;

        let (read, changes) = split_changes(&String::from_utf8_lossy(&printed))
            .ok_or_else(|| GitError::Failed("it didn't print every change whole".to_owned()))?;

        // Git passes over a commit that it can't read, and doesn't fail.
        let mut read = read.iter().map(|commit| &**commit);
        let lost = commits
            .iter()
            .find(|commit| read.next() != Some(commit.as_str()));

        match lost {
            Some(lost) => Err(GitError::LostCommit(lost.clone())),
            None => Ok(changes),
        }
    }

    /// The path of each file in `commit`.
    pub fn files(&self, commit: &str) -> Result<Vec<Vec<u8>>, GitError> {
        let printed = self.run(&["ls-tree", "-r", "-z", "--name-only", commit], b"")?;

        Ok(printed
            .split(|&byte| byte == 0)
            .filter(|path| !path.is_empty())
            .map(<[u8]>::to_vec)
            .collect())
    }

    /// How large each of these files is, by ID, or `None` for one that has been lost.
    pub fn sizes(&self, ids: &[&str]) -> Result<Vec<Option<usize>>, GitError> {
        let printed = self.run_on(&["cat-file", "--batch-check=%(objectsize)"], ids)?;

        Ok(String::from_utf8_lossy(&printed)
            .lines()
            .map(|size| size.parse().ok())
            .collect())
    }

    /// What the file at each of `names` holds, such as `COMMIT:PATH`, or `None` for one that
    /// isn't there or has been lost. No name has a newline.
    pub fn files_at(&self, names: &[String]) -> Result<Vec<Option<Vec<u8>>>, GitError> {
        let printed = self.run_on(&["cat-file", "--batch"], names)?;
        let mut rest = &printed[..];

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

    /// A repo whose branches `main` and `team/laptop` are at this commit.
    fn with_branches() -> (Repo, String) {
        let repo = Repo::new();
        let commit = repo.commit("notes.txt", "Notes");
        repo.git(&["branch", "team/laptop"]);

        (repo, commit)
    }

    /// The names of a repo's branches, and what's broken.
    fn branches(repo: &Repo) -> (Vec<String>, Vec<String>) {
        let refs = Git::new(repo.path()).refs("refs/heads").unwrap();

        (refs.tips.into_keys().collect(), refs.broken)
    }

    #[test]
    fn refs_gives_those_in_the_directory() {
        let (repo, commit) = with_branches();
        repo.git(&["update-ref", "refs/needs/main", "HEAD"]);

        let git = Git::new(repo.path());
        let names = ["refs/heads/main", "refs/heads/team/laptop"];
        let tips = names.map(|name| (name.to_owned(), commit.clone()));

        let refs = Refs {
            tips: tips.into(),
            broken: Vec::new(),
        };

        assert_eq!(git.refs("refs/heads").unwrap(), refs);
        assert_eq!(git.refs("refs/none").unwrap(), Refs::default());

        // What git is about to write is no ref yet, and nor is what the system left there.
        for file in ["main.lock", "team/.DS_Store", ".Trashes/file"] {
            testing::write(&repo.path().join(".git/refs/heads").join(file), "");
        }

        assert_eq!(git.refs("refs/heads").unwrap(), refs);

        repo.git(&["pack-refs", "--all"]);

        assert_eq!(git.refs("refs/heads").unwrap(), refs);
    }

    #[test]
    fn refs_tells_of_each_that_git_leaves_out() {
        let zeros = "0".repeat(40);

        for (name, contents) in [
            ("laptop", "?"),
            ("laptop", ""),
            ("laptop", &zeros),
            ("laptop", "ref: refs/heads/gone"),
            ("laptop 2", ""),
            ("team/other", "?"),
        ] {
            let (repo, commit) = with_branches();
            let contents = if name == "laptop 2" {
                &commit
            } else {
                contents
            };
            testing::write(&repo.path().join(".git/refs/heads").join(name), contents);

            let (branches, broken) = branches(&repo);

            assert_eq!(branches, ["refs/heads/main", "refs/heads/team/laptop"]);
            assert_eq!(broken, [format!("refs/heads/{name}")], "{contents:?}");
        }
    }

    #[test]
    fn refs_tells_of_what_git_leaves_out_of_its_packed_refs() {
        let (repo, commit) = with_branches();
        repo.git(&["tag", "-a", "-m", "A tag", "first"]);
        repo.git(&["pack-refs", "--all"]);

        let packed = repo.path().join(".git/packed-refs");
        let whole = std::fs::read_to_string(&packed).unwrap();

        assert_eq!(branches(&repo).1, [] as [&str; 0]);

        let name = "refs/heads/team/laptop";
        let line = format!("{commit} {name}");
        let not_a_ref = "packed-refs: line 3 isn't a ref";

        for (damaged, expected) in [
            (line.split_at(1).1.to_owned(), name),
            (line.replace(name, &"\0".repeat(name.len())), not_a_ref),
            (line.replace(' ', ""), not_a_ref),
            ("\0".repeat(line.len()), not_a_ref),
            (line.replace("laptop", "lap top"), "refs/heads/team/lap top"),
        ] {
            std::fs::write(&packed, whole.replace(&line, &damaged)).unwrap();

            let (_, broken) = branches(&repo);

            assert!(
                broken.iter().any(|what| what == expected),
                "{damaged:?}: {broken:?}"
            );
        }

        std::fs::write(&packed, "").unwrap();

        assert_eq!(
            branches(&repo),
            (
                Vec::new(),
                vec!["packed-refs: its start is missing".to_owned()]
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn refs_tells_of_a_directory_that_cant_be_read() {
        for directory in ["refs/heads/team", "refs/heads"] {
            let (repo, _) = with_branches();
            let directory = repo.path().join(".git").join(directory);

            if let Some(_locked) = testing::Locked::new(&directory) {
                let (_, broken) = branches(&repo);

                let start = format!("reading {}: ", directory.display());

                assert_eq!(broken.len(), 1);
                assert!(broken[0].starts_with(&start), "{broken:?}");
            }
        }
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
    fn commit_finds_what_a_revision_names() {
        let (repo, commit) = with_branches();
        repo.git(&["tag", "-a", "-m", "A tag", "first"]);

        let git = Git::new(repo.path());

        for name in ["main", &commit, &commit[..12], "first"] {
            assert_eq!(git.commit(name).unwrap(), Some(commit.clone()), "{name}");
        }

        for name in ["gone", "", "--all", "--abbrev-ref=main", "main..main"] {
            assert_eq!(git.commit(name).unwrap(), None, "{name}");
        }

        // That git fails isn't an answer.
        let elsewhere = tempfile::tempdir().unwrap();

        assert!(Git::new(elsewhere.path()).commit("main").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn commits_goes_by_the_commits_themselves() {
        let repo = Repo::new();

        let all: Vec<String> = (0..20)
            .map(|number| repo.commit("notes.txt", &number.to_string()))
            .collect();

        // Git also notes their parents down here, and doesn't notice if that's damaged.
        repo.git(&["commit-graph", "write", "--reachable"]);
        let path = repo.path().join(".git/objects/info/commit-graph");
        let graph = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();

        for start in (0..graph.len()).step_by(64) {
            let mut damaged = graph.clone();
            damaged[start..]
                .iter_mut()
                .take(64)
                .for_each(|byte| *byte = 0);
            std::fs::write(&path, damaged).unwrap();

            let commits = Git::new(repo.path()).commits(None, &all[19]).unwrap();

            assert_eq!(commits.as_ref(), Some(&all), "{start}");
        }
    }

    #[test]
    fn commits_fails_if_the_tip_isnt_a_commit() {
        let (repo, _) = with_branches();
        let tree = repo.git(&["rev-parse", "main^{tree}"]);

        assert!(matches!(
            Git::new(repo.path()).commits(None, &tree),
            Err(GitError::LostCommit(lost)) if lost == tree
        ));
    }

    #[test]
    fn answer_takes_only_a_no_for_a_no() {
        use std::os::unix::process::ExitStatusExt as _;
        use std::process::ExitStatus;

        let with = |status: i32| {
            answer(&Output {
                status: ExitStatus::from_raw(status),
                stdout: b"Yes\n".to_vec(),
                stderr: Vec::new(),
            })
        };

        assert_eq!(with(0).unwrap().as_deref(), Some("Yes"));
        assert_eq!(with(1 << 8).unwrap(), None);

        // It failed, or it was killed.
        for status in [2 << 8, 128 << 8, 9] {
            assert!(with(status).is_err(), "{status}");
        }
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

        assert!(Git::new(&inner).refs("refs/heads").is_err());
    }
}
