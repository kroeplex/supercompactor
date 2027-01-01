//! A message as it's printed: who says what, with the tools it calls and what they gave. Keys
//! and tokens are blanked, and long texts are cut after that.

use std::borrow::Cow;
use std::collections::BTreeSet;

use crate::line::Entry;
use crate::line::ReplyPart;
use crate::line::prompt::Part;
use crate::line::prompt::Prompt;
use crate::line::speaker::Speaker;
use crate::line::text;
use crate::secrets;

/// How many characters are printed of a prompt, a reply or a subagent's report.
const WORDS: usize = 4000;

/// How many characters are printed of what a tool was given, or of what it gave.
const TOOL: usize = 300;

/// How many characters these texts take, with a newline after each.
pub fn size(texts: &[String]) -> usize {
    texts.iter().map(|text| text.chars().count() + 1).sum()
}

/// `text` with its keys and tokens blanked, cut to this many characters. The cut says by how
/// much.
fn shorten(text: &str, limit: usize) -> String {
    let blanked = secrets::blank(text);
    let trimmed = text::trim(&blanked);
    let cut = trimmed.char_indices().nth(limit);

    cut.map_or_else(
        || trimmed.to_owned(),
        |(end, _)| {
            let more = trimmed[end..].chars().count();

            format!("{}… [{more} more]", &trimmed[..end])
        },
    )
}

/// What's printed in place of a compaction's summary, once a person cleared its session.
const LEFT_OUT: &str = "[left out, as it can retell what came before the clear]";

/// What's printed of a part of a prompt from this speaker.
fn describe_prompt_part(part: &Part<'_>, speaker: &str, agent_calls: &BTreeSet<&str>) -> String {
    match part {
        Part::Words(words) => format!("{speaker}: {}", shorten(words, WORDS)),
        Part::Result(result) => {
            let is_report = agent_calls.contains(&*result.call);
            let limit = if is_report { WORDS } else { TOOL };

            format!("  ← {}", shorten(&result.text(), limit))
        }
    }
}

/// A prompt's words and the results in it, a text each.
fn describe_prompt(
    prompt: &Prompt<'_>,
    agent_calls: &BTreeSet<&str>,
    is_cleared: bool,
) -> Vec<String> {
    let speaker = secrets::blank(&prompt.speaker.to_string());

    if is_cleared && prompt.speaker == Speaker::Compacted {
        vec![format!("{speaker}: {LEFT_OUT}")]
    } else {
        prompt
            .parts
            .iter()
            .map(|part| describe_prompt_part(part, &speaker, agent_calls))
            .collect()
    }
}

/// What's printed of a part of a reply: its words, or a call that it makes.
fn describe_reply_part(part: &ReplyPart<'_>) -> String {
    match part {
        ReplyPart::Text(words) => format!("assistant: {}", shorten(words, WORDS)),
        ReplyPart::Call(call) => {
            let name = secrets::blank(&call.name);

            format!("  → {name} {}", shorten(&call.input(), TOOL))
        }
    }
}

/// What's printed of a message.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Printed {
    /// A text for each of its parts, of which the first starts with the message's time. There
    /// is none if nobody said anything in the main thread.
    pub texts: Vec<String>,

    /// When it was written, as the transcript gives it, if that's a time.
    pub time: Option<String>,
}

