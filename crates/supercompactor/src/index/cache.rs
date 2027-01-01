//! Keeps indexes in files, so that the next command doesn't read a whole transcript again. It's
//! only a cache: whatever is wrong with a file, or with the directory, costs one full read.

use std::ffi::OsStr;
use std::fs::DirBuilder;
use std::fs::File;
use std::io;
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::environment::Environment;
use crate::files::Unreadable;
use crate::id::Id;
use crate::index::Index;
use crate::index::digest;
use crate::projects::Transcript;

/// A digest of this crate's sources, from its build script. Any change can be one to the files'
/// format, or to what a transcript's lines mean, such as what counts as a stopped reply.
const VERSION: &str = env!("SOURCES");

/// How long another version's directory is kept after it last wrote to it.
const KEPT_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// How many bytes are read past what a file holds before it's written again.
const SAVED_EVERY: u64 = 1 << 20;

/// How many files this process has started to write, which tells their names apart.
static WRITTEN: AtomicU64 = AtomicU64::new(0);

/// Creates a directory that only its owner can use, and those above it.
fn create_directory(directory: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);

    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);

    builder.create(directory)
}

/// Whether this is the name of a version's directory.
fn is_version(name: &OsStr) -> bool {
    let is_hex = |name: &str| name.bytes().all(|byte| byte.is_ascii_hexdigit());

    name.len() == VERSION.len() && name.to_str().is_some_and(is_hex)
}

/// Removes the directories in this one of versions that seem to be gone. One that can't be
/// removed stays.
fn remove_old_versions(directory: &Path) {
    let directories = directory.read_dir().into_iter().flatten().flatten();

    for directory in directories.filter(|entry| is_version(&entry.file_name())) {
        let written = directory
            .metadata()
            .and_then(|metadata| metadata.modified());
        let age = written.ok().and_then(|written| written.elapsed().ok());

        if age.is_some_and(|age| age > KEPT_FOR) {
            let _ = std::fs::remove_dir_all(directory.path());
        }
    }
}

/// Writes a new file that only its owner can read.
fn create(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut options = File::options();
    options.write(true).create_new(true);

    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);

    options.open(path)?.write_all(contents)
}

/// Puts a file at `path` in one step, so that no one reads half of it.
fn replace(path: &Path, contents: &[u8]) -> io::Result<()> {
    let number = WRITTEN.fetch_add(1, Ordering::Relaxed);
    let temporary = path.with_extension(format!("{}-{number}.tmp", std::process::id()));
    let replaced = create(&temporary, contents).and_then(|()| std::fs::rename(&temporary, path));

    if replaced.is_err() {
        // The first failure is the one that matters, and there may be no file to remove.
        let _ = std::fs::remove_file(&temporary);
    }

    replaced
}

/// The directory where indexes are kept, in one of its own for each version, or `None` if
/// they're kept nowhere. Older versions' are removed from it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cache(pub Option<PathBuf>);

impl Cache {
    /// Where they are by default: in `$XDG_CACHE_HOME`, or else in `~/.cache`.
    pub fn of(environment: &Environment) -> Self {
        let directory = environment
            .path("XDG_CACHE_HOME")
            .or_else(|| Some(environment.home().ok()?.join(".cache")));

        Self(directory.map(|directory| directory.join("supercompactor")))
    }

    /// The file that holds the index of the transcript with this ID.
    fn file(&self, id: &Id) -> Option<PathBuf> {
        let directory = self.0.as_ref()?;

        Some(directory.join(VERSION).join(format!("{id}.index")))
    }

    /// The index of a transcript as it was saved, or `None` if it wasn't, or if anything about
    /// its file is wrong.
    fn load(&self, id: &Id) -> Option<Index> {
        let contents = std::fs::read(self.file(id)?).ok()?;
        let (digest, rest) = contents.split_first_chunk()?;
        let is_whole = digest::of(rest) == u64::from_le_bytes(*digest);

        Index::from_bytes(id, is_whole.then_some(rest)?)
    }

