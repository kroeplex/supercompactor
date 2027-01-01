//! Follows a file that only grows: what its lines were found to hold, and how far it was read.

use std::fs::File;
use std::fs::Metadata;
use std::io;
use std::io::BufReader;
use std::io::Read;
use std::path::Path;

use serde::Deserialize;
use serde::Serialize;

use crate::files::Unreadable;
use crate::index::again::Onward;
use crate::index::digest;
use crate::line::Line;
use crate::line::Lines;

/// How many bytes before the place a file was read to have to be as they were.
const TAIL: usize = 4096;

/// How much of a file is read at once, in bytes.
const BUFFER: usize = 1 << 16;

/// What a file's lines are found to hold, as they're read.
pub trait Findings: Clone + Default {
    /// Takes in the line that starts at byte `place` of `file`.
    fn note(&mut self, place: u64, line: &Line<'_>, file: &File) -> io::Result<()>;
}

/// Which file a path leads to, and its state.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
struct Identity {
    device: u64,
    inode: u64,

    /// When anything about it last changed, in seconds and nanoseconds since the epoch: what
    /// it holds, or who may read it. `None` where the system doesn't tell.
    changed: Option<(u64, u64)>,
}

impl Identity {
    #[cfg(unix)]
    fn of(metadata: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt as _;

        let seconds = u64::try_from(metadata.ctime());
        let nanoseconds = u64::try_from(metadata.ctime_nsec());

        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            changed: seconds.ok().zip(nanoseconds.ok()),
        }
    }

    /// Every file is the same one here, so only its length and its last bytes tell it apart.
    #[cfg(not(unix))]
    fn of(_: &Metadata) -> Self {
        Self::default()
    }

    /// Whether this is the same file as the other, whatever was written to it since.
    fn is_file(&self, other: &Self) -> bool {
        (self.device, self.inode) == (other.device, other.inode)
    }
}

/// The digest of the bytes of `file` just before `place`.
fn digest_before(file: &File, place: u64) -> io::Result<u64> {
    let start = place.saturating_sub(TAIL as u64);
    let mut tail = Vec::with_capacity(TAIL);
    Onward::new(file, start)
        .take(place - start)
        .read_to_end(&mut tail)?;

    Ok(digest::of(&tail))
}

/// A file's bytes as they're read, with the length and the digest of each piece.
struct Pieces<'a> {
    input: Onward<'a>,
    read: Vec<(usize, u64)>,
}

impl Read for Pieces<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let length = self.input.read(buffer)?;
        self.read.push((length, digest::of(&buffer[..length])));

        Ok(length)
    }
}

/// Checks that `file` still holds the pieces that were read of it, from byte `start` on.
fn check(file: &File, start: u64, pieces: &[(usize, u64)]) -> io::Result<()> {
    let mut input = Onward::new(file, start);
    let mut piece = Vec::with_capacity(BUFFER);

    for (length, digest) in pieces {
        piece.clear();
        input
            .by_ref()
            .take(*length as u64)
            .read_to_end(&mut piece)?;

        if digest::of(&piece) != *digest {
            return Err(io::Error::other("it changed while it was being read"));
        }
    }

    Ok(())
}

/// A file that only grows, as far as it was read.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Followed<F> {
    /// The file, as it was just before it was last read.
    file: Identity,

    /// The byte up to which it was read, where a line starts.
    read_to: u64,

    /// The digest of the last bytes before that.
    before: u64,

    /// What the lines up to there hold.
    whole: F,

    /// What they hold together with the last line, if that lacks its newline and is an entry
    /// all the same. The next read takes that line again.
    #[serde(skip)]
    ahead: Option<F>,

    /// Where the last line starts, if it lacks its newline and isn't an entry.
    #[serde(skip)]
    cut: Option<u64>,
}

impl<F: Findings> Followed<F> {
    /// What the file holds.
    pub fn found(&self) -> &F {
        self.ahead.as_ref().unwrap_or(&self.whole)
    }

