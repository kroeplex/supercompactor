//! What a subject's next model call is about.

use chrono::DateTime;
use chrono::Utc;

use crate::files::Unreadable;
use crate::history::History;
use crate::index::message::MessageId;
use crate::readable::Permit;
use crate::turns;
use crate::turns::ReadError;
use crate::turns::Request;
use crate::turns::Turns;
use crate::turns::recent;

/// A window of a session's turns, for a model to summarize.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Window {
    pub turns: Turns,

    /// The cursor that it was asked for after, even if that wasn't found.
    pub after: Option<MessageId>,

    /// Whether it's the recent past, since there was no cursor, or it wasn't found.
    pub is_recent: bool,
}

impl Window {
    /// Whether it's of turns that are being caught up on, with more after them.
    pub fn is_backfill(&self) -> bool {
        self.turns.more
    }
}

/// The turns after this message, or `None` if it isn't in the session any more. Without one,
/// it's all of them since the clear.
fn after(
    history: &History<'_>,
    after: Option<&MessageId>,
    cleared: Option<DateTime<Utc>>,
    max_chars: usize,
) -> Result<Option<Turns>, Unreadable> {
    let request = Request {
        after: after.cloned(),
        since: None,
        until: None,
        cleared,
        max_chars: Some(max_chars),
    };

    match turns::read(history, &request) {
        Ok(turns) => Ok(Some(turns)),
        Err(ReadError::UnknownMessage(_)) => Ok(None),
        Err(ReadError::Unreadable(error)) => Err(error),
    }
}

/// The next window of a session that may be read: what follows the cursor, or without one that's
/// found, the recent past. If a person cleared the session, nothing from before that is in it.
pub fn next(
    permit: Permit<'_>,
    cursor: Option<&MessageId>,
    max_chars: usize,
) -> Result<Window, Unreadable> {
    let (history, cleared) = (permit.history(), permit.cleared());

    let mut turns = match cursor {
        Some(cursor) => after(history, Some(cursor), cleared, max_chars)?,
        None => None,
    };

    if turns.is_none() && cleared.is_some() {
        turns = after(history, None, cleared, max_chars)?;
    }

    let is_recent = turns.is_none();

    Ok(Window {
        turns: match turns {
            Some(turns) => turns,
            None => recent::recent(history, max_chars)?,
        },
        after: cursor.cloned(),
        is_recent,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;
    use crate::testing::Session;
    use crate::time;

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(ToString::to_string).collect()
    }

    /// The messages printed in a session's next window, and whether it's the recent past. The
    /// session has `m1` from the first and `m2` from the second in one transcript, and then
    /// `m3` and `m4` from the two days after.
    fn read(cursor: Option<&str>, cleared: Option<&str>) -> (Vec<String>, bool) {
        let (first, second) = (
            [testing::prompt("m1", 1), testing::prompt("m2", 2)],
            [testing::prompt("m3", 3), testing::prompt("m4", 4)],
        );
        let session = Session::new(&[&first, &second]);
        let cursor = cursor.map(MessageId::of);
        let cleared = cleared.map(|day| time::parse(&format!("2026-12-{day}T00:00:00Z")).unwrap());
        let history = session.history();
        let permit = Permit::new(&history, cleared);
        let window = next(permit, cursor.as_ref(), 1000).unwrap();

        assert_eq!(window.after, cursor);
        assert!(!window.is_backfill());

        let printed = window.turns.stamps.iter();

        (
            printed.map(|stamp| stamp.message.to_string()).collect(),
            window.is_recent,
        )
    }

    #[test]
    fn next_goes_on_from_the_cursor_or_reads_the_recent_past() {
        assert_eq!(read(Some("m1"), None), (ids(&["m2", "m3", "m4"]), false));
        assert_eq!(read(None, None), (ids(&["m3", "m4"]), true));
        assert_eq!(read(Some("m9"), None), (ids(&["m3", "m4"]), true));
    }

    #[test]
    fn next_has_nothing_from_before_a_clear() {
        assert_eq!(read(Some("m1"), Some("04")), (ids(&["m4"]), false));
        assert_eq!(read(Some("m3"), Some("02")), (ids(&["m4"]), false));

        // Without a cursor that's found, earlier transcripts count too.
        for cursor in [None, Some("m9")] {
            assert_eq!(read(cursor, Some("02")), (ids(&["m2", "m3", "m4"]), false));
        }
    }

    #[test]
    fn next_is_backfill_while_theres_more() {
        let session = Session::new(&[&[testing::prompt("m1", 1), testing::prompt("m2", 1)]]);
        let history = session.history();

        for cleared in [None, time::parse("2026-12-01T00:00:00Z")] {
            let permit = Permit::new(&history, cleared);
            let window = |cursor, max_chars| next(permit, cursor, max_chars).unwrap();

            let first = window(None, 1);

            assert!(first.is_backfill());
            assert_eq!(first.turns.stamps.len(), 1);

            let rest = window(first.turns.cursor.as_ref(), 1);

            assert!(!rest.is_backfill());
            assert_eq!(rest.turns.cursor, Some(MessageId::of("m2")));

            assert!(!window(None, 1000).is_backfill());
        }
    }

    #[test]
    fn next_has_no_summary_that_retells_what_came_before_a_clear() {
        let summary =
            testing::prompt("m2", 2).replace(r#""uuid""#, r#""isCompactSummary": true, "uuid""#);
        let session = Session::new(&[&[testing::prompt("m1", 1), summary]]);
        let history = session.history();
        let permit = Permit::new(&history, time::parse("2026-12-02T00:00:00Z"));
        let window = next(permit, Some(&MessageId::of("m1")), 1000).unwrap();

        assert_eq!(window.turns.cursor, Some(MessageId::of("m2")));
        assert!(!window.turns.texts.concat().contains("This is m2"));
    }

    #[test]
    fn next_keeps_to_the_limit() {
        let lines = [
            testing::prompt("m1", 1),
            testing::last_reply("m2", 1),
            testing::prompt("m3", 1),
            testing::last_reply("m4", 1),
            testing::prompt("m5", 1),
        ];
        let session = Session::new(&[&lines]);
        let history = session.history();

        for (cursor, last, is_backfill) in [(Some("m2"), "m3", true), (None, "m5", false)] {
            let cursor = cursor.map(MessageId::of);
            let window = next(Permit::new(&history, None), cursor.as_ref(), 1).unwrap();

            assert_eq!(window.turns.stamps.len(), 1);
            assert_eq!(window.turns.cursor, Some(MessageId::of(last)));
            assert_eq!(window.is_backfill(), is_backfill);
        }
    }

    #[test]
    fn next_fails_if_a_transcript_after_the_cursor_changed() {
        let first = [testing::prompt("m1", 1), testing::prompt("m2", 1)];
        let session = Session::new(&[&first, &[testing::prompt("m3", 1)]]);
        let history = session.history();

        testing::write(session.indexes[0].path().unwrap(), "{}\n");

        let cursor = MessageId::of("m1");

        assert!(next(Permit::new(&history, None), Some(&cursor), 1000).is_err());
    }
}
