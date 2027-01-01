//! The names that records go by: a subject's ID, and the slugs of topics and reasons.

use std::borrow::Cow;
use std::fmt;

/// How long a name can be.
const LENGTH: usize = 64;

/// A subject's ID, which also names its directory in a store: a letter or a digit, then
/// letters, digits, `_` and `-`.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Subject(String);

impl Subject {
    /// The ID that `text` is, or `None` if it isn't one.
    pub fn parse(text: &str) -> Option<Self> {
        let is_subject = text.len() <= LENGTH
            && text.starts_with(|first: char| first.is_ascii_alphanumeric())
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));

        is_subject.then(|| Self(text.to_owned()))
    }

    /// The ID as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Subject {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Whether a slug can have this byte in a word.
fn is_in_word(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
}

/// A name in snake case, such as a topic's: words of `a` to `z` and digits, joined by `_`.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Slug(Cow<'static, str>);

impl Slug {
    /// The reason of a mark for a reply that the model's safeguards stopped.
    pub const REFUSAL: Self = Self(Cow::Borrowed("refusal"));

    /// The topic of the records that say since when marked sessions are held.
    pub const HOLDING: Self = Self(Cow::Borrowed("holding"));

    /// The kind of a stopped reply, and of evidence that doesn't say.
    pub const REPLY: Self = Self(Cow::Borrowed("reply"));

    /// The kind of a stopped call of `drive`'s.
    pub const CALL: Self = Self(Cow::Borrowed("call"));

    /// The kind of a line that can't be read, or of a stopped reply without an ID.
    pub const LINE: Self = Self(Cow::Borrowed("line"));

    /// The kind of a person's hold on a session, which stands like a stop until a clear lists it.
    pub const HOLD: Self = Self(Cow::Borrowed("hold"));

    /// The kind of an earlier record of the same mark that holds the session whatever it lists.
    /// Only a clear has any, and goes by a digest of the record's line.
    pub const MARK: Self = Self(Cow::Borrowed("mark"));

    /// What stands for a slug that can't be read.
    pub const UNKNOWN: Self = Self(Cow::Borrowed("unknown"));

    /// The slug that `text` is, or `None` if it isn't one.
    pub fn parse(text: &str) -> Option<Self> {
        let is_slug = text.len() <= LENGTH
            && text
                .split('_')
                .all(|word| !word.is_empty() && word.bytes().all(is_in_word));

        is_slug.then(|| Self(Cow::Owned(text.to_owned())))
    }

    /// The topic that a session's marks for a reason are on.
    pub fn of_marks(session: &str, reason: &Self) -> Self {
        let named = format!("contaminated {reason} {session}").to_lowercase();
        let words: Vec<&str> = named
            .split(|character: char| !u8::try_from(character).is_ok_and(is_in_word))
            .filter(|word| !word.is_empty())
            .collect();
        let mut topic = words.join("_");
        topic.truncate(LENGTH);

        Self(Cow::Owned(topic.trim_end_matches('_').to_owned()))
    }

    /// The slug as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Slug {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subject_takes_what_can_name_a_directory() {
        for text in ["alpha", "Docs_site-2", "7", &"a".repeat(64)] {
            assert_eq!(Subject::parse(text).unwrap().as_str(), text);
        }

        for text in [
            "",
            "_a",
            "-a",
            ".",
            "..",
            "a/b",
            "a b",
            "a\n",
            "é",
            &"a".repeat(65),
        ] {
            assert_eq!(Subject::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn slug_takes_snake_case() {
        for text in ["release_notes", "a", "7", "r2_d2", &"a".repeat(64)] {
            assert_eq!(Slug::parse(text).unwrap().as_str(), text);
        }

        for text in [
            "",
            "_",
            "a_",
            "_a",
            "a__b",
            "A",
            "a-b",
            "a b",
            "a\n",
            "é",
            &"a".repeat(65),
        ] {
            assert_eq!(Slug::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn of_marks_is_a_slug_whatever_the_session() {
        let cases = [
            ("local_3f1c-9A", "contaminated_refusal_local_3f1c_9a"),
            ("…/É x", "contaminated_refusal_x"),
            ("", "contaminated_refusal"),
        ];

        for (session, topic) in cases {
            assert_eq!(Slug::of_marks(session, &Slug::REFUSAL).as_str(), topic);
        }

        // Cut at 64 characters, it would end with a `_`.
        let long = format!("{}-{}", "a".repeat(42), "b".repeat(9));
        let topic = Slug::of_marks(&long, &Slug::REFUSAL);

        assert_eq!(
            topic.as_str(),
            format!("contaminated_refusal_{}", "a".repeat(42))
        );
        assert_eq!(Slug::parse(topic.as_str()), Some(topic));
    }
}