    /// The byte where the last line starts, if it was cut off in the middle or is still being
    /// written. What the file holds says nothing of it.
    pub fn cut(&self) -> Option<u64> {
        self.cut
    }

    /// Whether nothing has happened to the file since all of it was read.
    fn is_done(&self, metadata: &Metadata) -> bool {
        let file = Identity::of(metadata);

        file.changed.is_some() && file == self.file && metadata.len() == self.read_to
    }

    /// Whether `file` still starts with what was read.
    fn is_same(&self, file: &File, metadata: &Metadata) -> io::Result<bool> {
        Ok(self.file.is_file(&Identity::of(metadata))
            && self.read_to <= metadata.len()
            && digest_before(file, self.read_to)? == self.before)
    }

    /// Reads the lines of `file` from the place it was read to, and gives how many bytes the
    /// whole ones take. It fails if anything but an append changes the file meanwhile.
    fn read_lines(&mut self, file: &File) -> io::Result<u64> {
        let start = self.read_to;
        let mut pieces = Pieces {
            input: Onward::new(file, start),
            read: Vec::new(),
        };
        let mut lines = Lines::new(BufReader::with_capacity(BUFFER, &mut pieces), start);
        self.ahead = None;
        self.cut = None;

        while let Some((place, line)) = lines.read()? {
            match line {
                Line::Unfinished(None) => self.cut = Some(place),
                Line::Unfinished(Some(_)) => {
                    let mut ahead = self.whole.clone();
                    ahead.note(place, &line, file)?;
                    self.ahead = Some(ahead);
                }
                _ => self.whole.note(place, &line, file)?,
            }
        }

        self.read_to = lines.end();
        self.before = digest_before(file, self.read_to)?;

        // What the lines were found to hold has to be what's there, or it would never be
        // noticed: from here on, only the last bytes are compared. The file's time can't tell,
        // since many systems' clocks tick too slowly.
        check(file, start, &pieces.read)?;

        Ok(self.read_to - start)
    }

    /// Opens the file at `path`, and reads what it has to of it.
    fn read(&mut self, path: &Path) -> io::Result<u64> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;

        if !self.is_same(&file, &metadata)? {
            *self = Self::default();
        }

