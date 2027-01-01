//! Whether what came in a session is routine, so that no model has to read it.

use regex::Regex;

use crate::history::History;
use crate::history::files::Files;
use crate::index::again;
use crate::index::message::MessageId;
use crate::line::Entry;
use crate::turns::ReadError;

/// A subject's `skip` can't be used.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("skip isn't a regular expression: {error}")]
pub struct InvalidRoutine {
    error: regex::Error,
}

/// What a session's routine replies look like: a pattern that matches the whole of each text.
#[derive(Clone, Debug)]
pub struct Routine(Regex);

impl Routine {
    pub fn parse(pattern: &str) -> Result<Self, InvalidRoutine> {
        // By itself first, since a group around it could mend one that isn't whole.
        Regex::new(pattern)
            .and_then(|_| Regex::new(&format!(r"\A(?:{pattern})\z")))
            .map(Self)
            .map_err(|error| InvalidRoutine { error })
    }

    /// Whether a message is routine: in the main thread, no prompt from a person or another
    /// session, and no reply that says anything else.
    fn takes(&self, entry: &Entry<'_>) -> bool {
        let is_attended = entry.prompt().is_some_and(|prompt| prompt.is_attended());

        !is_attended && entry.said().iter().all(|text| self.0.is_match(text))
    }
}

/// The last end of a turn after this message, if everything since is routine. Tool calls and
/// their results don't count, and neither does a subagent's thread. Nor does a stopped reply, so
/// those have to be looked for first.
pub fn end(
    history: &History<'_>,
    after: &MessageId,
    routine: &Routine,
) -> Result<Option<MessageId>, ReadError> {
    let mut files = Files::default();
    let mut is_routine = true;
    let mut end = None;

    for unread in history.unread(Some(after))? {
        is_routine = files.read(unread.index, |file| {
            again::message(file, unread.message.place, unread.id, |entry| {
                routine.takes(entry)
            })
        })?;

        if !is_routine {
            break;
        }

        if unread.message.is_final_reply {
            end = Some(unread.id.clone());
        }
    }

    Ok(end.filter(|_| is_routine))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;
    use crate::testing::Session;

    /// A reply that ends its turn with these words.
    fn reply(id: &str, words: &str) -> String {
        let message = format!(
            r#""stop_reason": "end_turn", "content": [{{"type": "text", "text": "{words}"}}]"#
        );

        testing::message("assistant", id, 1, &message)
    }

    /// Where the routine after `m1` ends, if these lines follow it, and a routine reply says
    /// that it's waiting.
    fn end_after(lines: &[String]) -> Option<String> {
        let lines = [&[testing::prompt("m1", 1)], lines].concat();
        let session = Session::new(&[&lines]);
        let routine = Routine::parse(r"Waiting\.?|Still waiting").unwrap();
        let end = end(&session.history(), &MessageId::of("m1"), &routine).unwrap();

        end.map(|id| id.to_string())
    }

    #[test]
    fn end_is_the_last_one_while_all_is_routine() {
        let scheduled = testing::run("m3", 1, "check");
        let call = testing::call("m4", "1", "Bash", r#""command": "make""#);
        let result = testing::result("m5", "1", 1, "It's red!");

        assert_eq!(end_after(&[]), None);
        assert_eq!(end_after(std::slice::from_ref(&scheduled)), None);
        assert_eq!(
            end_after(&[
                reply("m2", r" Waiting.\n"),
                scheduled,
                call,
                result,
                reply("m6", "Still waiting"),
                testing::last_reply("m7", 1),
                reply("m8", "  "),
                testing::run("m9", 1, "check"),
            ])
            .as_deref(),
            Some("m8")
        );

        // A reply that goes on ends nothing.
        let partial = reply("m3", "Waiting").replace("end_turn", "tool_use");

        assert_eq!(
            end_after(&[reply("m2", "Waiting"), partial]).as_deref(),
            Some("m2")
        );
    }

    #[test]
    fn end_is_none_once_anything_else_is_said() {
        let peer = testing::prompt("m3", 1).replace(
            r#""uuid""#,
            r#""origin": {"kind": "peer", "name": "Scout"}, "uuid""#,
        );
        let queued = r#"{"type": "attachment", "uuid": "m3", "attachment": {"type": "queued_command", "prompt": "Stop"}}"#;

        for line in [
            reply("m3", "Done"),
            reply("m3", "Waiting. Done"),
            reply("m3", r"Waiting\nDone"),
            testing::prompt("m3", 1),
            peer,
            queued.to_owned(),
        ] {
            let lines = [reply("m2", "Waiting"), line.clone(), reply("m4", "Waiting")];

            assert_eq!(end_after(&lines), None, "{line}");
        }
    }

    #[test]
    fn end_judges_every_text_of_every_reply() {
        let partial = reply("m2", "Done").replace("end_turn", "tool_use");
        let texts = |first, second| {
            let text = |text| format!(r#"{{"type": "text", "text": "{text}"}}"#);
            let both = format!("{}, {}", text(first), text(second));

            reply("m2", "FIRST").replace(&text("FIRST"), &both)
        };

        for line in [partial, texts("Done", "Waiting"), texts("Waiting", "Done")] {
            let lines = [line.clone(), reply("m3", "Waiting")];

            assert_eq!(end_after(&lines), None, "{line}");
        }
    }

    #[test]
    fn end_judges_every_transcript_after_the_message() {
        let first = [testing::prompt("m1", 1), testing::prompt("m2", 1)];
        let session = Session::new(&[&first, &[reply("m3", "Waiting")]]);
        let routine = Routine::parse("Waiting").unwrap();
        let end = |after| end(&session.history(), &MessageId::of(after), &routine).unwrap();

        assert_eq!(end("m1"), None);
        assert_eq!(end("m2"), Some(MessageId::of("m3")));
    }

    #[test]
    fn end_leaves_out_what_a_subagent_says() {
        let aside = reply("m3", "Done").replace(r#""uuid""#, r#""isSidechain": true, "uuid""#);

        assert_eq!(
            end_after(&[reply("m2", "Waiting"), aside]).as_deref(),
            Some("m2")
        );
    }

    #[test]
    fn end_fails_after_a_message_that_isnt_there() {
        let session = Session::new(&[&[testing::prompt("m1", 1)]]);
        let routine = Routine::parse("").unwrap();

        assert!(matches!(
            end(&session.history(), &MessageId::of("m9"), &routine),
            Err(ReadError::UnknownMessage(_))
        ));
    }

    #[test]
    fn parse_refuses_what_only_a_group_would_mend() {
        for pattern in ["(", "a)(?:b", "(?=x)"] {
            assert!(Routine::parse(pattern).is_err(), "{pattern}");
        }
    }
}