    /// Writes an index to its file, and removes what older versions left.
    fn write(&self, directory: &Path, index: &Index) -> Option<()> {
        create_directory(&directory.join(VERSION)).ok()?;

        let rest = index.to_bytes().ok()?;
        let contents = [digest::of(&rest).to_le_bytes().as_slice(), &rest].concat();

        replace(&self.file(&index.id)?, &contents).ok()?;
        remove_old_versions(directory);

        Some(())
    }

    /// Saves an index, if more was read than its file holds. If that fails, it's tried again
    /// once as much has been read as for any other time.
    pub fn save(&self, index: &mut Index) {
        if index.unsaved > 0
            && let Some(directory) = &self.0
        {
            // Nothing depends on it, so a failure isn't one for the caller.
            let _ = self.write(directory, index);

            index.unsaved = 0;
        }
    }

    /// Brings an index up to date with its transcript as it's found now, and saves it if
    /// enough was read since it last was.
    pub fn update(&self, index: Index, transcript: &Transcript) -> Result<Index, Unreadable> {
        let mut index = index.update(transcript)?;

        if index.unsaved >= SAVED_EVERY {
            self.save(&mut index);
        }

        Ok(index)
    }

    /// The index of a transcript, up to date.
    pub fn open(&self, transcript: &Transcript) -> Result<Index, Unreadable> {
        let index = self
            .load(&transcript.id)
            .unwrap_or_else(|| Index::new(&transcript.id));

        self.update(index, transcript)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::SystemTime;

    use crate::environment::System;
    use crate::testing;
    use crate::testing::Random;

    fn transcript(path: PathBuf) -> Transcript {
        Transcript {
            id: Id::parse("a1").unwrap(),
            path: Some(path),
            subagents: Vec::new(),
        }
    }

    /// A transcript with a subagent's, and a cache that holds its index and nothing else.
    fn saved(tree: &Path) -> (Transcript, Cache) {
        let cache = Cache(Some(tree.join("cache")));
        let path = testing::write(&tree.join("a1.jsonl"), &testing::story(3, 12));
        let subagent = testing::write(&tree.join("agent-b2.jsonl"), &testing::story(4, 3));

        let transcript = Transcript {
            subagents: vec![subagent],
            ..transcript(path)
        };

        let mut index = cache.open(&transcript).unwrap();
        cache.save(&mut index);

        (transcript, cache)
    }

    /// The names of the files in a cache, sorted.
    fn names(cache: &Cache) -> Vec<String> {
        let mut names: Vec<String> = cache
            .0
            .as_ref()
            .unwrap()
            .join(VERSION)
            .read_dir()
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();

        names
    }

    /// A text of this many bytes that an entry and its newline make up.
    fn line(length: usize) -> String {
        format!("{{\"text\": \"{}\"}}\n", "a".repeat(length - 13))
    }

    /// A file that's written a piece at a time.
    struct Growing {
        path: PathBuf,

        /// What's still to be written.
        rest: Vec<u8>,
    }

    impl Growing {
        /// Writes some more of it: up to any byte, and mostly not many.
        fn grow(&mut self, random: &mut Random) {
            let most = self.rest.len().min(random.pick(&[3, 40, 400, 4000]));
            let piece: Vec<u8> = self.rest.drain(..random.below(most + 1)).collect();

            let mut file = File::options()
                .append(true)
                .create(true)
                .open(&self.path)
                .unwrap();
            file.write_all(&piece).unwrap();
        }
    }

    /// What a transcript and its subagents', which appear one by one, hold.
    struct Tree {
        directory: tempfile::TempDir,
        files: Vec<Growing>,

        /// How many of the files are there.
        shown: usize,
    }

    impl Tree {
        fn new(seed: u64) -> Self {
            let directory = tempfile::tempdir().unwrap();

            let files = ["a1.jsonl", "agent-b2.jsonl", "agent-c3.jsonl"]
                .iter()
                .zip(seed * 3..)
                .map(|(name, seed)| Growing {
                    path: directory.path().join(name),
                    rest: testing::story(seed, 30).into_bytes(),
                })
                .collect();

            testing::write(&directory.path().join("a1.jsonl"), "");

            Self {
                directory,
                files,
                shown: 1,
            }
        }

        /// Whether all of it is written.
        fn is_done(&self) -> bool {
            self.files.iter().all(|file| file.rest.is_empty())
        }

        fn grow(&mut self, random: &mut Random) {
            if random.below(20) == 0 {
                self.shown = self.files.len().min(self.shown + 1);
            }

            let number = random.below(self.shown);
            self.files[number].grow(random);
        }

        /// The transcript as it's found now.
        fn transcript(&self) -> Transcript {
            let mut paths = self
                .files
                .iter()
                .map(|file| file.path.clone())
                .filter(|path| path.exists());

            Transcript {
                id: Id::parse("a1").unwrap(),
                path: paths.next(),
                subagents: paths.collect(),
            }
        }

        fn cache(&self) -> Cache {
            Cache(Some(self.directory.path().join("cache")))
        }
    }

    /// Checks that an index says what reading the whole transcript does.
    fn check(index: &Index, transcript: &Transcript) {
        let whole = Cache(None).open(transcript).unwrap();

        assert_eq!(
            *index,
            Index {
                unsaved: index.unsaved,
                ..whole
            }
        );
    }

    #[test]
    fn of_follows_the_cache_directory() {
        let environment = |home: Option<&str>, variable| Environment {
            system: System::Other,
            home: home.map(PathBuf::from),
            variable,
        };
        let set = |name: &str| (name == "XDG_CACHE_HOME").then(|| "/srv/cache".into());

        assert_eq!(
            Cache::of(&environment(None, set)),
            Cache(Some("/srv/cache/supercompactor".into()))
        );
        assert_eq!(
            Cache::of(&environment(Some("/home/ada"), |_| None)),
            Cache(Some("/home/ada/.cache/supercompactor".into()))
        );
        assert_eq!(Cache::of(&environment(None, |_| None)), Cache(None));
    }

    #[test]
    fn open_goes_on_from_what_was_saved() {
        let tree = tempfile::tempdir().unwrap();
        let (transcript, cache) = saved(tree.path());
        let index = cache.open(&transcript).unwrap();

        assert_eq!(names(&cache), ["a1.index"]);
        assert_eq!(index.unsaved, 0);
        check(&index, &transcript);
    }

    #[test]
    fn open_reads_it_all_again_whatever_is_wrong_with_the_file() {
        let tree = tempfile::tempdir().unwrap();
        let (transcript, cache) = saved(tree.path());
        let file = cache.file(&transcript.id).unwrap();
        let contents = std::fs::read(&file).unwrap();
        let fresh = Cache(None).open(&transcript).unwrap();

        let is_ignored = |damaged: &[u8]| {
            std::fs::write(&file, damaged).unwrap();

            cache.load(&transcript.id).is_none()
        };

        for index in 0..contents.len() {
            let mut changed = contents.clone();
            changed[index] ^= 1 << (index % 8);

            assert!(is_ignored(&contents[..index]), "cut at {index}");
            assert!(is_ignored(&changed), "changed at {index}");
        }

        assert!(is_ignored(&[contents.as_slice(), b"\0"].concat()));
        assert!(is_ignored(&[0; 64]));
        assert_eq!(cache.open(&transcript).unwrap(), fresh);
    }

    #[test]
    fn update_saves_once_enough_was_read() {
        let tree = tempfile::tempdir().unwrap();
        let cache = Cache(Some(tree.path().join("cache")));
        let half = line(1 << 19);
        let path = testing::write(&tree.path().join("a1.jsonl"), &half);
        let transcript = transcript(path.clone());

        let index = cache.open(&transcript).unwrap();
        assert_eq!(cache.load(&transcript.id), None);

        testing::write(&path, &half.repeat(2));
        let index = cache.update(index, &transcript).unwrap();
        assert!(cache.load(&transcript.id).is_some());

        // What's read from now on counts anew.
        assert_eq!(index.unsaved, 0);
    }

    #[test]
    fn save_writes_nothing_if_nothing_was_read_since() {
        let tree = tempfile::tempdir().unwrap();
        let (transcript, cache) = saved(tree.path());
        let mut index = cache.open(&transcript).unwrap();
        std::fs::remove_file(cache.file(&transcript.id).unwrap()).unwrap();

        cache.save(&mut index);

        assert!(names(&cache).is_empty());
    }

    #[test]
    fn open_answers_though_nothing_can_be_saved() {
        let tree = tempfile::tempdir().unwrap();
        let path = testing::write(&tree.path().join("a1.jsonl"), &line(1 << 20));
        let transcript = transcript(path);
        let file = testing::write(&tree.path().join("notes.txt"), "");

        // No directory can be made below a file.
        for cache in [Cache(Some(file.join("cache"))), Cache(None)] {
            let mut index = cache.open(&transcript).unwrap();
            cache.save(&mut index);

            assert_eq!(cache.load(&transcript.id), None);
        }
    }

    #[test]
    fn open_fails_if_the_transcript_cant_be_read() {
        let tree = tempfile::tempdir().unwrap();
        let (transcript, cache) = saved(tree.path());

        // Its own, and then its subagent's.
        for path in transcript.subagents.iter().chain(&transcript.path) {
            std::fs::remove_file(path).unwrap();

            assert_eq!(&cache.open(&transcript).unwrap_err().path, path);
        }
    }

    #[cfg(unix)]
    #[test]
    fn save_lets_only_the_owner_read() {
        use std::os::unix::fs::PermissionsExt as _;

        let tree = tempfile::tempdir().unwrap();
        let (transcript, cache) = saved(tree.path());
        let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;

        assert_eq!(mode(&tree.path().join("cache")), 0o700);
        assert_eq!(mode(&cache.file(&transcript.id).unwrap()), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn save_removes_what_a_version_left_that_hasnt_written_for_long() {
        let tree = tempfile::tempdir().unwrap();
        let cache = Cache(Some(tree.path().join("cache")));
        let directory = |name: &str| tree.path().join("cache").join(name);

        // Makes it seem that nothing was written to it for so many days.
        let leave = |name: &str, days: u64| {
            testing::write(&directory(name).join("a1.index"), "");

            let written = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
            let directory = File::open(directory(name)).unwrap();
            directory.set_modified(written).unwrap();
        };

        let (old, recent) = ("0123456789abcdef", "fedcba9876543210");
        let others = ["notes", "cafe", "not-a-version-at"];
        leave(recent, 29);

        for name in others.iter().chain([&old]) {
            leave(name, 31);
        }

        let path = testing::write(&tree.path().join("a1.jsonl"), &line(100));
        let mut index = cache.open(&transcript(path)).unwrap();
        assert!(directory(old).exists());

        cache.save(&mut index);

        assert!(!directory(old).exists());
        assert!(others.iter().all(|name| directory(name).exists()));

        // Its own is never old, and another that is by now goes the next time.
        assert!(directory(recent).exists());
        leave(recent, 31);
        leave(VERSION, 31);
        index.unsaved = 1;
        cache.save(&mut index);

        assert!(!directory(recent).exists());
        assert_eq!(names(&cache), ["a1.index"]);
    }

    #[test]
    fn update_finds_what_one_read_does_wherever_the_pieces_end() {
        for seed in 0..15 {
            let mut random = Random::new(seed);
            let mut tree = Tree::new(seed);
            let cache = tree.cache();
            let mut index = cache.open(&tree.transcript()).unwrap();

            while !tree.is_done() {
                tree.grow(&mut random);

                match random.below(8) {
                    0 => cache.save(&mut index),
                    1 => index = cache.open(&tree.transcript()).unwrap(),
                    _ => index = cache.update(index, &tree.transcript()).unwrap(),
                }

                if random.below(4) == 0 {
                    index = cache.update(index, &tree.transcript()).unwrap();
                    check(&index, &tree.transcript());
                }
            }

            index = cache.update(index, &tree.transcript()).unwrap();
            check(&index, &tree.transcript());
        }
    }
}
