//! Makes commits from what they're to hold, rather than from files, so that neither the user's
//! settings nor what's in the working tree can change them.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs::File;
use std::path::Path;
use std::path::PathBuf;

use crate::git::Git;
use crate::git::GitError;

/// The files that a commit has.
#[derive(Clone, Debug)]
pub enum Files<'a> {
    None,

    /// Those of its parent, but at each of these paths, one that holds this. Each is in a directory
    /// that's in no other.
    With(Vec<(&'a str, Vec<u8>)>),
}

/// A commit to make.
#[derive(Clone, Debug)]
pub struct NewCommit<'a> {
    pub message: String,
    pub files: Files<'a>,
}

/// What git has at each path: the mode, the type and the ID of a file or a directory.
type Entries = BTreeMap<Vec<u8>, String>;

/// The entries that `printed`, from `git ls-tree -z`, tells of.
fn split_entries(printed: &[u8]) -> Entries {
    printed
        .split(|&byte| byte == 0)
        .filter_map(|line| {
            // Such as `100644 blob ID`, and then the path.
            let end = line.iter().position(|&byte| byte == b'\t')?;
            let entry = String::from_utf8_lossy(&line[..end]).into_owned();

            Some((line[end + 1..].to_vec(), entry))
        })
        .collect()
}

impl Git {
    /// Makes a repo whose working tree is at `repo`, an absolute path, with `branch` checked out.
    /// One that's already there stays as it is.
    pub fn init(repo: &Path, branch: &str) -> Result<Self, GitError> {
        let git = Self::new(repo);

        let mut command = git.command();
        command
            .args(["init", "-q"])
            .arg(format!("--initial-branch={branch}"))
            // Only then does git tell if a branch is damaged.
            .env("GIT_DEFAULT_REF_FORMAT", "files");

        Self::finish(&mut command, b"")?;

        Ok(git)
    }

    /// Runs a command that adds something to git by this `stdin`, and gives the ID that it prints.
    fn make(&self, arguments: &[&str], stdin: &[u8]) -> Result<String, GitError> {
        let printed = self.run(arguments, stdin)?;

        Ok(String::from_utf8_lossy(&printed).trim_end().to_owned())
    }

    /// Makes a directory of those of `entries` whose path is a name after `prefix`.
    fn make_directory(&self, entries: &Entries, prefix: &str) -> Result<String, GitError> {
        let listing: Vec<u8> = entries
            .iter()
            .filter_map(|(path, entry)| Some((path.strip_prefix(prefix.as_bytes())?, entry)))
            .filter(|(name, _)| !name.contains(&b'/'))
            .flat_map(|(name, entry)| [entry.as_bytes(), b"\t", name, b"\0"].concat())
            .collect();

        // What's been lost elsewhere in the repo doesn't matter here.
        self.make(&["mktree", "-z", "--missing"], &listing)
    }

    /// Makes what a commit after `parent` with these files has.
    fn make_tree(&self, parent: Option<&str>, files: &Files<'_>) -> Result<String, GitError> {
        let mut entries = Entries::new();

        if let Files::With(files) = files {
            if let Some(parent) = parent {
                let printed = self.run(&["ls-tree", "-r", "-t", "-z", parent], b"")?;

                entries = split_entries(&printed);
            }

            let mut directories = BTreeSet::new();

            for (path, contents) in files {
                let id = self.make(&["hash-object", "-w", "--stdin"], contents)?;

                entries.insert(path.as_bytes().to_vec(), format!("100644 blob {id}"));
                directories.extend(path.split_once('/').map(|(directory, _)| directory));
            }

            for directory in directories {
                let id = self.make_directory(&entries, &format!("{directory}/"))?;

                entries.insert(directory.as_bytes().to_vec(), format!("040000 tree {id}"));
            }
        }

        self.make_directory(&entries, "")
    }

    /// Adds `commits`, of which there's at least one, one after the other to the ref `name`, which
    /// is at `parent`, if it's there yet. Either all of them are added or none is, and none if the
    /// ref has moved on. Gives the last one.
    ///
    /// What `lock` keeps others from stays locked until the ref has moved, even if this process
    /// dies before that.
    pub fn add(
        &self,
        name: &str,
        parent: Option<&str>,
        commits: &[NewCommit<'_>],
        lock: &File,
    ) -> Result<String, GitError> {
        let mut tip = parent.map(ToOwned::to_owned);

        for commit in commits {
            let tree = self.make_tree(tip.as_deref(), &commit.files)?;
            let parent = tip.iter().flat_map(|parent| ["-p", parent]);
            let arguments: Vec<&str> = ["commit-tree", &tree].into_iter().chain(parent).collect();

            tip = Some(self.make(&arguments, commit.message.as_bytes())?);
        }

        let tip = tip.unwrap_or_default();

        // An empty one has to be a ref that isn't there.
        let before = parent.unwrap_or_default();

        self.run_locked(&["update-ref", "-m", "commit", name, &tip, before], lock)?;

        Ok(tip)
    }

    /// Makes the files at `paths` what they are in `commit`, in the working tree and the index.
    /// `lock` stays locked until that's done, as in [`Git::add`].
    pub fn check_out(&self, commit: &str, paths: &[String], lock: &File) -> Result<(), GitError> {
        let paths = paths.iter().map(String::as_str);
        let arguments: Vec<&str> = ["checkout", "-q", commit, "--"]
            .into_iter()
            .chain(paths)
            .collect();

        self.run_locked(&arguments, lock)
    }

    /// Lets git pack what it has, if it's time to and the user hasn't turned that off. Git goes on
    /// with that after this.
    pub fn tidy(&self) -> Result<(), GitError> {
        // The command itself doesn't ask.
        if self.is_set("maintenance.auto", true)? {
            self.run(&["maintenance", "run", "--auto", "--quiet"], b"")?;
        }

        Ok(())
    }

    /// Git's own directory.
    pub fn directory(&self) -> PathBuf {
        self.repo.join(".git")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing::Repo;

    #[test]
    fn add_leaves_a_ref_that_has_moved_on() {
        let repo = Repo::new();
        repo.git(&["config", "user.name", "Ada"]);
        repo.git(&["config", "user.email", "ada@example.com"]);

        let git = Git::new(repo.path());
        let lock = File::create(repo.path().join("lock")).unwrap();
        let before = repo.commit("notes.txt", "First");
        let now = repo.commit("notes.txt", "Second");

        let commit = || NewCommit {
            message: "Late".to_owned(),
            files: Files::None,
        };

        for parent in [None, Some(&*before)] {
            let error = git.add("refs/heads/main", parent, &[commit()], &lock);

            assert!(error.is_err());
            assert_eq!(repo.git(&["rev-parse", "main"]), now);
        }

        let tip = git
            .add("refs/heads/main", Some(&now), &[commit(), commit()], &lock)
            .unwrap();

        assert_eq!(repo.git(&["rev-parse", "main"]), tip);
        assert_eq!(repo.git(&["rev-parse", "main~2"]), now);
    }
}
