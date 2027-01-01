//! Looks at files and directories without taking one that can't be read for one that isn't
//! there, since it could be hiding something. So is a link that leads nowhere, whose file may
//! be on a disk that isn't there just now.
//!
//! Each look is given a directory that is `known` to be there, the path itself or one above
//! it, or an empty path if none is. Once that's gone, what was in it may have been moved
//! rather than deleted, so that's a failure too.

use std::ffi::OsString;
use std::io;
use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;
use std::time::SystemTime;

/// A file or a directory that can't be read, so what it holds isn't known.
#[derive(Debug, thiserror::Error)]
#[error("reading {}: {error}", path.display())]
pub struct Unreadable {
    pub path: PathBuf,

    /// What failed.
    pub error: io::Error,
}

/// What could be hiding something at `path`, where nothing was found: a link on the way that
/// leads nowhere, or `known`, if it's gone by now. `None` if nothing is there for certain.
fn hidden_by<'a>(path: &'a Path, known: &'a Path) -> Option<&'a Path> {
    let none = Path::new("");

    let nearest = path
        .ancestors()
        .find(|ancestor| ancestor.symlink_metadata().is_ok())
        .unwrap_or(none);

    let leads_nowhere = nearest != none && nearest.metadata().is_err();

    if nearest.starts_with(known) {
        (nearest == path || leads_nowhere).then_some(nearest)
    } else {
        Some(known)
    }
}

/// What a look at `path` gave, or `None` if nothing is there.
fn unless_missing<T>(
    path: &Path,
    known: &Path,
    look: io::Result<T>,
) -> Result<Option<T>, Unreadable> {
    let failed = |path: &Path, error| {
        Err(Unreadable {
            path: path.to_path_buf(),
            error,
        })
    };

    match look {
        Ok(found) => Ok(Some(found)),

        // Something else than a directory has nothing in it.
        Err(error) if error.kind() == ErrorKind::NotADirectory => Ok(None),
        Err(error) if error.kind() == ErrorKind::NotFound => match hidden_by(path, known) {
            Some(hiding) => failed(hiding, error),
            None => Ok(None),
        },
        Err(error) => failed(path, error),
    }
}

/// The names of what's in a directory, sorted: none if there's no such directory.
pub fn names(directory: &Path, known: &Path) -> Result<Vec<OsString>, Unreadable> {
    let listed = directory.read_dir().and_then(|entries| {
        entries
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<Vec<OsString>>>()
    });

    let mut names = unless_missing(directory, known, listed)?.unwrap_or_default();
    names.sort();

    Ok(names)
}

/// Whether there's a file at `path`, or a link, wherever that leads.
pub fn exists(path: &Path, known: &Path) -> Result<bool, Unreadable> {
    let found = unless_missing(path, known, path.symlink_metadata())?;

    Ok(found.is_some())
}

/// A file's contents, or `None` if there's no such file.
pub fn read(path: &Path, known: &Path) -> Result<Option<Vec<u8>>, Unreadable> {
    unless_missing(path, known, std::fs::read(path))
}

/// When a file that was found was last written to.
pub fn modified(path: &Path) -> Result<SystemTime, Unreadable> {
    path.metadata()
        .and_then(|metadata| metadata.modified())
        .map_err(|error| Unreadable {
            path: path.to_path_buf(),
            error,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;

    /// No directory is known to be there.
    const NONE: &str = "";

    #[test]
    fn names_are_sorted() {
        let tree = tempfile::tempdir().unwrap();
        testing::write(&tree.path().join("b.jsonl"), "");
        testing::write(&tree.path().join("a.jsonl"), "");

        assert_eq!(
            names(tree.path(), Path::new(NONE)).unwrap(),
            ["a.jsonl", "b.jsonl"]
        );
    }

    #[test]
    fn a_look_finds_nothing_where_nothing_is() {
        let tree = tempfile::tempdir().unwrap();
        let file = testing::write(&tree.path().join("notes.txt"), "Notes");

        for path in [
            tree.path().join("gone"),
            tree.path().join("gone/deeper"),
            file.join("deeper"),
        ] {
            assert!(names(&path, tree.path()).unwrap().is_empty());
            assert!(!exists(&path, tree.path()).unwrap());
            assert_eq!(read(&path, tree.path()).unwrap(), None);
        }

        assert!(names(&file, tree.path()).unwrap().is_empty());
    }

    #[test]
    fn a_look_finds_a_file() {
        let tree = tempfile::tempdir().unwrap();
        let file = testing::write(&tree.path().join("notes.txt"), "Notes");

        assert!(exists(&file, tree.path()).unwrap());
        assert_eq!(read(&file, tree.path()).unwrap().unwrap(), b"Notes");
        assert!(modified(&file).is_ok());
    }

    #[test]
    fn a_look_fails_once_a_known_directory_is_gone() {
        let tree = tempfile::tempdir().unwrap();
        let known = tree.path().join("project");

        assert!(names(&known, &known).is_err());
        assert_eq!(
            names(&known.join("subagents"), &known).unwrap_err().path,
            known
        );
        assert!(exists(&known.join("a.jsonl"), &known).is_err());
        assert!(read(&known.join("a.json"), &known).is_err());
        assert!(modified(&known.join("a.jsonl")).is_err());
    }

    #[test]
    fn a_failed_look_names_the_path() {
        let tree = tempfile::tempdir().unwrap();
        let failed = read(tree.path(), tree.path()).unwrap_err();

        assert_eq!(failed.path, tree.path());
        assert!(
            failed
                .to_string()
                .starts_with(&format!("reading {}: ", tree.path().display()))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_look_fails_behind_a_link_that_leads_nowhere() {
        let tree = tempfile::tempdir().unwrap();
        let link = tree.path().join("link");
        std::os::unix::fs::symlink(tree.path().join("unmounted"), &link).unwrap();

        assert!(names(&link, Path::new(NONE)).is_err());
        assert_eq!(
            names(&link.join("deeper"), Path::new(NONE))
                .unwrap_err()
                .path,
            link
        );
        assert!(exists(&link.join("a.jsonl"), tree.path()).is_err());
        assert!(read(&link, tree.path()).is_err());
        assert!(modified(&link).is_err());

        // The link itself is there.
        assert!(exists(&link, tree.path()).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_look_fails_in_a_directory_that_cant_be_read() {
        let tree = tempfile::tempdir().unwrap();
        let directory = tree.path().join("project");
        testing::write(&directory.join("a.jsonl"), "");

        if let Some(_locked) = testing::Locked::new(&directory) {
            assert!(names(&directory, tree.path()).is_err());
            assert!(names(&directory.join("gone"), tree.path()).is_err());
            assert!(exists(&directory.join("gone.jsonl"), tree.path()).is_err());
            assert!(read(&directory.join("gone.json"), tree.path()).is_err());
        }
    }
}
