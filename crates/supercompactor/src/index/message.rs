//! An index's messages: each entry's ID and place, and what it is among the session's turns.

use std::fmt;

use chrono::DateTime;
use chrono::Utc;
use serde::Deserialize;
use serde::Serialize;

use crate::line::Entry;
use crate::line::Turn;

/// A message's ID, which a transcript can give twice, and another can copy.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum MessageId {
    /// A UUID written the usual way, as nearly all are.
    Uuid([u8; 16]),

    /// Any other text.
    Text(Box<str>),
}

impl MessageId {
    /// The ID that `text` is.
    pub fn of(text: &str) -> Self {
        let uuid = u128::from_str_radix(&text.replace('-', ""), 16)
            .map(|number| Self::Uuid(number.to_be_bytes()))
            .ok()
            .filter(|uuid| uuid.to_string() == text);

        uuid.unwrap_or_else(|| Self::Text(text.into()))
    }

    /// An entry's ID. An empty one names nothing, so it's the same as none.
    pub fn of_entry(entry: &Entry<'_>) -> Option<Self> {
        entry
            .id()
            .filter(|id| !id.is_empty())
            .map(|id| Self::of(&id))
    }
}

impl fmt::Display for MessageId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Uuid(bytes) => {
                let hex = format!("{:032x}", u128::from_be_bytes(*bytes));

                write!(
                    formatter,
                    "{}-{}-{}-{}-{}",
                    &hex[..8],
                    &hex[8..12],
                    &hex[12..16],
                    &hex[16..20],
                    &hex[20..]
                )
            }
            Self::Text(text) => formatter.write_str(text),
        }
    }
}

/// An entry that has an ID, or that says how it leaves its turn. What each field says is what
/// [`Entry`] does.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Message {
    pub id: Option<MessageId>,

    /// The byte where its line starts.
    pub place: u64,

    #[serde(with = "chrono::serde::ts_microseconds_option")]
    pub time: Option<DateTime<Utc>>,
    pub is_main: bool,
    pub starts_turn: bool,
    pub is_reply: bool,
    pub is_final_reply: bool,
    pub is_stopped_reply: bool,
    pub turn: Option<Turn>,
}

impl Message {
    /// The message that an entry at byte `place` is, if it's one.
    pub fn of(entry: &Entry<'_>, place: u64) -> Option<Self> {
        let message = Self {
            id: MessageId::of_entry(entry),
            place,
            time: entry.time(),
            is_main: entry.is_main(),
            starts_turn: entry.starts_turn(),
            is_reply: entry.is_reply(),
            is_final_reply: entry.is_final_reply(),
            is_stopped_reply: entry.is_stopped_reply(),
            turn: entry.turn(),
        };

        (message.id.is_some() || message.turn.is_some()).then_some(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;

    const UUID: &str = "3f1c9a52-7d0e-4a7b-9b1e-52d6c1a8e001";

    /// The message on a line.
    fn message(json: &str) -> Option<Message> {
        testing::with_entry(json, |entry| Message::of(entry, 40))
    }

    #[test]
    fn of_keeps_a_uuid_in_16_bytes_and_gives_it_back() {
        let id = MessageId::of(UUID);

        assert!(matches!(id, MessageId::Uuid(_)));
        assert_eq!(id.to_string(), UUID);
    }

    #[test]
    fn of_keeps_any_other_text_as_it_is() {
        let others = [
            UUID.to_uppercase(),
            UUID.replace('-', ""),
            format!("{UUID}0"),
            format!("+{}", &UUID[1..]),
            "3f1c9a527-d0e-4a7b-9b1e-52d6c1a8e001".to_owned(),
            "msg_01".to_owned(),
            "-".to_owned(),
        ];

        for text in others {
            let id = MessageId::of(&text);

            assert!(matches!(id, MessageId::Text(_)), "{text}");
            assert_eq!(id.to_string(), text);
        }
    }

    #[test]
    fn of_entry_takes_an_empty_id_as_none() {
        let id = |json| testing::with_entry(json, MessageId::of_entry);

        assert_eq!(id(r#"{"uuid": ""}"#), None);
        assert_eq!(id("{}"), None);
        assert_eq!(id(r#"{"uuid": "m1"}"#), Some(MessageId::of("m1")));
    }

    #[test]
    fn of_leaves_out_what_has_no_id_unless_it_has_a_turn() {
        assert_eq!(message(r#"{"type": "system"}"#), None);
        assert!(message(r#"{"type": "system", "uuid": "m1"}"#).is_some());

        let nameless = message(r#"{"type": "user"}"#).unwrap();

        assert_eq!(nameless.id, None);
        assert_eq!(nameless.turn, Some(Turn::UnderWay));
    }
}
