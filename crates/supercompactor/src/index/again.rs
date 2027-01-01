//! Reads a transcript from a place in it: on from where it was read before, or one line again.

use std::fs::File;
use std::io;
use std::io::BufReader;
use std::io::ErrorKind;
use std::io::Read;
use std::io::Seek as _;
use std::io::SeekFrom;

use serde::Deserialize;
use serde::Serialize;

use crate::index::message::MessageId;
use crate::line::Entry;
use crate::line::Line;
use crate::line::Lines;
use crate::line::call::Action;

/// An open file from a place on. Others can read the same file meanwhile, as each read looks
/// for its place first.
pub struct Onward<'a> {
    file: &'a File,
    place: u64,
}

impl<'a> Onward<'a> {
    /// `file` from byte `place` on.
    pub fn new(file: &'a File, place: u64) -> Self {
        Self { file, place }
    }
}

impl Read for Onward<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.file.seek(SeekFrom::Start(self.place))?;
        let length = self.file.read(buffer)?;
        self.place += length as u64;

        Ok(length)
    }
}

/// What `find` finds in the entry on the line that starts at byte `place`. It's an error if
/// that's nothing, since the line was read before: the transcript has changed since.
pub fn entry<T>(
    file: &File,
    place: u64,
    find: impl FnOnce(&Entry<'_>) -> Option<T>,
) -> io::Result<T> {
    let mut lines = Lines::new(BufReader::new(Onward::new(file, place)), place);

    let found = match lines.read()? {
        Some((_, Line::Entry(entry) | Line::Unfinished(Some(entry)))) => find(&entry),
        _ => None,
    };

    found.ok_or_else(|| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("the line at byte {place} isn't the one that was there"),
        )
    })
}

/// What `read` gives for the message with this ID on the line that starts at byte `place`. It's
/// an error if another is there now.
pub fn message<T>(
    file: &File,
    place: u64,
    id: &MessageId,
    read: impl FnOnce(&Entry<'_>) -> T,
) -> io::Result<T> {
    entry(file, place, |entry| {
        let is_same = MessageId::of_entry(entry).as_ref() == Some(id);

        is_same.then(|| read(entry))
    })
}

/// Where a tool call is in a transcript.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CallPlace {
    /// The byte where the line that makes it starts.
    pub line: u64,

    /// How many calls that line makes before it.
    pub number: u32,
}

/// The name of the tool that the call at `place` is of, and what the call does.
pub fn call(file: &File, place: CallPlace) -> io::Result<(String, Action)> {
    entry(file, place.line, |entry| {
        let calls = entry.calls();
        let call = calls.get(usize::try_from(place.number).ok()?)?;

        Some((call.name.clone().into_owned(), call.action()?))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;

    const CALLS: &str = r#"{"type": "assistant", "message": {"content": [
        {"type": "tool_use", "name": "Read"},
        {"type": "text", "text": "And then"},
        {"type": "tool_use", "name": "TaskStop", "input": {"task_id": "b7fe"}}
    ]}}"#;

    /// An open file with this text.
    fn open(tree: &tempfile::TempDir, text: &str) -> File {
        File::open(testing::write(&tree.path().join("a1.jsonl"), text)).unwrap()
    }

    #[test]
    fn onward_keeps_its_own_place() {
        let tree = tempfile::tempdir().unwrap();
        let file = open(&tree, "0123456789");
        let [mut first, mut second] = [1, 5].map(|place| Onward::new(&file, place));
        let mut read = [[0; 2]; 3];

        first.read_exact(&mut read[0]).unwrap();
        second.read_exact(&mut read[1]).unwrap();
        first.read_exact(&mut read[2]).unwrap();

        assert_eq!(read, [*b"12", *b"56", *b"34"]);
    }

    #[test]
    fn call_finds_one_of_a_lines_calls() {
        let tree = tempfile::tempdir().unwrap();
        let line = CALLS.replace('\n', "");

        // Whether its line is finished or not.
        for text in [format!("{{}}\n{line}\n"), format!("{{}}\n{line}")] {
            let place = CallPlace { line: 3, number: 1 };
            let (tool, action) = call(&open(&tree, &text), place).unwrap();

            assert_eq!(tool, "TaskStop");
            assert_eq!(action, Action::Stop("b7fe".to_owned()));
        }
    }

    #[test]
    fn call_fails_once_the_line_is_another() {
        let tree = tempfile::tempdir().unwrap();
        let file = open(&tree, "{}\n{\"type\": \"assistant\"}\n{\"ty");

        for line in [0, 1, 3, 25, 400] {
            let error = call(&file, CallPlace { line, number: 0 }).unwrap_err();

            assert_eq!(error.kind(), ErrorKind::InvalidData);
        }
    }
}
