//! The stopped replies of a transcript, and the lines that could be hiding one.

use std::borrow::Cow;
use std::fs::File;
use std::io;

use serde::Deserialize;
use serde::Serialize;

use crate::index::follow::Findings;
use crate::index::message::MessageId;
use crate::line::Entry;
use crate::line::Line;

/// A reply that the model's safeguards stopped, or a line that could be hiding one.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Stop {
    /// The reply's ID. `None` for a line that can't be read, and for a reply without an ID:
    /// only its place can name either.
    pub id: Option<MessageId>,

    /// The byte where its line starts.
    pub place: u64,

    /// When it was, as the transcript writes it, if that's a time. It's never known of a line
    /// that can't be read.
    pub time: Option<String>,

    /// Without an ID, when the messages with a time were written that come last before it and
    /// first after it, so that it's from between the two.
    pub after: Option<String>,
    pub before: Option<String>,
}

impl Stop {
    /// The earliest that it can be from, as far as that's known.
    pub fn earliest(&self) -> Option<&str> {
        self.time.as_deref().or(self.after.as_deref())
    }
}

/// A transcript's stops. It's all that's kept of a subagent's transcript.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Stops {
    /// Each of them, in order, one given twice included.
    pub stops: Vec<Stop>,

    /// When the last message with a time was written, as the transcript writes it.
    last_time: Option<String>,

    /// Which of them no message with a time has followed yet.
    waiting: Vec<usize>,
}

impl Stops {
    /// A stop without an ID or a time that follows these, on the line at byte `place`.
    pub fn nameless(&self, place: u64) -> Stop {
        Stop {
            id: None,
            place,
            time: None,
            after: self.last_time.clone(),
            before: None,
        }
    }

    fn note_nameless(&mut self, place: u64, time: Option<String>) {
        if time.is_none() {
            self.waiting.push(self.stops.len());
        }

        let stop = self.nameless(place);
        self.stops.push(Stop { time, ..stop });
    }

    fn note_entry(&mut self, place: u64, entry: &Entry<'_>) {
        let id = MessageId::of_entry(entry);
        let time = entry.time().and(entry.timestamp()).map(Cow::into_owned);

        if id.is_some() && time.is_some() {
            for waiting in self.waiting.drain(..) {
                self.stops[waiting].before.clone_from(&time);
            }
        }

        if entry.is_stopped_reply() {
            match &id {
                Some(id) => self.stops.push(Stop {
                    id: Some(id.clone()),
                    place,
                    time: time.clone(),
                    after: None,
                    before: None,
                }),
                None => self.note_nameless(place, time.clone()),
            }
        }

        if id.is_some() {
            self.last_time = time.or(self.last_time.take());
        }
    }
}

impl Findings for Stops {
    fn note(&mut self, place: u64, line: &Line<'_>, _: &File) -> io::Result<()> {
        match line {
            Line::Entry(entry) | Line::Unfinished(Some(entry)) => self.note_entry(place, entry),
            Line::Broken => self.note_nameless(place, None),
            Line::Blank | Line::Unfinished(None) => {}
        }

        Ok(())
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
            after: None,
            before: None,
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
    fn note_keeps_no_time_that_isnt_one() {
        let refusal = r#"{"type": "assistant", "uuid": "m1", "timestamp": "once the key is in", "message": {"stop_reason": "refusal"}}"#;

        assert_eq!(stops(&[refusal]), [stop(Some("m1"), 0, None)]);
    }

    #[test]
    fn note_says_between_which_messages_a_line_is_that_cant_be_read() {
        let message = |id: &str, time: &str| {
            format!(r#"{{"uuid": "{id}", "timestamp": "2026-12-01T{time}:00Z"}}"#)
        };
        let (first, last) = (message("m1", "12:00"), message("m3", "13:00"));
        let timeless = r#"{"uuid": "m2", "timestamp": "soon"}"#;
        let refusal = r#""type": "assistant", "message": {"stop_reason": "refusal"}"#;
        let nameless = format!("{{{refusal}}}");
        let timed = format!(r#"{{{refusal}, "timestamp": "2026-12-01T12:09:00Z"}}"#);
        let named = format!(r#"{{{refusal}, "uuid": "m4"}}"#);
        let broken = r#"{"uuid": "m3"#;

        let found: Vec<[Option<String>; 3]> = stops(&[
            broken, &first, timeless, broken, &nameless, &timed, &named, &last, broken,
        ])
        .into_iter()
        .filter(|stop| stop.id.is_none())
        .map(|stop| [stop.time, stop.after, stop.before])
        .collect();

        let at = |time: &str| Some(format!("2026-12-01T{time}:00Z"));

        assert_eq!(
            found,
            [
                [None, None, at("12:00")],
                [None, at("12:00"), at("13:00")],
                [None, at("12:00"), at("13:00")],
                [at("12:09"), at("12:00"), None],
                [None, at("13:00"), None],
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
