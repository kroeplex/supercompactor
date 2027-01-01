//! The recent past of a session, for a model that has read nothing of it yet.

use crate::files::Unreadable;
use crate::history::History;
use crate::history::Unread;
use crate::turns::Printer;
use crate::turns::Turns;
use crate::turns::Window;
use crate::turns::header;
use crate::turns::message;
use crate::turns::message::Printed;

/// Reads the end of the session's current transcript, from the transcript's start or from just
/// after the end of a turn. That's the earliest of those from which the rest takes at most
/// `max_chars` characters, or else the latest that leaves something to print, which can take
/// more. It's for a session that no person ever cleared.
pub fn recent(history: &History<'_>, max_chars: usize) -> Result<Turns, Unreadable> {
    let current = history.current();
    let mut printer = Printer::new(&current, false);
    let messages = current.all();

    // From the last message back, as far as it has to be read, and how many of those are kept.
    let mut read: Vec<(Unread<'_>, Printed)> = Vec::new();
    let mut kept = 0;
    let mut chars = 0;

    for (number, unread) in messages.iter().enumerate().rev() {
        let printed = printer.print(*unread)?;
        chars += message::size(&printed.texts);
        read.push((*unread, printed));

        let is_start = number == 0 || messages[number - 1].message.is_final_reply;
        let header = message::size(&[header(unread.index.id())]);
        let fits = header + chars <= max_chars;

        // The first start with something to print is taken whatever its size.
        if is_start && chars > 0 && (fits || kept == 0) {
            kept = read.len();
        }

        if !fits && kept > 0 {
            break;
        }
    }

    // Without anything to print, all of it counts as read.
    if kept == 0 {
        kept = read.len();
    }

    let mut window = Window::default();

    for (unread, printed) in read.into_iter().take(kept).rev() {
        window.add(unread, printed);
    }

    Ok(window.turns)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::index::message::MessageId;
    use crate::testing;
    use crate::testing::Session;

    /// A prompt that prints 20 characters and its newline.
    fn prompt(id: &str) -> String {
        format!(r#"{{"type": "user", "uuid": "{id}", "message": {{"content": "This is long."}}}}"#)
    }

    /// The printed texts without the header, and the cursor.
    fn read(lines: &[String], max_chars: usize) -> (usize, Option<MessageId>) {
        let session = Session::new(&[&[prompt("m0")], lines]);
        let turns = recent(&session.history(), max_chars).unwrap();

        assert!(!turns.more);

        (turns.texts.len().saturating_sub(1), turns.cursor)
    }

    #[test]
    fn recent_starts_at_the_earliest_turn_from_which_the_rest_fits() {
        let end = |id| testing::last_reply(id, 1);
        let lines = [
            prompt("m1"),
            end("m2"),
            prompt("m3"),
            prompt("m4"),
            end("m5"),
            prompt("m6"),
        ];
        let header = message::size(&[header(&crate::id::Id::parse("t2").unwrap())]);
        let size = message::size(&["user: This is long.".to_owned()]);
        let printed = |texts: usize| read(&lines, header + texts * size).0;

        assert_eq!(printed(4), 4);
        assert_eq!(read(&lines, header + 4 * size - 1).0, 3);
        assert_eq!(printed(3), 3);
        assert_eq!(read(&lines, header + 3 * size - 1).0, 1);

        // What prints nothing is no start, even if it fits.
        let note = r#"{"type": "system", "uuid": "m3"}"#.to_owned();
        assert_eq!(
            read(&[prompt("m1"), end("m2"), note], header),
            (1, Some(MessageId::of("m3")))
        );

        // None fits, so it's the last one that prints anything.
        assert_eq!(read(&lines, 1), (1, Some(MessageId::of("m6"))));
        assert_eq!(read(&lines[..5], 1), (2, Some(MessageId::of("m5"))));
    }

    #[test]
    fn recent_counts_all_as_read_if_nothing_is_printed() {
        let note = |id| format!(r#"{{"type": "system", "uuid": "{id}"}}"#);
        let lines = [note("m1"), testing::last_reply("m2", 1), note("m3")];

        for max_chars in [1, 1000] {
            assert_eq!(read(&lines, max_chars), (0, Some(MessageId::of("m3"))));
        }

        assert_eq!(read(&[], 1000), (0, None));
    }

    #[test]
    fn recent_reads_a_message_that_comes_twice_once() {
        let lines = [prompt("m1"), prompt("m2"), prompt("m1")];

        assert_eq!(read(&lines, 1000), (2, Some(MessageId::of("m2"))));
    }
}
