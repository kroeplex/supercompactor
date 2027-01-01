//! The index of a transcript: what reading it once found, so that it needn't be read again. It
//! takes in the transcripts of its subagents, holds places in them instead of their texts, and
//! is brought up to date by reading only what was added.

pub mod digest;
pub mod again;
pub mod follow;
pub mod message;
pub mod stop;
pub mod event;
pub mod contents;
pub mod cache;

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

use crate::files::Unreadable;
use crate::id::Id;
use crate::index::contents::Contents;
use crate::index::follow::Followed;
use crate::index::stop::Stop;
use crate::index::stop::Stops;
use crate::projects::Transcript;

/// What a transcript and those of its subagents were found to hold.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Index {
    id: Id,
    path: Option<PathBuf>,
    own: Followed<Contents>,

    /// Each subagent's, by path.
    subagents: BTreeMap<PathBuf, Followed<Stops>>,

    /// How many bytes were read since it was last saved.
    unsaved: u64,
}

impl Index {
    /// An index of the transcript with this ID, of which nothing was read yet.
    pub fn new(id: &Id) -> Self {
        Self {
            id: id.clone(),
            path: None,
            own: Followed::default(),
            subagents: BTreeMap::new(),
            unsaved: 0,
        }
    }

    /// Brings it up to date with the transcript as it's found now, by reading what was added
    /// to it and to its subagents'. What it says after that is what a full read would, so it
    /// knows nothing of a file that isn't found any more.
    pub fn update(mut self, transcript: &Transcript) -> Result<Self, Unreadable> {
        self.id.clone_from(&transcript.id);
        self.path.clone_from(&transcript.path);

        match &transcript.path {
            Some(path) => self.unsaved += self.own.read_on(path)?,
            None => self.own = Followed::default(),
        }

        let mut known = std::mem::take(&mut self.subagents);

        self.subagents = transcript
            .subagents
            .iter()
            .map(|path| (path.clone(), known.remove(path).unwrap_or_default()))
            .collect();

        for (path, subagent) in &mut self.subagents {
            self.unsaved += subagent.read_on(path)?;
        }

        Ok(self)
    }

    /// The transcript's ID.
    pub fn id(&self) -> &Id {
        &self.id
    }

    /// The transcript's path, or `None` if it's gone.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// What the transcript itself holds.
    pub fn contents(&self) -> &Contents {
        self.own.found()
    }

    /// The transcript's last line, if it was cut off in the middle. Once nothing writes to the
    /// transcript any more, it's a line that can't be read, like any other.
    pub fn cut_line(&self) -> Option<Stop> {
        self.own
            .cut()
            .map(|place| self.contents().stops.nameless(place))
    }

    /// The stops in its subagents' transcripts, in order, each with the ID of its transcript.
    pub fn subagent_stops(&self) -> impl Iterator<Item = (String, &Stop)> {
        self.subagents.iter().flat_map(|(path, subagent)| {
            let id = path.file_stem().unwrap_or_default().to_string_lossy();
            let stops = subagent.found().stops.iter();

            stops.map(move |stop| (id.clone().into_owned(), stop))
        })
    }

    /// What was read, as a cache keeps it: not which transcript it is, which whoever loads it
    /// knows. It fails if a path isn't UTF-8.
    fn to_bytes(&self) -> postcard::Result<Vec<u8>> {
        postcard::to_extend(&(&self.own, &self.subagents), Vec::new())
    }

    fn from_bytes(id: &Id, bytes: &[u8]) -> Option<Self> {
        let (own, subagents) = postcard::from_bytes(bytes).ok()?;

        Some(Self {
            id: id.clone(),
            path: None,
            own,
            subagents,
            unsaved: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;

    /// The index of a transcript that's read from its start.
    fn read(transcript: &Transcript) -> Index {
        Index::new(&transcript.id).update(transcript).unwrap()
    }

    /// Checks that two indexes say the same, whatever was saved of them.
    fn check(mut index: Index, mut other: Index) {
        index.unsaved = 0;
        other.unsaved = 0;

        assert_eq!(index, other);
    }

    #[test]
    fn update_keeps_the_subagents_stops_once_the_transcript_is_gone() {
        let tree = tempfile::tempdir().unwrap();
        let file = |name: &str, line: String| testing::write(&tree.path().join(name), &line);
        let path = file("a1.jsonl", testing::stopped_reply("m1", 1));
        let subagent = file("agent-b2.jsonl", testing::stopped_reply("s1", 1));
        let whole = Transcript {
            id: Id::parse("a1").unwrap(),
            path: Some(path),
            subagents: vec![subagent],
        };
        let gone = Transcript {
            path: None,
            ..whole.clone()
        };

        let index = read(&whole).update(&gone).unwrap();

        assert_eq!(index.contents(), &Contents::default());
        assert_eq!(index.subagent_stops().count(), 1);
        check(index, read(&gone));
    }

    #[test]
    fn update_goes_by_the_files_that_are_found_now() {
        let tree = tempfile::tempdir().unwrap();
        let file = |name: &str, line: String| testing::write(&tree.path().join(name), &line);

        let found = |project: &str, number: u32| Transcript {
            id: Id::parse("a1").unwrap(),
            path: Some(file(
                &format!("{project}/a1.jsonl"),
                testing::prompt("m1", number),
            )),
            subagents: vec![file(
                &format!("{project}/agent-b2.jsonl"),
                testing::stopped_reply("s1", number),
            )],
        };

        let index = read(&found("old", 1));
        let moved = found("new", 2);
        let index = index.update(&moved).unwrap();

        assert_eq!(index.contents().messages.len(), 1);
        check(index, read(&moved));
    }

    #[test]
    fn from_bytes_gives_back_all_of_it() {
        for seed in 0..50 {
            let tree = tempfile::tempdir().unwrap();
            let file = |name: &str, seed: u64, length: usize| {
                testing::write(&tree.path().join(name), &testing::story(seed, length))
            };

            let transcript = Transcript {
                id: Id::parse("a1").unwrap(),
                path: Some(file("a1.jsonl", seed, 200)),
                subagents: vec![file("agent-b2.jsonl", seed + 50, 20)],
            };

            let index = read(&transcript);
            let mut loaded = Index::from_bytes(&index.id, &index.to_bytes().unwrap()).unwrap();
            loaded.path.clone_from(&index.path);

            check(loaded, index);
        }
    }
}
