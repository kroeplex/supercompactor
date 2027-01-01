//! The texts that a record's fields hold.

/// What ends a line, in any text.
const LINE_ENDS: [char; 10] = [
    '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}', '\u{2029}',
];

/// What stands for a text that can't be read, or that there isn't.
const UNKNOWN: &str = "unknown";

/// A text that isn't empty, and has no space around it.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Text(String);

impl Text {
    /// `text` without the space around it, or `None` if that leaves nothing.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();

        (!text.is_empty()).then(|| Self(text.to_owned()))
    }

    /// What stands for a text that can't be read, or that there isn't.
    pub fn unknown() -> Self {
        Self(UNKNOWN.to_owned())
    }

    pub fn is_unknown(&self) -> bool {
        self.0 == UNKNOWN
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A text on one line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OneLine(Text);

impl OneLine {
    /// `text`, or `None` if it's on more than one line. Nothing follows a line end that it ends
    /// in, so that one doesn't count, as it doesn't in Python.
    pub fn new(text: Text) -> Option<Self> {
        let last = text
            .as_str()
            .char_indices()
            .next_back()
            .map_or(0, |(last, _)| last);

        (!text.as_str()[..last].contains(LINE_ENDS)).then_some(Self(text))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> Option<String> {
        OneLine::new(Text::parse(text)?).map(|line| line.as_str().to_owned())
    }

    #[test]
    fn parse_trims_and_needs_something() {
        assert_eq!(Text::parse(" a\n b\u{a0}").unwrap().as_str(), "a\n b");
        assert_eq!(Text::parse(""), None);
        assert_eq!(Text::parse(" \n\u{2003}"), None);
    }

    #[test]
    fn new_refuses_what_has_a_line_end_inside() {
        for end in [
            "\n", "\r", "\r\n", "\u{b}", "\u{c}", "\u{1c}", "\u{1d}", "\u{1e}", "\u{85}",
            "\u{2028}", "\u{2029}",
        ] {
            assert_eq!(line(&format!("a{end}b")), None, "{end:?}");
        }

        assert_eq!(line(" a\tb\n").as_deref(), Some("a\tb"));
        assert_eq!(line("a\u{1c}").as_deref(), Some("a\u{1c}"));
        assert_eq!(line("a\u{1c}\u{1c}"), None);
    }
}
