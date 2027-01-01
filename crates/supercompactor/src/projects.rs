//! Where Claude Code keeps transcripts: `<transcript ID>.jsonl`, in a directory for each
//! project, and those of its subagents in `<transcript ID>/subagents` beside it, where a
//! workflow's have a directory of their own. None of it is a documented contract.

use std::path::Path;
use std::path::PathBuf;

use crate::environment::Environment;
use crate::environment::NoHome;
use crate::files;
use crate::files::Unreadable;
use crate::id::Id;

/// The directory that holds each project's.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Projects(pub PathBuf);

impl Projects {
    /// Where they are by default: in `$CLAUDE_CONFIG_DIR`, or else in `~/.claude`.
    pub fn of(environment: &Environment) -> Result<Self, NoHome> {
        let config = match environment.path("CLAUDE_CONFIG_DIR") {
            Some(config) => config,
            None => environment.home()?.join(".claude"),
        };

        Ok(Self(config.join("projects")))
    }

    /// A transcript's path, or `None` if no project has it. Of several copies, it's the one
    /// last written to, or else the first by path.
    ///
    /// A project that can't be read counts only if no other has the transcript. A copy that's
    /// there and can't be reached always does.
    pub fn find(&self, transcript: &Id) -> Result<Option<PathBuf>, Unreadable> {
        let file = format!("{transcript}.jsonl");
        let mut copies = Vec::new();
        let mut unreadable = None;

        for project in files::names(&self.0, Path::new(""))? {
            let directory = self.0.join(project);
            let path = directory.join(&file);

            match files::exists(&path, &directory) {
                Ok(true) => copies.push((files::modified(&path)?, path)),
                Ok(false) => {}
                Err(error) => unreadable = unreadable.or(Some(error)),
            }
        }

        // The last of equals is the greatest, so the first by path has to come last.
        let latest = copies
            .into_iter()
            .rev()
            .max_by_key(|(modified, _)| *modified)
            .map(|(_, path)| path);

        match (latest, unreadable) {
            (None, Some(error)) => Err(error),
            (latest, _) => Ok(latest),
        }
    }
}

/// The transcripts in a directory and in those below it, by path.
fn transcripts_below(directory: &Path, known: &Path) -> Result<Vec<PathBuf>, Unreadable> {
    let mut transcripts = Vec::new();

    for name in files::names(directory, known)? {
        let path = directory.join(&name);

        if name.as_encoded_bytes().ends_with(b".jsonl") {
            transcripts.push(path);
        } else {
            // A file has nothing below it.
            transcripts.extend(transcripts_below(&path, directory)?);
        }
    }

    Ok(transcripts)
}

