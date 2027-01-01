//! A condensed view of a session's transcripts, for a model that summarizes them: what was said
//! in the main thread, what the tools were given, and the start of what they gave. What a
//! rewind undid is left out, and a message that comes twice is read once.

pub mod message;

use chrono::DateTime;
use chrono::Utc;

use crate::files::Unreadable;
use crate::history::History;
use crate::history::UnknownMessage;
use crate::history::Unread;
use crate::history::files::Files;
use crate::id::Id;
use crate::index::again;
use crate::index::message::MessageId;
use crate::turns::message::Printed;

/// Which messages to read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Request {
    /// The last message that was read. Without it or a `since`, only the current transcript is
    /// read, from its start.
    pub after: Option<MessageId>,

    /// Only messages from this time on. One from an unknown time isn't.
    pub since: Option<DateTime<Utc>>,

    /// Only messages from before this time, or from an unknown one.
    pub until: Option<DateTime<Utc>>,

    /// How many characters may be printed, newlines included.
    pub max_chars: Option<usize>,
}

impl Request {
    /// Whether a message from this time is to be read.
    fn takes(&self, time: Option<DateTime<Utc>>) -> bool {
        let is_late_enough = self
            .since
            .is_none_or(|since| time.is_some_and(|time| time >= since));
        let is_early_enough = self
            .until
            .is_none_or(|until| time.is_none_or(|time| time < until));

        is_late_enough && is_early_enough
    }
}

/// A printed message that has a time.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stamp {
    /// The time as the transcript gives it, and as it's printed.
    pub time: String,

    /// The ID of the transcript that the message is in.
    pub transcript: String,

    pub message: MessageId,
}

/// What was read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Turns {
    /// What's printed, each text with a newline after it. A text can have several lines.
    pub texts: Vec<String>,

    /// The printed messages that have a time, in order.
    pub stamps: Vec<Stamp>,

    /// The last message that was read, to go on after the next time. `None` if none ever was.
    pub cursor: Option<MessageId>,

    /// Whether the limit left some to be read.
    pub more: bool,
}

/// What's kept of what's read, up to the limit.
#[derive(Default)]
struct Window {
    max_chars: Option<usize>,
    turns: Turns,

    /// How many characters the texts take.
    chars: usize,

    /// The ID of the transcript that the last text is from.
    transcript: Option<Id>,

    /// How many texts and stamps there were after the last end of a turn, and its message.
    turn_end: Option<(usize, usize, MessageId)>,
}

impl Window {
    /// Takes in a message, or if it doesn't fit, ends the window after the last turn that's
    /// whole, or else before the message. The first one that prints anything always fits. Gives
    /// whether it did.
    fn add(&mut self, unread: Unread<'_>, id: &MessageId, printed: Printed) -> bool {
        let transcript = unread.index.id();
        let is_printed = !printed.texts.is_empty();
        let is_first = is_printed && self.transcript.as_ref() != Some(transcript);

        let header = is_first.then(|| format!("--- transcript {transcript} ---"));
        let texts: Vec<String> = header.into_iter().chain(printed.texts).collect();
        let size = message::size(&texts);

        let fits = self.turns.texts.is_empty()
            || self.max_chars.is_none_or(|most| self.chars + size <= most);

        if fits {
            self.chars += size;
            self.turns.texts.extend(texts);
            self.turns.cursor = Some(id.clone());

            if is_printed {
                self.transcript = Some(transcript.clone());
                self.turns.stamps.extend(printed.time.map(|time| Stamp {
                    time,
                    transcript: transcript.to_string(),
                    message: id.clone(),
                }));
            }

            if unread.message.is_final_reply {
                let (texts, stamps) = (self.turns.texts.len(), self.turns.stamps.len());

                self.turn_end = Some((texts, stamps, id.clone()));
            }
        } else {
            self.turns.more = true;

            if let Some((texts, stamps, id)) = self.turn_end.take() {
                self.turns.texts.truncate(texts);
                self.turns.stamps.truncate(stamps);
                self.turns.cursor = Some(id);
            }
        }

        fits
    }
}