        self.file = Identity::of(&metadata);
        self.read_lines(&file)
    }

    /// Takes in what was added to the file at `path`, or all of it if it isn't the one that
    /// was read before. Gives how many bytes the whole lines that it read take.
    pub fn read_on(&mut self, path: &Path) -> Result<u64, Unreadable> {
        // Many subagents' transcripts never change again, and opening each can take long.
        let read = path.metadata().and_then(|metadata| {
            if self.is_done(&metadata) {
                Ok(0)
            } else {
                self.read(path)
            }
        });

        // Lines may have been taken in that the place doesn't count, so it's all read again.
        if read.is_err() {
            *self = Self::default();
        }

        read.map_err(|error| Unreadable {
            path: path.to_path_buf(),
            error,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::cell::Cell;
    use std::io::Write as _;
    use std::path::PathBuf;

    use crate::testing;

    thread_local! {
        /// What happens to a file while it's being read, once the first line was.
        static MEANWHILE: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
    }

    /// The places of the lines that were read, and of those that are broken.
    #[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
    struct Places(Vec<(u64, bool)>);

    impl Findings for Places {
        fn note(&mut self, place: u64, line: &Line<'_>, _: &File) -> io::Result<()> {
            self.0.push((place, matches!(line, Line::Broken)));

            if let Some(change) = MEANWHILE.take() {
                change();
            }

            Ok(())
        }
    }

    fn append(path: &Path, text: &str) {
        let mut file = File::options().append(true).open(path).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    /// A file with two lines, which were read.
    fn followed(tree: &tempfile::TempDir) -> (PathBuf, Followed<Places>) {
        let path = testing::write(&tree.path().join("a1.jsonl"), "{}\n{}\n");
        let mut followed: Followed<Places> = Followed::default();

        assert_eq!(followed.read_on(&path).unwrap(), 6);
        assert_eq!(followed.found().0, [(0, false), (3, false)]);

        (path, followed)
    }

    #[test]
    fn read_on_reads_only_what_was_added() {
        let tree = tempfile::tempdir().unwrap();
        let (path, mut followed) = followed(&tree);
        assert_eq!(followed.read_on(&path).unwrap(), 0);

        append(&path, "{\n{}\n");

        assert_eq!(followed.read_on(&path).unwrap(), 5);
        assert_eq!(
            followed.found().0,
            [(0, false), (3, false), (6, true), (8, false)]
        );
    }

    #[test]
    fn read_on_takes_a_line_without_its_newline_again() {
        let tree = tempfile::tempdir().unwrap();
        let (path, mut followed) = followed(&tree);

        append(&path, "{\"uuid\"");
        assert_eq!(followed.read_on(&path).unwrap(), 0);
        assert_eq!(followed.found().0.len(), 2);

        append(&path, ": 1}");
        assert_eq!(followed.read_on(&path).unwrap(), 0);
        assert_eq!(followed.found().0.len(), 3);
        assert_eq!(followed.whole.0.len(), 2);

        // It wasn't the whole line after all.
        append(&path, "}\n");
        assert_eq!(followed.read_on(&path).unwrap(), 13);
        assert_eq!(followed.found().0, [(0, false), (3, false), (6, true)]);
    }

    #[test]
    fn read_on_starts_again_if_the_file_is_shorter_or_differs_before_the_place() {
        for text in ["{}\n", "{}\n[]\n", "{}\n[]\n{}\n"] {
            let tree = tempfile::tempdir().unwrap();
            let (path, mut followed) = followed(&tree);
            testing::wait_for_tick();
            testing::write(&path, text);

            assert_eq!(followed.read_on(&path).unwrap(), text.len() as u64);

            let mut fresh = Followed::default();
            fresh.read_on(&path).unwrap();
            assert_eq!(followed, fresh);
        }
    }

    #[cfg(unix)]
    #[test]
    fn read_on_starts_again_if_its_another_file_with_the_same_text() {
        let tree = tempfile::tempdir().unwrap();
        let (path, mut followed) = followed(&tree);
        let other = testing::write(&tree.path().join("other"), "{}\n{}\n");
        std::fs::rename(other, &path).unwrap();

        assert_eq!(followed.read_on(&path).unwrap(), 6);
        assert_eq!(followed.found().0.len(), 2);
    }

    #[test]
    fn read_on_fails_if_the_file_is_gone_and_starts_again_once_its_back() {
        let tree = tempfile::tempdir().unwrap();
        let (path, mut followed) = followed(&tree);
        let moved = tree.path().join("moved");
        std::fs::rename(&path, &moved).unwrap();

        assert_eq!(followed.read_on(&path).unwrap_err().path, path);
        assert_eq!(followed, Followed::default());

        std::fs::rename(&moved, &path).unwrap();
        assert_eq!(followed.read_on(&path).unwrap(), 6);
    }

    #[test]
    fn read_on_fails_if_the_file_is_changed_while_its_read() {
        // A line is overwritten with one of its length, one is removed, and all but one are.
        for text in ["[]\n{}\n{}\n", "{}\n{}\n", "{}\n"] {
            let tree = tempfile::tempdir().unwrap();
            let path = testing::write(&tree.path().join("a1.jsonl"), "{}\n{}\n{}\n");
            let mut followed: Followed<Places> = Followed::default();

            let changed = path.clone();
            MEANWHILE.set(Some(Box::new(move || {
                testing::write(&changed, text);
            })));

            assert_eq!(followed.read_on(&path).unwrap_err().path, path);
            assert_eq!(followed.read_on(&path).unwrap(), text.len() as u64);

            let mut fresh = Followed::default();
            fresh.read_on(&path).unwrap();
            assert_eq!(followed, fresh);
        }
    }

    #[test]
    fn read_on_takes_what_an_append_leaves_as_it_was() {
        let tree = tempfile::tempdir().unwrap();
        let path = testing::write(&tree.path().join("a1.jsonl"), "{}\n{}\n");
        let mut followed: Followed<Places> = Followed::default();

        let grown = path.clone();
        MEANWHILE.set(Some(Box::new(move || append(&grown, "{\n"))));

        followed.read_on(&path).unwrap();
        followed.read_on(&path).unwrap();

        assert_eq!(followed.found().0, [(0, false), (3, false), (6, true)]);
    }

    #[cfg(unix)]
    #[test]
    fn is_done_only_while_nothing_about_the_file_changes() {
        let tree = tempfile::tempdir().unwrap();
        let (path, mut followed) = followed(&tree);
        let is_done = |followed: &Followed<Places>| followed.is_done(&path.metadata().unwrap());
        assert!(is_done(&followed));

        // The same length, so only the time tells.
        testing::wait_for_tick();
        testing::write(&path, "{}\n[]\n");
        assert!(!is_done(&followed));

        followed.read_on(&path).unwrap();
        assert!(is_done(&followed));
        assert!(followed.found().0[1].1);

        append(&path, "{}");
        followed.read_on(&path).unwrap();
        assert!(!is_done(&followed));
    }

    #[cfg(unix)]
    #[test]
    fn read_on_fails_once_the_file_cant_be_read() {
        let tree = tempfile::tempdir().unwrap();
        let (path, mut followed) = followed(&tree);

        testing::wait_for_tick();

        if let Some(_locked) = testing::Locked::new(&path) {
            assert_eq!(followed.read_on(&path).unwrap_err().path, path);
        }
    }

    #[test]
    fn check_compares_every_piece() {
        let tree = tempfile::tempdir().unwrap();
        let path = testing::write(&tree.path().join("a1.jsonl"), "0123456789");
        let file = File::open(path).unwrap();
        let holds = |texts: [&str; 2]| {
            let pieces = texts.map(|text| (text.len(), digest::of(text.as_bytes())));

            check(&file, 2, &pieces).is_ok()
        };

        assert!(holds(["234", "56789"]));
        assert!(holds(["234", ""]));
        assert!(!holds(["235", "56789"]));
        assert!(!holds(["234", "56799"]));
        assert!(!holds(["234", "567890"]));
    }

    #[test]
    fn digest_before_covers_the_last_bytes_alone() {
        let tree = tempfile::tempdir().unwrap();
        let tail = "b".repeat(4096);
        let path = testing::write(&tree.path().join("a1.jsonl"), &format!("a{tail}c"));
        let file = File::open(path).unwrap();

        assert_eq!(
            digest_before(&file, 4097).unwrap(),
            digest::of(tail.as_bytes())
        );
        assert_eq!(digest_before(&file, 1).unwrap(), digest::of(b"a"));
        assert_eq!(digest_before(&file, 0).unwrap(), digest::of(b""));
    }

    #[test]
    fn read_on_takes_the_last_line_again_after_a_load() {
        let tree = tempfile::tempdir().unwrap();
        let (path, mut followed) = followed(&tree);
        append(&path, "{}");
        followed.read_on(&path).unwrap();
        assert!(followed.ahead.is_some());

        let saved = postcard::to_extend(&followed, Vec::new()).unwrap();
        let mut loaded: Followed<Places> = postcard::from_bytes(&saved).unwrap();

        assert_eq!(loaded.found().0.len(), 2);
        assert_eq!(loaded.read_on(&path).unwrap(), 0);
        assert_eq!(loaded, followed);
    }
}