/// The transcripts of a transcript's subagents, by path. One of them that's gone by the time
/// it's read may have been moved, so what it held isn't known.
pub fn subagent_transcripts(transcript: &Path) -> Result<Vec<PathBuf>, Unreadable> {
    let project = transcript.parent().unwrap_or(Path::new(""));

    transcripts_below(&transcript.with_extension("").join("subagents"), project)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Duration;
    use std::time::SystemTime;

    use crate::environment::System;
    use crate::testing;

    fn id(text: &str) -> Id {
        Id::parse(text).unwrap()
    }

    /// A transcript in a project, last written to this long after the epoch.
    fn copy(projects: &Projects, project: &str, seconds: u64) -> PathBuf {
        let path = testing::write(&projects.0.join(project).join("a1.jsonl"), "");
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);

        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();

        path
    }

    #[test]
    fn of_follows_the_config_directory() {
        let environment = |variable| Environment {
            system: System::Other,
            home: Some("/home/ada".into()),
            variable,
        };

        assert_eq!(
            Projects::of(&environment(|_| None)).unwrap(),
            Projects("/home/ada/.claude/projects".into())
        );
        assert_eq!(
            Projects::of(&environment(|name| {
                (name == "CLAUDE_CONFIG_DIR").then(|| "/srv/claude".into())
            }))
            .unwrap(),
            Projects("/srv/claude/projects".into())
        );
    }

    #[test]
    fn find_takes_the_copy_last_written_to_or_the_first_by_path() {
        let tree = tempfile::tempdir().unwrap();
        let projects = Projects(tree.path().to_path_buf());
        let early = copy(&projects, "b", 100);

        assert_eq!(projects.find(&id("a1")).unwrap(), Some(early));

        let late = copy(&projects, "c", 200);
        assert_eq!(projects.find(&id("a1")).unwrap(), Some(late));

        let first = copy(&projects, "a", 200);
        assert_eq!(projects.find(&id("a1")).unwrap(), Some(first));
    }

    #[test]
    fn find_gives_none_for_one_that_no_project_has() {
        let tree = tempfile::tempdir().unwrap();
        let projects = Projects(tree.path().to_path_buf());
        copy(&projects, "a", 100);
        testing::write(&tree.path().join("notes.txt"), "");

        assert_eq!(projects.find(&id("a2")).unwrap(), None);
        assert_eq!(
            Projects(tree.path().join("gone")).find(&id("a1")).unwrap(),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn find_fails_if_a_project_that_cant_be_read_could_have_it() {
        let tree = tempfile::tempdir().unwrap();
        let projects = Projects(tree.path().to_path_buf());
        let hidden = copy(&projects, "a", 100);

        if let Some(_locked) = testing::Locked::new(hidden.parent().unwrap()) {
            assert_eq!(projects.find(&id("a1")).unwrap_err().path, hidden);

            let other = copy(&projects, "b", 50);
            assert_eq!(projects.find(&id("a1")).unwrap(), Some(other));
        }
    }

    #[cfg(unix)]
    #[test]
    fn find_fails_if_the_projects_cant_be_listed() {
        let tree = tempfile::tempdir().unwrap();
        let projects = Projects(tree.path().join("projects"));
        copy(&projects, "a", 100);

        if let Some(_locked) = testing::Locked::new(&projects.0) {
            assert_eq!(projects.find(&id("a1")).unwrap_err().path, projects.0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn find_fails_on_a_copy_that_is_a_link_to_nowhere() {
        let tree = tempfile::tempdir().unwrap();
        let projects = Projects(tree.path().to_path_buf());
        let link = copy(&projects, "a", 100);
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(tree.path().join("unmounted/a1.jsonl"), &link).unwrap();

        // Even beside another copy, since this one could be the later.
        copy(&projects, "b", 100);

        assert_eq!(projects.find(&id("a1")).unwrap_err().path, link);
    }

    #[cfg(unix)]
    #[test]
    fn find_fails_if_a_project_is_a_link_to_nowhere() {
        let tree = tempfile::tempdir().unwrap();
        let projects = Projects(tree.path().to_path_buf());
        let link = tree.path().join("a");
        std::os::unix::fs::symlink(tree.path().join("unmounted"), &link).unwrap();

        assert_eq!(projects.find(&id("a1")).unwrap_err().path, link);

        let other = copy(&projects, "b", 100);
        assert_eq!(projects.find(&id("a1")).unwrap(), Some(other));
    }

    #[test]
    fn subagent_transcripts_are_listed_by_name() {
        let tree = tempfile::tempdir().unwrap();
        let transcript = testing::write(&tree.path().join("a1.jsonl"), "");
        let directory = tree.path().join("a1/subagents");
        assert!(subagent_transcripts(&transcript).unwrap().is_empty());

        let second = testing::write(&directory.join("agent-b2.jsonl"), "");
        let first = testing::write(&directory.join("agent-a9.jsonl"), "");
        testing::write(&directory.join("agent-a9.meta.json"), "{}");

        assert_eq!(subagent_transcripts(&transcript).unwrap(), [first, second]);
    }

    #[test]
    fn subagent_transcripts_take_in_a_workflows() {
        let tree = tempfile::tempdir().unwrap();
        let transcript = testing::write(&tree.path().join("a1.jsonl"), "");
        let directory = tree.path().join("a1/subagents");

        let own = testing::write(&directory.join("agent-a9.jsonl"), "");
        let workflows = testing::write(&directory.join("workflows/wf_1/agent-b2.jsonl"), "");

        assert_eq!(subagent_transcripts(&transcript).unwrap(), [own, workflows]);
    }

    #[cfg(unix)]
    #[test]
    fn subagent_transcripts_fail_if_they_cant_be_listed() {
        let tree = tempfile::tempdir().unwrap();
        let transcript = testing::write(&tree.path().join("a1.jsonl"), "");
        let workflows = tree
            .path()
            .join("a1/subagents/workflows/wf_1/agent-a9.jsonl");
        let subagent = testing::write(&workflows, "");

        // Each directory from the workflow's up to the transcript's own.
        for directory in subagent.ancestors().skip(1).take(4) {
            if let Some(_locked) = testing::Locked::new(directory) {
                assert!(subagent_transcripts(&transcript).is_err());
            }
        }

        std::fs::remove_dir_all(tree.path().join("a1")).unwrap();
        std::os::unix::fs::symlink(tree.path().join("unmounted"), tree.path().join("a1")).unwrap();

        assert!(subagent_transcripts(&transcript).is_err());
    }
}
