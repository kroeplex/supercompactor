//! Makes commits from what they're to hold, rather than from files, so that neither the user's
//! settings nor what's in the working tree can change them.

use std::path::Path;
use std::path::PathBuf;

use crate::git::Git;
use crate::git::GitError;

/// The files that a commit has.
#[derive(Clone, Debug)]
pub enum Files<'a> {
    None,

    /// Those of its parent, but at each of these paths, one that holds this.
    With(Vec<(&'a str, Vec<u8>)>),
}

/// A commit to make.
#[derive(Clone, Debug)]
pub struct NewCommit<'a> {
    pub message: String,
    pub files: Files<'a>,
}

/// Adds `data` to a stream for `git fast-import`.
fn add(stream: &mut Vec<u8>, data: &[u8]) {
    stream.extend(format!("data {}\n", data.len()).bytes());
    stream.extend(data);
    stream.push(b'\n');
}

impl NewCommit<'_> {
    /// Adds this commit to a stream for `git fast-import`, which calls it `:1`.
    fn write(&self, stream: &mut Vec<u8>, name: &str, parent: Option<&str>, committer: &str) {
        stream.extend(format!("commit {name}\nmark :1\ncommitter {committer}\n").bytes());
        add(stream, self.message.as_bytes());

        if let Some(parent) = parent {
            stream.extend(format!("from {parent}\n").bytes());
        }

        match &self.files {
            Files::None => stream.extend(b"deleteall\n"),

            Files::With(files) => {
                for (path, contents) in files {
                    stream.extend(format!("M 100644 inline {path}\n").bytes());
                    add(stream, contents);
                }
            }
        }
    }
}

impl Git {
    /// Makes a repo whose working tree is at `repo`, an absolute path, with `branch` checked out.
    /// One that's already there stays as it is.
    pub fn init(repo: &Path, branch: &str) -> Result<Self, GitError> {
        let git = Self::new(repo);

        // Not `command`, as git would take note of the paths that it gives.
        let mut command = git.bare_command();
        command
            .args(["init", "-q"])
            .arg(format!("--initial-branch={branch}"))
            // Only then does git tell if a branch is damaged.
            .env("GIT_DEFAULT_REF_FORMAT", "files");

        Self::finish(&mut command, b"")?;

        Ok(git)
    }

    /// Adds `commits`, one after the other, to the ref `name`, which is at `parent`, if it's there
    /// yet. Either all of them are added or none is, and none if the ref has moved on. Gives the
    /// last one.
    pub fn add(
        &self,
        name: &str,
        parent: Option<&str>,
        commits: &[NewCommit<'_>],
    ) -> Result<String, GitError> {
        let committer = self.run(&["var", "GIT_COMMITTER_IDENT"], b"")?;
        let committer = String::from_utf8_lossy(&committer);
        let mut stream = Vec::new();

        for (i, commit) in commits.iter().enumerate() {
            // Each of the others goes on from the one before it.
            let parent = parent.filter(|_| i == 0);

            commit.write(&mut stream, name, parent, committer.trim_end());
        }

        // Without `done`, it would take a stream that was cut short for a whole one.
        stream.extend(b"get-mark :1\ndone\n");

        let import = ["fast-import", "--quiet", "--done", "--date-format=raw"];
        let printed = self.run(&import, &stream)?;

        Ok(String::from_utf8_lossy(&printed).trim_end().to_owned())
    }

    /// Makes the files at `paths` what they are in `commit`, in the working tree and the index.
    pub fn check_out(&self, commit: &str, paths: &[String]) -> Result<(), GitError> {
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        self.run(
            &[&["checkout", "-q", commit, "--"], &paths[..]].concat(),
            b"",
        )?;

        Ok(())
    }

    /// Lets git pack what it has, if it's time to. Git goes on with that after this.
    pub fn tidy(&self) -> Result<(), GitError> {
        self.run(&["maintenance", "run", "--auto", "--quiet"], b"")?;

        Ok(())
    }

    /// Git's own directory.
    pub fn directory(&self) -> PathBuf {
        self.repo.join(".git")
    }
}
