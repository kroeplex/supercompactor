//! Where Claude Code keeps transcripts: `<transcript ID>.jsonl`, in a directory for each
//! project, and those of its subagents in `<transcript ID>/subagents` beside it, where a
//! workflow's have a directory of their own. None of it is a documented contract.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::ffi::OsString;
use std::path::PathBuf;

use crate::environment::Environment;
use crate::environment::NoHome;
use crate::files::Place;
use crate::files::Unreadable;
use crate::id::Id;

/// How a transcript's file name ends.
const EXTENSION: &str = ".jsonl";

/// A transcript, and those of the subagents that it started.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Transcript {
    pub id: Id,

    /// Where it is, or `None` if it's gone.
    pub path: Option<PathBuf>,

    /// Where its subagents' transcripts are, which can be there without it. One that's gone by
    /// the time it's read may have been moved, so what it held isn't known.
    pub subagents: Vec<PathBuf>,
}

/// The transcripts in a directory and in those below it, by path.
fn transcripts_below(directory: &Place) -> Result<Vec<PathBuf>, Unreadable> {
    let mut transcripts = Vec::new();

    for place in directory.inside()? {
        if place
            .name()
            .as_encoded_bytes()
            .ends_with(EXTENSION.as_bytes())
        {
            transcripts.push(place.path().to_path_buf());
        } else {
            // A file has nothing below it.
            transcripts.extend(transcripts_below(&place)?);
        }
    }

    Ok(transcripts)
}

/// What all projects held when they were listed, by name, which answers for any number of
/// transcripts. It doesn't know of what came later, so read the sessions' records first, and
/// make a new one for each look.
#[derive(Clone, Debug)]
pub struct Listing(BTreeMap<OsString, Vec<Place>>);

impl Listing {
    /// What's directly in the projects by this name, by path.
    fn named(&self, name: &str) -> &[Place] {
        self.0.get(OsStr::new(name)).map_or(&[], Vec::as_slice)
    }

