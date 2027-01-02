//! Looks at files and directories without taking one that can't be read for one that isn't
//! there, since it could be hiding something. A link that leads nowhere counts as one that
//! can't be read, as what it leads to may be on a disk that isn't there just now.
//!
//! It also tells a file from another one at the same path, and puts one in another's place.

use std::ffi::OsStr;
use std::fs::File;
use std::fs::Metadata;
use std::io;
use std::io::ErrorKind;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use serde::Deserialize;
use serde::Serialize;

/// A file or a directory that can't be read, so what it holds isn't known.
#[derive(Clone, Debug, thiserror::Error)]
#[error("reading {}: {error}", path.display())]
pub struct Unreadable {
    pub path: PathBuf,

    /// What failed.
    pub error: Arc<io::Error>,
}

impl Unreadable {
    pub fn new(path: &Path, error: io::Error) -> Self {
        Self {
            path: path.to_path_buf(),
            error: Arc::new(error),
        }
    }
}

/// A file among those of its disk, and its state. This can be saved, and a disk's number
/// can't, as that can be another one once the computer was restarted.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct OnDisk {
    pub inode: u64,

    /// When anything about it last changed, in seconds and nanoseconds since the epoch: what
    /// it holds, or who may read it. `None` where the system doesn't tell.
    pub changed: Option<(u64, u64)>,
}

impl OnDisk {
    #[cfg(unix)]
    pub fn of(metadata: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt as _;

        let seconds = u64::try_from(metadata.ctime());
        let nanoseconds = u64::try_from(metadata.ctime_nsec());

        Self {
            inode: metadata.ino(),
            changed: seconds.ok().zip(nanoseconds.ok()),
        }
    }

    /// Every file is the same one here.
    #[cfg(not(unix))]
    pub fn of(_: &Metadata) -> Self {
        Self::default()
    }
}

/// Which file a path leads to, and its state, for as long as the program runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identity {
    device: u64,
    file: OnDisk,
}

impl Identity {
    pub fn of(metadata: &Metadata) -> Self {
        #[cfg(unix)]
        let device = std::os::unix::fs::MetadataExt::dev(metadata);

        #[cfg(not(unix))]
        let device = 0;

        Self {
            device,
            file: OnDisk::of(metadata),
        }
    }

    /// Whether this is the same file as the other, whatever was written to it since.
    pub fn is_file(&self, other: &Self) -> bool {
        (self.device, self.file.inode) == (other.device, other.file.inode)
    }
}

/// How many files this process has started to write, which tells their names apart.
static WRITTEN: AtomicU64 = AtomicU64::new(0);

/// Puts a file at `path` in one step, so that no one reads half of it. `create` makes it, at
/// another path in the same directory.
pub fn replace(path: &Path, create: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let number = WRITTEN.fetch_add(1, Ordering::Relaxed);
    let temporary = path.with_extension(format!("{}-{number}.tmp", std::process::id()));
    let replaced = create(&temporary).and_then(|()| std::fs::rename(&temporary, path));

    if replaced.is_err() {
        // The first failure is the one that matters, and there may be no file to remove.
        let _ = std::fs::remove_file(&temporary);
    }

    replaced
}

/// Writes a file, and waits for the disk to have it. What a crash left at `path` is written over.
fn write(path: &Path, text: &str) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

/// Waits for the disk to have what was done to the names in a directory.
#[cfg(unix)]
pub fn sync(directory: &Path) -> io::Result<()> {
    File::open(directory)?.sync_all()
}

#[cfg(not(unix))]
pub fn sync(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Puts a file with `text` at `path` in one step, and waits for the disk to have it, so that it's
/// still there if the power fails.
pub fn save(path: &Path, text: &str) -> io::Result<()> {
    replace(path, |path| write(path, text))?;
    sync(path.parent().unwrap_or(path))
}

/// Somewhere to look for a file or a directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Place {
    path: PathBuf,

    /// The path, or one above it, that a directory was seen to hold, or an empty path if none
    /// was. Once that's gone, what was in it may have been moved rather than deleted.
    known: PathBuf,
}

