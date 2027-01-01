//! A prompt: what a person, another session, a schedule or the harness gives the model, or
//! the results of the tools it called.

use std::borrow::Cow;

use crate::json::Object;
use crate::line::result::ToolResult;
use crate::line::speaker::Speaker;
use crate::line::text;
use crate::line::text::Content;

/// One part of a prompt.
#[derive(Clone, Debug)]
pub enum Part<'a> {
    /// What it says, which isn't blank, without what the harness added.
    Words(Cow<'a, str>),

    /// A tool call's result.
    Result(ToolResult<'a>),
}

/// What `text` says, unless that's nothing.
fn words(text: Cow<'_, str>) -> Option<Part<'_>> {
    let words = text::without_reminders(text);

    (!text::trim(&words).is_empty()).then_some(Part::Words(words))
}

/// The part that one of a prompt's blocks is, unless it says nothing.
fn part<'a>(block: &Object<'a>) -> Option<Part<'a>> {
    if text::is_type(block, "tool_result") {
        Some(Part::Result(ToolResult::of(block)))
    } else {
        words(text::block_text(block))
    }
}

/// A prompt, and who or what it's from.
#[derive(Clone, Debug)]
pub struct Prompt<'a> {
    pub speaker: Speaker,

    /// In order.
    pub parts: Vec<Part<'a>>,
}

impl<'a> Prompt<'a> {
    /// The prompt with this content, by the fields that say who it's from, or `None` for text
    /// that the harness put there from nowhere.
    pub fn of(fields: &Object<'_>, content: &Content<'a>) -> Option<Self> {
        let parts = || match content {
            Content::Text(text) => words(text.clone()).into_iter().collect(),
            Content::Blocks(blocks) => blocks.iter().filter_map(part).collect(),
        };

        Speaker::of(fields).map(|speaker| Self {
            speaker,
            parts: parts(),
        })
    }

    /// Whether it says anything, besides tool results and what the harness adds.
    pub fn has_words(&self) -> bool {
        self.parts.iter().any(|part| matches!(part, Part::Words(_)))
    }

    /// Whether a person or another session says something in it.
    pub fn is_attended(&self) -> bool {
        self.speaker.is_attending() && self.has_words()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::json::Value;

    /// A prompt with these fields and this content.
    fn prompt<'a>(fields: &str, content: &'a str) -> Option<Prompt<'a>> {
        Prompt::of(
            &Object::parse(fields.as_bytes()).unwrap(),
            &Content::of(Value::parse(content.as_bytes())),
        )
    }

    #[test]
    fn of_keeps_words_and_results_in_order() {
        let prompt = prompt(
            "{}",
            r#"[
                {"type": "tool_result", "tool_use_id": "toolu_01", "content": "ok"},
                {"type": "text", "text": " \n"},
                {"type": "text", "text": " And now? "},
                {"type": "image", "source": {}}
            ]"#,
        )
        .unwrap();

        let [Part::Result(result), Part::Words(words)] = prompt.parts.as_slice() else {
            panic!("expected a result, then words");
        };

        assert_eq!(result.call, "toolu_01");
        assert_eq!(words, " And now? ");
    }

    #[test]
    fn of_gives_nothing_for_text_from_nowhere() {
        assert!(prompt(r#"{"isMeta": true}"#, r#""Continue.""#).is_none());
    }

    #[test]
    fn has_words_leaves_out_results_and_what_the_harness_adds() {
        let has_words = |content| prompt("{}", content).unwrap().has_words();

        assert!(has_words(r#""Ship it.""#));
        assert!(has_words(r#"[{"type": "text", "text": "Ship it."}]"#));
        assert!(!has_words(r#"" \u001c\n""#));
        assert!(!has_words(
            r#""<system-reminder>Mind the time.</system-reminder>\n""#
        ));
        assert!(!has_words(r#"[{"type": "tool_result", "content": "ok"}]"#));
        assert!(!has_words("null"));
    }

    #[test]
    fn is_attended_needs_words_from_a_person_or_a_session() {
        let scheduled = r#"{"turnOrigin": "scheduled"}"#;
        let peer = r#"{"origin": {"kind": "peer", "name": "release"}}"#;
        let is_attended = |fields, content| prompt(fields, content).unwrap().is_attended();

        assert!(is_attended("{}", r#""Ship it.""#));
        assert!(is_attended(peer, r#""Ship it.""#));
        assert!(!is_attended(scheduled, r#""Ship it.""#));
        assert!(!is_attended("{}", r#"" ""#));
    }
}
