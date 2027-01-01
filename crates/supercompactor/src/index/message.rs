//! An index's messages: each entry's ID and place, and what it is among the session's turns.

use std::fmt;

use chrono::DateTime;
use chrono::Utc;

use crate::index::bytes::Input;
use crate::index::bytes::Stored;
use crate::line::Entry;
use crate::line::Turn;

/// A message's ID, which a transcript can give twice, and another can copy.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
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

impl Stored for MessageId {
    fn store(&self, output: &mut Vec<u8>) {
        match self {
            Self::Uuid(bytes) => {
                0_u8.store(output);
                bytes.store(output);
            }
            Self::Text(text) => {
                1_u8.store(output);
                text.clone().into_string().store(output);
            }
        }
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        match u8::load(input)? {
            0 => Some(Self::Uuid(Stored::load(input)?)),
            1 => Some(Self::Text(String::load(input)?.into())),
            _ => None,
        }
    }
}

/// An entry that has an ID, or that says how it leaves its turn. What each field says is what
/// [`Entry`] does.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Message {
    pub id: Option<MessageId>,

    /// The byte where its line starts.
    pub place: u64,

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

    /// Its flags, a bit each, from the lowest, and then two for the turn.
    fn flags(&self) -> u8 {
        let turn = match self.turn {
            None => 0,
            Some(Turn::UnderWay) => 1,
            Some(Turn::Over) => 2,
        };

        u8::from(self.is_main)
            | u8::from(self.starts_turn) << 1
            | u8::from(self.is_reply) << 2
            | u8::from(self.is_final_reply) << 3
            | u8::from(self.is_stopped_reply) << 4
            | turn << 5
    }
}

impl Stored for Message {
    fn store(&self, output: &mut Vec<u8>) {
        self.id.store(output);
        self.place.store(output);
        self.time.store(output);
        self.flags().store(output);
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        let id = Stored::load(input)?;
        let place = Stored::load(input)?;
        let time = Stored::load(input)?;
        let flags = u8::load(input)?;

        let turn = match flags >> 5 {
            0 => None,
            1 => Some(Turn::UnderWay),
            2 => Some(Turn::Over),
            _ => None?,
        };

        Some(Self {
            id,
            place,
            time,
            is_main: flags & 1 != 0,
            starts_turn: flags & 1 << 1 != 0,
            is_reply: flags & 1 << 2 != 0,
            is_final_reply: flags & 1 << 3 != 0,
            is_stopped_reply: flags & 1 << 4 != 0,
            turn,
        })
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
    fn id_keeps_a_uuid_in_16_bytes_and_gives_it_back() {
        let id = MessageId::of(UUID);

        assert!(matches!(id, MessageId::Uuid(_)));
        assert_eq!(id.to_string(), UUID);
    }

    #[test]
    fn id_keeps_any_other_text_as_it_is() {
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

    #[test]
    fn store_keeps_every_field() {
        let lines = [
            r#"{"type": "user", "uuid": "3f1c9a52-7d0e-4a7b-9b1e-52d6c1a8e001", "timestamp": "2026-12-01T12:00:00.123Z", "message": {"content": "Ship it."}}"#,
            r#"{"type": "assistant", "uuid": "m2", "message": {"stop_reason": "end_turn"}}"#,
            r#"{"type": "assistant", "uuid": "m3", "isSidechain": true, "message": {"stop_reason": "refusal"}}"#,
            r#"{"type": "assistant", "message": {"stop_reason": "refusal"}}"#,
            r#"{"type": "summary", "uuid": "m5"}"#,
        ];

        let messages: Vec<Message> = lines.iter().filter_map(|line| message(line)).collect();
        let mut output = Vec::new();
        messages.store(&mut output);

        assert_eq!(messages.len(), lines.len());
        assert_eq!(Stored::load(&mut Input(&output)), Some(messages));
    }

    #[test]
    fn load_refuses_an_unknown_turn() {
        let mut output = Vec::new();
        message(r#"{"uuid": "m1"}"#).unwrap().store(&mut output);
        *output.last_mut().unwrap() = 3 << 5;

        assert_eq!(Message::load(&mut Input(&output)), None);
    }
}
