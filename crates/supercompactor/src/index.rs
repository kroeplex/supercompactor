//! The index of a transcript: what reading it once found, so that it needn't be read again. It
//! takes in the transcripts of its subagents, holds places in them instead of their texts, and
//! is brought up to date by reading only what was added.

pub mod bytes;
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
use crate::index::bytes::Input;
use crate::index::bytes::Stored;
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
    /// knows nothing of a file that isn't found any more. After a failure it's incomplete, and
    /// has to be updated again before it's used.
    pub fn update(&mut self, transcript: &Transcript) -> Result<(), Unreadable> {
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

        Ok(())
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

    /// The stops in its subagents' transcripts, in order, each with the ID of its transcript.
    pub fn subagent_stops(&self) -> impl Iterator<Item = (String, &Stop)> {
        self.subagents.iter().flat_map(|(path, subagent)| {
            let id = path.file_stem().unwrap_or_default().to_string_lossy();
            let stops = subagent.found().stops.iter();

            stops.map(move |stop| (id.clone().into_owned(), stop))
        })
    }

    /// Writes what was read, and not which transcript it is, which whoever loads it knows.
    fn store(&self, output: &mut Vec<u8>) {
        self.own.store(output);

        // A path that isn't UTF-8 is left out, and so read from its start the next time.
        let subagents: Vec<(&str, &Followed<Stops>)> = self
            .subagents
            .iter()
            .filter_map(|(path, subagent)| Some((path.to_str()?, subagent)))
            .collect();

        (subagents.len() as u64).store(output);

        for (path, subagent) in subagents {
            path.to_owned().store(output);
            subagent.store(output);
        }
    }

    fn load(id: &Id, input: &mut Input<'_>) -> Option<Self> {
        let own = Stored::load(input)?;
        let subagents: Vec<(String, Followed<Stops>)> = Stored::load(input)?;

        Some(Self {
            id: id.clone(),
            path: None,
            own,
            subagents: subagents
                .into_iter()
                .map(|(path, subagent)| (path.into(), subagent))
                .collect(),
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
        let mut index = Index::new(&transcript.id);
        index.update(transcript).unwrap();

        index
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

        let mut index = read(&whole);
        index.update(&gone).unwrap();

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

        let mut index = read(&found("old", 1));
        let moved = found("new", 2);
        index.update(&moved).unwrap();

        assert_eq!(index.contents().messages.len(), 1);
        check(index, read(&moved));
    }
}
