//! The IDs of sessions and transcripts.

use std::fmt;

/// Text that isn't a session's or a transcript's ID.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("not a session ID: '{}'", .0.escape_debug())]
pub struct NotAnId(pub String);

/// A session's or a transcript's ID: letters, digits, `_` and `-`, so that it can name a file
/// and can't name one anywhere else.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Id(String);

impl Id {
    /// The ID that `text` is.
    pub fn parse(text: &str) -> Result<Self, NotAnId> {
        let is_id = !text.is_empty()
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));

        if is_id {
            Ok(Self(text.to_owned()))
        } else {
            Err(NotAnId(text.to_owned()))
        }
    }

    /// The ID as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Id {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_takes_letters_digits_and_two_marks() {
        for text in ["local_3f1c9a52-7d0e", "a", "-", "A_9"] {
            assert_eq!(Id::parse(text).unwrap().as_str(), text);
        }
    }

    #[test]
    fn parse_refuses_what_could_lead_elsewhere() {
        for text in [
            "", ".", "..", "../a", "a/b", "a\\b", "a*", "a b", "a\n", "a\0", "é",
        ] {
            assert_eq!(Id::parse(text), Err(NotAnId(text.to_owned())), "{text}");
        }
    }

    #[test]
    fn parse_shows_the_text_that_it_refuses() {
        assert_eq!(
            NotAnId("../a\n".to_owned()).to_string(),
            r"not a session ID: '../a\n'"
        );
    }
}
