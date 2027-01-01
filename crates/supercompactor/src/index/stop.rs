//! The stopped replies of a transcript, and the lines that could be hiding one.

use std::fs::File;
use std::io;

use crate::index::bytes::Input;
use crate::index::bytes::Stored;
use crate::index::follow::Findings;
use crate::index::message::MessageId;
use crate::line::Entry;
use crate::line::Line;

/// A reply that the model's safeguards stopped, or a line that could be hiding one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stop {
    /// The reply's ID. `None` for a line that can't be read, and for a reply without an ID:
    /// only its place can name either.
    pub id: Option<MessageId>,

    /// The byte where its line starts.
    pub place: u64,

    /// When it was, as the transcript writes it, if that's known. Without an ID, it's when the
    /// last message before it with a time was written.
    pub time: Option<String>,
}

impl Stored for Stop {
    fn store(&self, output: &mut Vec<u8>) {
        self.id.store(output);
        self.place.store(output);
        self.time.store(output);
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        Some(Self {
            id: Stored::load(input)?,
            place: Stored::load(input)?,
            time: Stored::load(input)?,
        })
    }
}

/// A transcript's stops. It's all that's kept of a subagent's transcript.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Stops {
    /// Each of them, in order, one given twice included.
    pub stops: Vec<Stop>,

    /// When the last message with a time was written, as the transcript writes it.
    last_time: Option<String>,
}

impl Stops {
    /// Notes a stop without an ID, on the line at byte `place`.
    fn note_nameless(&mut self, place: u64) {
        self.stops.push(Stop {
            id: None,
            place,
            time: self.last_time.clone(),
        });
    }

    fn note_entry(&mut self, place: u64, entry: &Entry<'_>) {
        let id = MessageId::of_entry(entry);
        let written = || entry.timestamp().map(|time| time.into_owned());

        if entry.is_stopped_reply() {
            match &id {
                Some(id) => self.stops.push(Stop {
                    id: Some(id.clone()),
                    place,
                    time: written(),
                }),
                None => self.note_nameless(place),
            }
        }

        if id.is_some() && entry.time().is_some() {
            self.last_time = written();
        }
    }
}

impl Findings for Stops {
    fn note(&mut self, place: u64, line: &Line<'_>, _: &File) -> io::Result<()> {
        match line {
            Line::Entry(entry) | Line::Unfinished(Some(entry)) => self.note_entry(place, entry),
            Line::Broken => self.note_nameless(place),
            Line::Blank | Line::Unfinished(None) => {}
        }

        Ok(())
    }
}

impl Stored for Stops {
    fn store(&self, output: &mut Vec<u8>) {
        self.stops.store(output);
        self.last_time.store(output);
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        Some(Self {
            stops: Stored::load(input)?,
            last_time: Stored::load(input)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;

    /// The stops on these lines.
    fn stops(lines: &[&str]) -> Vec<Stop> {
        let text = lines.join("\n") + "\n";

        testing::found::<Stops>(&text).stops
    }

    fn stop(id: Option<&str>, place: usize, time: Option<&str>) -> Stop {
        Stop {
            id: id.map(MessageId::of),
            place: place as u64,
            time: time.map(str::to_owned),
        }
    }

    #[test]
    fn note_keeps_a_stopped_replys_id_and_time_as_written() {
        let refusal = r#"{"type": "assistant", "uuid": "m1", "timestamp": "2026-12-01 12:00", "message": {"stop_reason": "refusal"}}"#;
        let note = r#"{"type": "system", "uuid": "m2", "subtype": "model_refusal_fallback"}"#;

        assert_eq!(
            stops(&[refusal, note, refusal]),
            [
                stop(Some("m1"), 0, Some("2026-12-01 12:00")),
                stop(Some("m2"), refusal.len() + 1, None),
                stop(
                    Some("m1"),
                    refusal.len() + note.len() + 2,
                    Some("2026-12-01 12:00")
                ),
            ]
        );
    }

    #[test]
    fn note_gives_what_has_no_id_the_time_of_the_message_before_it() {
        let nameless = r#"{"type": "assistant", "timestamp": "2026-12-01T12:09:00Z", "message": {"stop_reason": "refusal"}}"#;
        let timed = r#"{"uuid": "m1", "timestamp": "2026-12-01T12:00:00Z"}"#;
        let timeless = r#"{"uuid": "m2", "timestamp": "soon"}"#;
        let broken = r#"{"uuid": "m3"#;
        let first = broken.len() + 1;
        let second = first + timed.len() + timeless.len() + 2;

        assert_eq!(
            stops(&[broken, timed, timeless, broken, nameless]),
            [
                stop(None, 0, None),
                stop(None, second, Some("2026-12-01T12:00:00Z")),
                stop(None, second + first, Some("2026-12-01T12:00:00Z")),
            ]
        );
    }

    #[test]
    fn note_passes_over_blank_lines_and_one_still_being_written() {
        assert!(stops(&["", " \r", "{}"]).is_empty());
        assert!(
            testing::found::<Stops>("{}\n{\"type\": \"assis")
                .stops
                .is_empty()
        );
    }
}