    /// The transcript with this ID. Of several copies, it's the one last written to, or else
    /// the first by path.
    pub fn find(&self, id: &Id) -> Result<Transcript, Unreadable> {
        let mut copies = Vec::new();
        let mut subagents = Vec::new();

        for place in self.named(&format!("{id}{EXTENSION}")) {
            copies.push((place.modified()?, place));
        }

        for place in self.named(id.as_str()) {
            subagents.extend(transcripts_below(&place.join("subagents"))?);
        }

        // The last of equals is the greatest, so the first by path has to come last.
        let latest = copies
            .into_iter()
            .rev()
            .max_by_key(|(modified, _)| *modified)
            .map(|(_, place)| place.path().to_path_buf());

        Ok(Transcript {
            id: id.clone(),
            path: latest,
            subagents,
        })
    }
}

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

    /// Lists every project. One that can't be read could hold any transcript, or those of its
    /// subagents, so it's an error for all of them.
    pub fn list(&self) -> Result<Listing, Unreadable> {
        let mut listing = Listing(BTreeMap::new());

        for project in Place::new(&self.0).inside()? {
            for place in project.inside()? {
                let name = place.name().to_os_string();

                listing.0.entry(name).or_default().push(place);
            }
        }

        Ok(listing)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;
    use std::time::Duration;
    use std::time::SystemTime;

    use crate::environment::System;
    use crate::testing;

    fn id(text: &str) -> Id {
        Id::parse(text).unwrap()
    }

    /// The transcript `a1` in a project, last written to this long after the epoch.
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

    /// What the projects hold of `a1`.
    fn find(projects: &Projects) -> Result<Transcript, Unreadable> {
        projects.list()?.find(&id("a1"))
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
        assert_eq!(find(&projects).unwrap().path, Some(early));

        let late = copy(&projects, "c", 200);
        assert_eq!(find(&projects).unwrap().path, Some(late));

        let first = copy(&projects, "a", 200);
        assert_eq!(find(&projects).unwrap().path, Some(first));
    }

    #[test]
    fn find_gives_a_transcript_that_no_project_has_without_a_path() {
        let tree = tempfile::tempdir().unwrap();
        let projects = Projects(tree.path().to_path_buf());
        testing::write(&tree.path().join("a/a1.jsonl.bak"), "");
        testing::write(&tree.path().join("a/a12.jsonl"), "");
        testing::write(&tree.path().join("notes.txt"), "");

        let gone = Transcript {
            id: id("a1"),
            path: None,
            subagents: Vec::new(),
        };

        assert_eq!(find(&projects).unwrap(), gone);
        assert_eq!(find(&Projects(tree.path().join("gone"))).unwrap(), gone);
    }

    #[test]
    fn find_lists_subagents_at_any_depth() {
        let tree = tempfile::tempdir().unwrap();
        let projects = Projects(tree.path().to_path_buf());
        copy(&projects, "a", 100);

        let directory = tree.path().join("a/a1/subagents");
        let second = testing::write(&directory.join("agent-b2.jsonl"), "");
        let first = testing::write(&directory.join("agent-a9.jsonl"), "");
        let workflow = testing::write(&directory.join("workflows/wf_1/agent-c3.jsonl"), "");
        testing::write(&directory.join("agent-a9.meta.json"), "{}");

        assert_eq!(
            find(&projects).unwrap().subagents,
            [first, second, workflow]
        );
    }

    #[test]
    fn find_lists_subagents_wherever_the_transcript_is() {
        let tree = tempfile::tempdir().unwrap();
        let projects = Projects(tree.path().to_path_buf());
        let subagent = testing::write(&tree.path().join("a/a1/subagents/agent-a9.jsonl"), "");

        // The transcript is gone.
        let alone = find(&projects).unwrap();

        assert_eq!(alone.path, None);
        assert_eq!(alone.subagents, std::slice::from_ref(&subagent));

        // A newer copy is in another project.
        copy(&projects, "a", 100);
        let latest = copy(&projects, "b", 200);
        let found = find(&projects).unwrap();

        assert_eq!(found.path, Some(latest));
        assert_eq!(found.subagents, [subagent]);
    }

    #[test]
    fn find_fails_on_what_is_gone_since_the_listing() {
        let tree = tempfile::tempdir().unwrap();
        let projects = Projects(tree.path().to_path_buf());
        let path = copy(&projects, "a", 100);
        let listing = projects.list().unwrap();
        std::fs::remove_file(&path).unwrap();

        assert_eq!(listing.find(&id("a1")).unwrap_err().path, path);
    }

    #[cfg(unix)]
    #[test]
    fn list_fails_while_a_project_or_all_of_them_cant_be_read() {
        let tree = tempfile::tempdir().unwrap();
        let projects = Projects(tree.path().join("projects"));
        let hidden = copy(&projects, "a", 100);

        // Even beside another copy, since its subagents' transcripts could be in this one.
        copy(&projects, "b", 200);

        for directory in hidden.ancestors().skip(1).take(2) {
            if let Some(_locked) = testing::Locked::new(directory) {
                assert_eq!(projects.list().unwrap_err().path, directory);
            }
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

        assert_eq!(find(&projects).unwrap_err().path, link);
    }

    #[cfg(unix)]
    #[test]
    fn list_fails_if_a_project_is_a_link_to_nowhere() {
        let tree = tempfile::tempdir().unwrap();
        let projects = Projects(tree.path().to_path_buf());
        let link = tree.path().join("a");
        std::os::unix::fs::symlink(tree.path().join("unmounted"), &link).unwrap();

        assert_eq!(projects.list().unwrap_err().path, link);
    }

    #[cfg(unix)]
    #[test]
    fn find_fails_if_subagents_cant_be_listed() {
        let tree = tempfile::tempdir().unwrap();
        let projects = Projects(tree.path().to_path_buf());
        copy(&projects, "a", 100);

        let directory = tree.path().join("a/a1");
        let workflow = directory.join("subagents/workflows/wf_1/agent-a9.jsonl");
        let subagent: &Path = &testing::write(&workflow, "");

        // Each directory from the workflow's up to the transcript's own.
        for path in subagent.ancestors().skip(1).take(4) {
            if let Some(_locked) = testing::Locked::new(path) {
                assert!(find(&projects).is_err(), "{}", path.display());
            }
        }

        std::fs::remove_dir_all(&directory).unwrap();
        std::os::unix::fs::symlink(tree.path().join("unmounted"), &directory).unwrap();

        assert!(find(&projects).is_err());
    }
}
