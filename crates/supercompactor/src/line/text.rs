//! The text in a message's content, and the white space and words that Python sees in it.

use std::borrow::Cow;

use crate::json::Object;
use crate::json::Value;

/// What opens and closes text that the harness adds to a prompt, which isn't anyone's words.
const REMINDER: (&str, &str) = ("<system-reminder>", "</system-reminder>");

/// Whether Python takes `character` as white space, which takes in four separators that
/// Unicode leaves out.
pub fn is_space(character: char) -> bool {
    character.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&character)
}

/// `text` without the white space around it.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `text` without the white space before it.
pub fn trim_start(text: &str) -> &str {
    text.trim_start_matches(is_space)
}

/// `text` on one line, with one space for each stretch of white space.
pub fn one_line(text: &str) -> String {
    let words: Vec<&str> = text
        .split(is_space)
        .filter(|word| !word.is_empty())
        .collect();

    words.join(" ")
}

/// `text`, cut to this many characters. The cut says by how much.
pub fn cut(text: &str, limit: usize) -> String {
    let end = text.char_indices().nth(limit);

    end.map_or_else(
        || text.to_owned(),
        |(end, _)| {
            let more = text[end..].chars().count();

            format!("{}… [{more} more]", &text[..end])
        },
    )
}

/// Whether `character` can be in a word, or in an ID besides a hyphen.
pub fn is_word(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

/// The ID at the start of `text`, if there is one.
pub fn leading_id(text: &str) -> Option<&str> {
    let end = text
        .find(|character| !is_word(character) && character != '-')
        .unwrap_or(text.len());

    (end > 0).then(|| &text[..end])
}

/// Whether `text` is an ID and nothing else.
pub fn is_id(text: &str) -> bool {
    leading_id(text) == Some(text)
}

/// `text` without what the harness added. A tag without its other half stays.
pub fn without_reminders(text: Cow<'_, str>) -> Cow<'_, str> {
    let (opening, closing) = REMINDER;
    let mut kept = String::new();
    let mut rest = &*text;

    while let Some((before, after)) = rest.split_once(opening)
        && let Some((_, after)) = after.split_once(closing)
    {
        kept.push_str(before);
        rest = after;
    }

    if rest.len() == text.len() {
        text
    } else {
        kept.push_str(rest);
        Cow::Owned(kept)
    }
}

/// Whether `object` is of this type.
pub fn is_type(object: &Object<'_>, kind: &str) -> bool {
    object.get("type").is_some_and(|value| value.is(kind))
}

/// The text of one block of content, without what the harness added. It's empty for a block
/// of another type.
pub fn block_text<'a>(block: &Object<'a>) -> Cow<'a, str> {
    let text = block
        .get("text")
        .filter(|_| is_type(block, "text"))
        .and_then(Value::text);

    without_reminders(text.unwrap_or_default())
}