impl Printed {
    /// The message that `entry` is. The calls are those that start a subagent, whose results
    /// are reports, which are read like replies. If a person cleared the session, a compaction's
    /// summary is left out.
    pub fn of(entry: &Entry<'_>, agent_calls: &BTreeSet<&str>, is_cleared: bool) -> Self {
        let time = entry.time().and(entry.timestamp());

        let mut texts = match entry.reply() {
            Some(parts) => parts.iter().map(describe_reply_part).collect(),
            None => entry
                .prompt()
                .map(|prompt| describe_prompt(&prompt, agent_calls, is_cleared))
                .unwrap_or_default(),
        };

        if let Some(first) = texts.first_mut()
            && let Some(time) = &time
        {
            first.insert_str(0, &format!("[{time}] "));
        }

        Self {
            texts,
            time: time.map(Cow::into_owned),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;

    /// What's printed of the entry that `json` is, if the call `toolu_9` starts a subagent.
    fn printed(json: &str) -> Printed {
        testing::with_entry(json, |entry| {
            Some(Printed::of(entry, &BTreeSet::from(["toolu_9"]), false))
        })
        .unwrap()
    }

    #[test]
    fn size_counts_characters_and_a_newline_for_each_text() {
        assert_eq!(size(&["caf\u{e9}".to_owned(), String::new()]), 6);
    }

    #[test]
    fn shorten_blanks_before_it_cuts_and_says_by_how_much() {
        let key = format!("gh{}{}", "p_", "Ab1".repeat(12));

        assert_eq!(shorten("  caf\u{e9} \n", 4), "caf\u{e9}");
        assert_eq!(shorten("caf\u{e9}s!", 4), "caf\u{e9}\u{2026} [2 more]");
        assert_eq!(
            shorten(&format!("Use {key} now"), 10),
            "Use [redac\u{2026} [21 more]"
        );
    }

    #[test]
    fn of_gives_a_text_for_each_part() {
        let reply = r#"{"type": "assistant", "uuid": "m1", "timestamp": "2026-12-01T12:00:00Z", "message": {"content": [{"type": "thinking"}, {"type": "text", "text": "On it."}, {"type": "tool_use", "id": "c1", "name": "Bash", "input": {"command": "make"}}]}}"#;
        let results = r#"{"type": "user", "uuid": "m2", "message": {"content": [{"type": "tool_result", "tool_use_id": "c1", "content": "ok"}, {"type": "text", "text": "Go on"}]}}"#;

        assert_eq!(
            printed(reply),
            Printed {
                texts: vec![
                    "[2026-12-01T12:00:00Z] assistant: On it.".to_owned(),
                    "  \u{2192} Bash {\"command\": \"make\"}".to_owned(),
                ],
                time: Some("2026-12-01T12:00:00Z".to_owned()),
            }
        );
        assert_eq!(printed(results).texts, ["  \u{2190} ok", "user: Go on"]);
    }

    #[test]
    fn of_cuts_words_later_than_what_a_tool_was_given() {
        let long = "a".repeat(5000);
        let prompt = format!(r#"{{"type": "user", "message": {{"content": "{long}"}}}}"#);
        let reply = format!(
            r#"{{"type": "assistant", "message": {{"content": [{{"type": "text", "text": "{long}"}}]}}}}"#
        );
        let call = testing::call("m1", "1", "Bash", &format!(r#""command": "{long}""#));

        for (line, more) in [(prompt, 1000), (reply, 1000), (call, 5000 + 15 - 300)] {
            let text = printed(&line).texts.concat();

            assert!(text.ends_with(&format!("\u{2026} [{more} more]")), "{text}");
        }
    }

    #[test]
    fn of_cuts_a_report_later_than_any_other_result() {
        let size = |call: &str| {
            let result = testing::result("m1", call, 1, &"a".repeat(5000));

            size(&printed(&result).texts)
        };

        assert_eq!(size("9") - size("1"), WORDS - TOOL);
    }

    #[test]
    fn of_keeps_no_time_that_isnt_one() {
        let prompt = testing::prompt("m1", 1).replace("2026-12-01T12:00:00Z", "the key is x");

        assert_eq!(printed(&prompt).time, None);
        assert!(printed(&prompt).texts[0].starts_with("user: "));
    }

    #[test]
    fn of_blanks_every_part() {
        let key = format!("gh{}{}", "p_", "Ab1".repeat(12));
        let lines = [
            format!(
                r#"{{"type": "user", "origin": {{"kind": "peer", "name": "{key}"}}, "message": {{"content": "{key}"}}}}"#
            ),
            format!(r#"{{"type": "user", "turnOrigin": "{key}", "message": {{"content": "Hi"}}}}"#),
            format!(
                r#"{{"type": "assistant", "timestamp": "{key}", "message": {{"content": [{{"type": "text", "text": "{key}"}}, {{"type": "tool_use", "name": "{key}", "input": {{"{key}": "{key}"}}}}]}}}}"#
            ),
            testing::result("m1", "1", 1, &key),
            testing::result("m1", "9", 1, &key),
        ];

        for line in lines {
            let texts = printed(&line).texts.concat();

            assert!(texts.contains("[redacted github_token]"), "{texts}");
            assert!(!texts.contains("Ab1"), "{texts}");
        }
    }
}