impl Place {
    /// A place of which nothing is known.
    pub fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            known: PathBuf::new(),
        }
    }

    /// The place with this name in it.
    pub fn join(&self, name: impl AsRef<Path>) -> Self {
        Self {
            path: self.path.join(name),
            known: self.known.clone(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The last part of its path.
    pub fn name(&self) -> &OsStr {
        self.path.file_name().unwrap_or_default()
    }

    /// What could be hiding something here, where a look found nothing and failed with
    /// `kind`. `None` if nothing is here for certain.
    fn hidden_by(&self, kind: ErrorKind) -> Option<&Path> {
        let none = Path::new("");

        let nearest = self
            .path
            .ancestors()
            .find(|ancestor| ancestor.symlink_metadata().is_ok())
            .unwrap_or(none);

        let leads_nowhere = nearest != none && nearest.metadata().is_err();

        // It wasn't here, and now it is.
        let has_come = nearest == self.path && kind == ErrorKind::NotFound;

        if nearest.starts_with(&self.known) {
            (leads_nowhere || has_come).then_some(nearest)
        } else {
            Some(&self.known)
        }
    }

    /// What a look here gave, or `None` if nothing is here. A file has nothing in it, as a
    /// directory that isn't there has.
    fn unless_missing<T>(&self, look: io::Result<T>) -> Result<Option<T>, Unreadable> {
        look.map(Some).or_else(|error| {
            let is_missing = matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory);

            let hiding = if is_missing {
                self.hidden_by(error.kind())
            } else {
                Some(self.path())
            };

            hiding.map_or(Ok(None), |path| Err(Unreadable::new(path, error)))
        })
    }

    /// The places that the directory here holds, sorted: none if there's no directory.
    pub fn inside(&self) -> Result<Vec<Self>, Unreadable> {
        let listed: io::Result<Vec<PathBuf>> = self
            .path
            .read_dir()
            .and_then(|entries| entries.map(|entry| Ok(entry?.path())).collect());

        let mut paths = self.unless_missing(listed)?.unwrap_or_default();
        paths.sort();

        Ok(paths
            .into_iter()
            .map(|path| Self {
                known: path.clone(),
                path,
            })
            .collect())
    }

    /// The contents of the file here, or `None` if there's no file.
    pub fn read(&self) -> Result<Option<Vec<u8>>, Unreadable> {
        self.unless_missing(std::fs::read(&self.path))
    }

    /// When the file here, which was seen, was last written to.
    pub fn modified(&self) -> Result<SystemTime, Unreadable> {
        self.path
            .metadata()
            .and_then(|metadata| metadata.modified())
            .map_err(|error| Unreadable::new(&self.path, error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;

    /// The place at `path`, which a directory was seen to hold.
    fn seen(path: &Path) -> Place {
        Place {
            path: path.to_path_buf(),
            known: path.to_path_buf(),
        }
    }

    #[test]
    fn write_writes_over_what_a_crash_left() {
        let tree = tempfile::tempdir().unwrap();
        let left = tree.path().join("cursor.7-0.tmp");
        std::fs::write(&left, "message-1").unwrap();

        write(&left, "m2").unwrap();

        assert_eq!(std::fs::read(&left).unwrap(), b"m2");
    }

    #[test]
    fn replace_leaves_nothing_behind_if_it_fails() {
        let tree = tempfile::tempdir().unwrap();
        let path = tree.path().join("file");
        std::fs::write(&path, "old").unwrap();

        let full = replace(&path, |path| {
            std::fs::write(path, "ne")?;
            Err(ErrorKind::StorageFull.into())
        });

        assert!(full.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert_eq!(tree.path().read_dir().unwrap().count(), 1);

        replace(&path, |path| std::fs::write(path, "new")).unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(tree.path().read_dir().unwrap().count(), 1);
    }

    #[test]
    fn inside_is_sorted_and_knows_of_each_place() {
        let tree = tempfile::tempdir().unwrap();
        let second = testing::write(&tree.path().join("b.jsonl"), "");
        let first = testing::write(&tree.path().join("a.jsonl"), "");

        assert_eq!(
            Place::new(tree.path()).inside().unwrap(),
            [seen(&first), seen(&second)]
        );
    }

    #[test]
    fn join_keeps_what_is_known() {
        let project = seen(Path::new("/srv/project"));
        let transcript = project.join("a.jsonl");

        assert_eq!(transcript.path(), Path::new("/srv/project/a.jsonl"));
        assert_eq!(transcript.name(), "a.jsonl");
        assert_eq!(transcript.known, project.known);
    }

    #[test]
    fn unless_missing_finds_nothing_where_nothing_is() {
        let tree = tempfile::tempdir().unwrap();
        let file = testing::write(&tree.path().join("notes.txt"), "Notes");
        let known = seen(tree.path());

        for name in ["gone", "gone/deeper", "notes.txt/deeper"] {
            assert!(known.join(name).inside().unwrap().is_empty(), "{name}");
            assert_eq!(known.join(name).read().unwrap(), None, "{name}");
        }

        assert!(seen(&file).inside().unwrap().is_empty());
    }

    #[test]
    fn unless_missing_fails_once_a_known_place_is_gone() {
        let tree = tempfile::tempdir().unwrap();
        let project = seen(&tree.path().join("project"));

        for place in [project.clone(), project.join("subagents")] {
            assert_eq!(place.inside().unwrap_err().path, project.path);
            assert_eq!(place.read().unwrap_err().path, project.path);
        }

        assert!(project.modified().is_err());
    }

    #[test]
    fn unless_missing_fails_if_something_is_here_by_now() {
        let tree = tempfile::tempdir().unwrap();
        let missing = io::Result::<()>::Err(ErrorKind::NotFound.into());

        assert!(seen(tree.path()).unless_missing(missing).is_err());
    }

    #[test]
    fn read_gives_the_contents() {
        let tree = tempfile::tempdir().unwrap();
        let file = testing::write(&tree.path().join("notes.txt"), "Notes");

        assert_eq!(seen(&file).read().unwrap().unwrap(), b"Notes");
        assert!(seen(&file).modified().is_ok());
    }

    #[test]
    fn unreadable_names_the_path() {
        let tree = tempfile::tempdir().unwrap();
        let failed = seen(tree.path()).read().unwrap_err();

        assert_eq!(failed.path, tree.path());
        assert!(
            failed
                .to_string()
                .starts_with(&format!("reading {}: ", tree.path().display()))
        );
    }

    #[cfg(unix)]
    #[test]
    fn unless_missing_fails_behind_a_link_that_leads_nowhere() {
        let tree = tempfile::tempdir().unwrap();
        let file = testing::write(&tree.path().join("notes.txt"), "Notes");
        let link = tree.path().join("link");

        for target in [tree.path().join("unmounted"), file.join("through/a/file")] {
            std::os::unix::fs::symlink(&target, &link).unwrap();

            for place in [Place::new(&link), seen(tree.path()).join("link")] {
                assert_eq!(place.inside().unwrap_err().path, link);
                assert_eq!(place.read().unwrap_err().path, link);
                assert_eq!(place.join("deeper").inside().unwrap_err().path, link);
                assert_eq!(place.join("a.json").read().unwrap_err().path, link);
                assert!(place.modified().is_err());
            }

            std::fs::remove_file(&link).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn unless_missing_fails_in_a_directory_that_cant_be_read() {
        let tree = tempfile::tempdir().unwrap();
        let directory = tree.path().join("project");
        testing::write(&directory.join("a.jsonl"), "");

        if let Some(_locked) = testing::Locked::new(&directory) {
            let place = seen(tree.path()).join("project");

            assert!(place.inside().is_err());
            assert!(place.join("gone").inside().is_err());
            assert!(place.join("gone.json").read().is_err());
        }
    }
}
