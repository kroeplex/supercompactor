//! When a session's turns ended.

use std::collections::BTreeSet;

use chrono::DateTime;
use chrono::Utc;

use crate::history::History;
use crate::index::message::MessageId;

/// When a session's turns ended, around a message, such as the last one that was read.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Times {
    /// When the latest turn ended, in any of the transcripts, which aren't always in the order
    /// of their times.
    pub last_turn_end: Option<DateTime<Utc>>,

    /// Whether the message was found.
    pub found: bool,

    /// When the message was written, if it was found and that's known.
    pub message: Option<DateTime<Utc>>,

    /// The earliest end of the turns that ended after the message.
    pub oldest_unread: Option<DateTime<Utc>>,
}

impl History<'_> {
    /// When the turns ended that no rewind undid, and which of them come after this message.
    /// Only a final reply tells when its turn ended.
    pub fn times(&self, after: Option<&MessageId>) -> Times {
        let mut times = Times::default();
        let mut seen = BTreeSet::new();

        for message in self.0.iter().flat_map(|part| part.live_messages()) {
            let ended = message
                .time
                .filter(|_| message.is_final_reply)
                .filter(|_| message.id.as_ref().is_some_and(|id| seen.insert(id)));

            if let Some(ended) = ended {
                times.last_turn_end = times.last_turn_end.max(Some(ended));

                if times.found {
                    let oldest = times.oldest_unread.map_or(ended, |time| time.min(ended));
                    times.oldest_unread = Some(oldest);
                }
            }

            if !times.found && after.is_some() && message.id.as_ref() == after {
                times.found = true;
                times.message = message.time;
            }
        }

        times
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;
    use crate::testing::Session;
    use crate::time;

    /// Noon on this day of December.
    fn noon(day: u32) -> Option<DateTime<Utc>> {
        time::parse_as_utc(&format!("2026-12-{day:02}T12:00"))
    }

    fn times(session: &Session, after: &str) -> Times {
        session.history().times(Some(&MessageId::of(after)))
    }

    #[test]
    fn times_tells_the_ends_after_a_message_from_those_before() {
        let session = Session::new(&[&[
            testing::prompt("m1", 1),
            testing::last_reply("m2", 2),
            testing::prompt("m3", 3),
            testing::last_reply("m4", 5),
            testing::last_reply("m5", 4),
        ]]);

        assert_eq!(
            times(&session, "m2"),
            Times {
                last_turn_end: noon(5),
                found: true,
                message: noon(2),
                oldest_unread: noon(4),
            }
        );
        assert_eq!(times(&session, "m5").oldest_unread, None);
    }

    #[test]
    fn times_without_the_message_gives_the_last_end_alone() {
        let session = Session::new(&[&[testing::prompt("m1", 1), testing::last_reply("m2", 2)]]);

        let last = Times {
            last_turn_end: noon(2),
            ..Times::default()
        };

        assert_eq!(session.history().times(None), last);
        assert_eq!(times(&session, "m9"), last);
    }

    #[test]
    fn times_counts_a_copy_once_and_leaves_out_what_was_undone() {
        let session = Session::new(&[
            &[
                testing::last_reply("m1", 1),
                testing::last_reply("m2", 2),
                testing::last_reply("m3", 9),
            ],
            &[
                testing::last_reply("m1", 1),
                testing::last_reply("m2", 2),
                testing::prompt("m4", 3),
            ],
        ]);

        let times = times(&session, "m2");

        assert_eq!(times.last_turn_end, noon(2));
        assert_eq!(times.oldest_unread, None);
    }

    #[test]
    fn times_passes_over_an_end_without_a_time() {
        let timeless = testing::last_reply("m1", 1).replace("2026", "soon");
        let session = Session::new(&[&[timeless, testing::last_reply("m2", 2)]]);

        assert_eq!(
            times(&session, "m1"),
            Times {
                last_turn_end: noon(2),
                found: true,
                message: None,
                oldest_unread: noon(2),
            }
        );
    }
}
