//! Reads lines of a session's transcripts again, for what their indexes don't hold.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fs::File;
use std::io;
use std::path::Path;

use crate::files::Unreadable;
use crate::index::Index;

/// The transcripts that were opened to read a few of their lines again, by path.
#[derive(Default)]
pub struct Files<'a>(BTreeMap<&'a Path, File>);

impl<'a> Files<'a> {
    /// What `read` gives for the transcript with this index.
    pub fn read<T>(
        &mut self,
        index: &'a Index,
        read: impl FnOnce(&File) -> io::Result<T>,
    ) -> Result<T, Unreadable> {
        let path = index.path().unwrap_or(Path::new(""));

        let file = match self.0.entry(path) {
            Entry::Occupied(entry) => Ok(entry.into_mut()),
            Entry::Vacant(entry) => File::open(path).map(|file| entry.insert(file)),
        };

        file.and_then(|file| read(file))
            .map_err(|error| Unreadable {
                path: path.to_path_buf(),
                error,
            })
    }
}