/// A message's or a tool result's content: a string, or blocks.
#[derive(Clone, Debug)]
pub enum Content<'a> {
    Text(Cow<'a, str>),
    Blocks(Vec<Object<'a>>),
}

impl<'a> Content<'a> {
    /// The content that `value` is, which has no blocks if it's neither.
    pub fn of(value: Option<Value<'a>>) -> Self {
        let blocks = || {
            value
                .and_then(Value::items)
                .unwrap_or_default()
                .into_iter()
                .filter_map(Value::object)
                .collect()
        };

        value
            .and_then(Value::text)
            .map_or_else(|| Self::Blocks(blocks()), Self::Text)
    }

    /// The blocks, if it's made of them.
    pub fn blocks(&self) -> &[Object<'a>] {
        match self {
            Self::Text(_) => &[],
            Self::Blocks(blocks) => blocks,
        }
    }

    /// The text in it, a line for each block, without what the harness added.
    pub fn flatten(&self) -> Cow<'a, str> {
        let text = match self {
            Self::Text(text) => text.clone(),
            Self::Blocks(blocks) => {
                let texts: Vec<Cow<'_, str>> = blocks.iter().map(block_text).collect();

                Cow::Owned(texts.join("\n"))
            }
        };

        without_reminders(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content(json: &str) -> Content<'_> {
        Content::of(Value::parse(json.as_bytes()))
    }

    #[test]
    fn trim_takes_what_python_strips() {
        assert_eq!(trim("\u{1c}\u{1f}\u{85}\u{a0} ok\u{3000}\n"), "ok");
        assert_eq!(trim("\u{200b}ok"), "\u{200b}ok");
    }

    #[test]
    fn one_line_collapses_white_space() {
        assert_eq!(
            one_line("  cargo test \\\n\t--release\u{1e}"),
            "cargo test \\ --release"
        );
        assert_eq!(one_line(" \n"), "");
    }

    #[test]
    fn cut_counts_characters_and_says_how_many_are_missing() {
        assert_eq!(cut("caf\u{e9}", 4), "caf\u{e9}");
        assert_eq!(cut("caf\u{e9}s!", 4), "caf\u{e9}\u{2026} [2 more]");
    }

    #[test]
    fn leading_id_stops_at_the_first_other_character() {
        assert_eq!(leading_id("b7f-e_2. Output"), Some("b7f-e_2"));
        assert_eq!(leading_id("b7f"), Some("b7f"));
        assert_eq!(leading_id(" b7f"), None);
        assert_eq!(leading_id(""), None);
    }

    #[test]
    fn is_id_takes_no_other_text() {
        assert!(is_id("b7f-e_2"));
        assert!(!is_id("b7f-e_2."));
        assert!(!is_id(""));
    }

    #[test]
    fn without_reminders_removes_each_up_to_its_first_closing_tag() {
        let clean = |text: &'static str| without_reminders(Cow::Borrowed(text));

        assert_eq!(
            clean("a<system-reminder>x\ny</system-reminder>b<system-reminder></system-reminder>c"),
            "abc"
        );
        assert_eq!(
            clean("<system-reminder><system-reminder>x</system-reminder>y</system-reminder>"),
            "y</system-reminder>"
        );
        assert_eq!(clean("a<system-reminder>b"), "a<system-reminder>b");
        assert_eq!(clean("a</system-reminder>b"), "a</system-reminder>b");
        assert!(matches!(clean("as it was"), Cow::Borrowed("as it was")));
    }

    #[test]
    fn flatten_takes_a_string_as_it_is() {
        assert_eq!(
            content(r#"" Ship it.\n<system-reminder>x</system-reminder>""#).flatten(),
            " Ship it.\n"
        );
    }

    #[test]
    fn flatten_gives_each_block_a_line() {
        let blocks = content(
            r#"[
                {"type": "text", "text": "See this:"},
                {"type": "image", "text": "not text"},
                {"type": "text", "text": "<system-reminder>x</system-reminder>Fix it."}
            ]"#,
        );

        assert_eq!(blocks.flatten(), "See this:\n\nFix it.");
    }

    #[test]
    fn flatten_removes_a_reminder_that_spans_blocks_or_that_a_removal_leaves() {
        let spans = content(
            r#"[
                {"type": "text", "text": "a<system-reminder>"},
                {"type": "text", "text": "</system-reminder>b"}
            ]"#,
        );
        let leaves = content(
            r#"[{"type": "text", "text": "a<system-rem<system-reminder>x</system-reminder>inder>y</system-reminder>b"}]"#,
        );

        assert_eq!(spans.flatten(), "ab");
        assert_eq!(leaves.flatten(), "ab");
    }

    #[test]
    fn content_of_another_kind_is_empty() {
        for json in ["null", "7", "{}", "[]", r#"["text", 7]"#] {
            assert_eq!(content(json).flatten(), "", "{json}");
            assert!(content(json).blocks().is_empty(), "{json}");
        }

        assert_eq!(Content::of(None).flatten(), "");
        assert_eq!(
            content(r#"[{"type": "text", "text": ["nested"]}]"#).flatten(),
            ""
        );
    }
}