/// When a message was written, or if it doesn't say, the last one before it in its transcript
/// that does.
fn written(unread: Unread<'_>) -> Option<DateTime<Utc>> {
    let messages = &unread.index.contents().messages;
    let number = messages.partition_point(|message| message.place <= unread.message.place);

    messages[..number]
        .iter()
        .rev()
        .find_map(|message| message.time)
}

/// Why a session's turns can't be read.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error(transparent)]
    UnknownMessage(#[from] UnknownMessage),

    #[error(transparent)]
    Unreadable(#[from] Unreadable),
}

/// Reads the messages that are asked for. Each is filtered by its own time, since a session's
/// transcripts aren't always in the order of their times.
pub fn read(history: &History<'_>, request: &Request) -> Result<Turns, ReadError> {
    let is_bounded = request.after.is_some() || request.since.is_some();
    let current = (!is_bounded).then(|| history.current());
    let history = current.as_ref().unwrap_or(history);

    let agent_calls = history.agent_calls();
    let mut files = Files::default();
    let mut window = Window {
        max_chars: request.max_chars,
        ..Window::default()
    };

    let unread = history.unread(request.after.as_ref())?;

    for unread in unread
        .into_iter()
        .filter(|unread| request.takes(written(*unread)))
    {
        let printed = files.read(unread.index, |file| {
            again::entry(file, unread.message.place, |entry| {
                Some(Printed::of(entry, &agent_calls))
            })
        })?;

        let fits = unread
            .message
            .id
            .as_ref()
            .is_none_or(|id| window.add(unread, id, printed));

        if !fits {
            break;
        }
    }

    let mut turns = window.turns;
    turns.cursor = turns.cursor.or_else(|| request.after.clone());

    Ok(turns)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;
    use crate::testing::Session;
    use crate::time;

    /// A prompt that says its ID, written at noon on this day of December.
    fn prompt(id: &str, day: u32) -> String {
        testing::message("user", id, day, &format!(r#""content": "This is {id}.""#))
    }

    /// A reply that ends its turn.
    fn reply(id: &str, day: u32) -> String {
        let message =
            r#""stop_reason": "end_turn", "content": [{"type": "text", "text": "Done."}]"#;

        testing::message("assistant", id, day, message)
    }

    fn noon(day: u32) -> DateTime<Utc> {
        time::parse_as_utc(&format!("2026-12-{day:02}T12:00:00Z")).unwrap()
    }

    fn turns(session: &Session, request: &Request) -> Turns {
        read(&session.history(), request).unwrap()
    }

    fn after(id: &str) -> Request {
        Request {
            after: Some(MessageId::of(id)),
            ..Request::default()
        }
    }

    /// The printed messages' IDs, by their stamps.
    fn stamped(turns: &Turns) -> Vec<String> {
        turns
            .stamps
            .iter()
            .map(|stamp| format!("{} {}", stamp.transcript, stamp.message))
            .collect()
    }

    /// Two turns, and then a prompt.
    fn two_turns() -> Vec<String> {
        vec![
            prompt("m1", 1),
            reply("m2", 1),
            prompt("m3", 2),
            reply("m4", 2),
            prompt("m5", 3),
        ]
    }

    #[test]
    fn read_takes_the_current_transcript_or_what_follows_a_message() {
        let session = Session::new(&[&[prompt("m1", 1), prompt("m2", 1)], &[prompt("m3", 1)]]);

        let current = turns(&session, &Request::default());
        assert_eq!(stamped(&current), ["t2 m3"]);
        assert_eq!(current.texts[0], "--- transcript t2 ---");

        let rest = turns(&session, &after("m1"));
        assert_eq!(stamped(&rest), ["t1 m2", "t2 m3"]);
        assert_eq!(rest.texts[0], "--- transcript t1 ---");
        assert_eq!(rest.texts[2], "--- transcript t2 ---");
        assert_eq!(rest.cursor, Some(MessageId::of("m3")));
        assert!(!rest.more);

        assert_eq!(
            turns(&session, &after("m3")),
            Turns {
                cursor: Some(MessageId::of("m3")),
                ..Turns::default()
            }
        );
        assert!(matches!(
            read(&session.history(), &after("m9")),
            Err(ReadError::UnknownMessage(_))
        ));
    }

    #[test]
    fn read_moves_the_cursor_past_what_prints_nothing() {
        let note = r#"{"type": "system", "uuid": "m2"}"#.to_owned();
        let session = Session::new(&[&[prompt("m1", 1), note]]);
        let turns = turns(&session, &Request::default());

        assert_eq!(stamped(&turns), ["t1 m1"]);
        assert_eq!(turns.cursor, Some(MessageId::of("m2")));
    }

    #[test]
    fn read_keeps_each_message_by_its_time_or_else_the_one_before_it() {
        let timeless = |id| prompt(id, 1).replace("timestamp", "written");
        let session = Session::new(&[
            &[prompt("m1", 3)],
            &[
                timeless("m2"),
                prompt("m3", 1),
                prompt("m4", 2),
                timeless("m5"),
                prompt("m6", 4),
            ],
        ]);

        let printed = |since, until| {
            let request = Request {
                since,
                until,
                ..Request::default()
            };
            let texts = turns(&session, &request).texts.concat();

            (1..=6)
                .filter(|number| texts.contains(&format!("m{number}")))
                .collect::<Vec<_>>()
        };

        assert_eq!(printed(Some(noon(2)), None), [1, 4, 5, 6]);
        assert_eq!(printed(Some(noon(2)), Some(noon(4))), [1, 4, 5]);
        assert_eq!(printed(None, Some(noon(2))), [2, 3]);
    }

    #[test]
    fn read_ends_at_the_last_turn_that_fits_or_else_the_last_message() {
        let session = Session::new(&[&two_turns()]);
        let whole = turns(&session, &Request::default());

        // How many messages are printed with this many characters, where it ends, and whether
        // there's more.
        let limited = |max_chars: usize| {
            let request = Request {
                max_chars: Some(max_chars),
                ..Request::default()
            };
            let turns = turns(&session, &request);

            assert!(turns.texts.len() == 2 || message::size(&turns.texts) <= max_chars);
            assert_eq!(turns.texts.len(), turns.stamps.len() + 1);

            (
                turns.stamps.len(),
                turns.cursor.unwrap().to_string(),
                turns.more,
            )
        };

        let up_to = |count: usize| message::size(&whole.texts[..=count]);

        assert_eq!(limited(up_to(5)), (5, "m5".to_owned(), false));
        assert_eq!(limited(up_to(5) - 1), (4, "m4".to_owned(), true));
        assert_eq!(limited(up_to(4) - 1), (2, "m2".to_owned(), true));
        assert_eq!(limited(up_to(2) - 1), (1, "m1".to_owned(), true));
        assert_eq!(limited(1), (1, "m1".to_owned(), true));
    }

    #[test]
    fn read_goes_through_all_of_it_piece_by_piece() {
        let lines = two_turns();
        let session = Session::new(&[&lines[..3], &lines[1..]]);
        let start = Request {
            since: Some(noon(1)),
            ..Request::default()
        };
        let whole = turns(&session, &start);

        for max_chars in 1..message::size(&whole.texts) {
            let mut request = Request {
                max_chars: Some(max_chars),
                ..start.clone()
            };
            let mut stamps = Vec::new();

            loop {
                let piece = turns(&session, &request);
                stamps.extend(piece.stamps);
                request = Request {
                    after: piece.cursor,
                    since: None,
                    ..request
                };

                if !piece.more {
                    break;
                }
            }

            assert_eq!(stamps, whole.stamps, "{max_chars}");
        }
    }

    #[test]
    fn read_fails_if_the_transcript_isnt_the_one_that_was_read() {
        let session = Session::new(&[&two_turns()]);
        let path = session.indexes[0].path().unwrap();
        testing::write(path, "{}\n");

        assert!(matches!(
            read(&session.history(), &Request::default()),
            Err(ReadError::Unreadable(error)) if error.path == path
        ));
    }
}
