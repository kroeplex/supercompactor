//! JSON as Python's `json` module reads and writes it, which takes more than most parsers:
//! `NaN` and `Infinity`, integers of any length, half of a surrogate pair, and a key given
//! twice, whose last value counts. Nesting can be any depth.
//!
//! Nothing is built that isn't asked for: a value is a piece of the text it was read from.

mod scan;
mod string;
mod write;
mod build;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

pub use crate::json::build::Builder;
pub use crate::json::build::Json;
use crate::json::scan::Next;
use crate::json::write::Style;

/// A JSON value: its text, which has been checked, without white space around it.
#[derive(Clone, Copy)]
pub struct Value<'a>(&'a [u8]);

impl fmt::Debug for Value<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&String::from_utf8_lossy(self.0))
    }
}

impl<'a> Value<'a> {
    /// The value that `json` is, with any white space around it, or `None` if it isn't one.
    /// What's wrong with it isn't told, as no caller needs more than that something is.
    pub fn parse(json: &'a [u8]) -> Option<Self> {
        let start = scan::space_end(json, 0);
        let end = scan::value_end(json, start)?;

        (scan::space_end(json, end) == json.len()).then(|| Self(&json[start..end]))
    }

    /// A string's text, with U+FFFD for what isn't a whole character, or `None` for a value
    /// that isn't a string.
    pub fn text(self) -> Option<Cow<'a, str>> {
        self.0.starts_with(b"\"").then(|| string::read(self.0))
    }

    /// Whether this is the string `text`.
    pub fn is(self, text: &str) -> bool {
        self.text().is_some_and(|own| own == text)
    }

    /// Whether this is `null`.
    pub fn is_null(self) -> bool {
        self.0 == b"null"
    }

    /// Whether this is `true`.
    pub fn is_true(self) -> bool {
        self.0 == b"true"
    }

    /// A boolean's value, or `None` for a value that isn't one.
    pub fn boolean(self) -> Option<bool> {
        match self.0 {
            b"true" => Some(true),
            b"false" => Some(false),
            _ => None,
        }
    }

    /// Whether Python takes this as true in a condition: it isn't `false`, `null`, zero or
    /// empty.
    pub fn is_truthy(self) -> bool {
        match self.0 {
            b"false" | b"null" | b"\"\"" => false,
            [b'{' | b'[', rest @ ..] => !matches!(rest[scan::space_end(rest, 0)], b'}' | b']'),
            [b'-' | b'0'..=b'9', ..] => self.number() != Some(0.0),
            _ => true,
        }
    }

    /// A number's value, as near as a float gets, or `None` for a value that isn't a number.
    fn number(self) -> Option<f64> {
        std::str::from_utf8(self.0).ok()?.parse().ok()
    }

    /// An integer's value, or `None` for one that doesn't fit and for any other value.
    pub fn integer(self) -> Option<i64> {
        std::str::from_utf8(self.0).ok()?.parse().ok()
    }

    /// An array's items, or `None` for a value that isn't an array.
    pub fn items(self) -> Option<Vec<Self>> {
        let mut items = Vec::new();
        let mut next = scan::first_item(self.0, self.0.starts_with(b"[").then_some(1)?, b']')?;

        while let Next::Item(start) = next {
            let end = scan::value_end(self.0, start)?;

            items.push(Self(&self.0[start..end]));
            next = scan::next_item(self.0, end, b']')?;
        }

        Some(items)
    }

    /// An object's members, or `None` for a value that isn't an object.
    pub fn object(self) -> Option<Object<'a>> {
        Object::parse(self.0)
    }

    /// How deep arrays and objects are nested in this value, itself included.
    pub fn depth(self) -> usize {
        scan::depth(self.0)
    }

    /// This value as Python's `json.dumps(value, ensure_ascii=False)` writes it.
    pub fn to_json(self) -> String {
        write::write(self.0, Style::PYTHON)
    }

    /// This value as a line of a store's log has it, which any program can read: `null` stands
    /// for a number that JSON doesn't have, or that Python doesn't read.
    pub fn to_log(self) -> Json {
        Json::written(write::write(self.0, Style::LOG))
    }

    /// The JSON that this value was read from.
    pub fn to_source(self) -> Json {
        Json::written(String::from_utf8_lossy(self.0).into_owned())
    }
}

/// A JSON object's members, in order, each time a key is given. The default has none.
#[derive(Clone, Debug, Default)]
pub struct Object<'a>(Vec<(Value<'a>, Value<'a>)>);

impl<'a> Object<'a> {
    /// The object that `json` is, with any white space around it, or `None` if it isn't one.
    pub fn parse(json: &'a [u8]) -> Option<Self> {
        let mut members = Vec::new();
        let start = scan::space_end(json, 0);
        let opened = (json.get(start) == Some(&b'{')).then_some(start + 1)?;
        let mut next = scan::first_item(json, opened, b'}')?;

        let end = loop {
            match next {
                Next::Closed(end) => break end,
                Next::Item(key) => {
                    let key_end = scan::string_end(json, key)?;
                    let value = scan::member_value(json, key_end)?;
                    let value_end = scan::value_end(json, value)?;

                    members.push((Value(&json[key..key_end]), Value(&json[value..value_end])));
                    next = scan::next_item(json, value_end, b'}')?;
                }
            }
        };

        (scan::space_end(json, end) == json.len()).then_some(Self(members))
    }

    /// The value of `key`, the last if it's given more than once.
    pub fn get(&self, key: &str) -> Option<Value<'a>> {
        self.0
            .iter()
            .rev()
            .find(|(name, _)| name.is(key))
            .map(|(_, value)| *value)
    }

    /// Each member once, in its key's first place, with its last value, as in a Python `dict`.
    pub fn members(&self) -> Vec<(Cow<'a, str>, Value<'a>)> {
        let mut members: Vec<(Cow<'a, str>, Value<'a>)> = Vec::new();
        let mut places = BTreeMap::new();

        for (key, value) in &self.0 {
            let key = key.text().unwrap_or_default();
            let place = *places.entry(key.clone()).or_insert(members.len());

            if let Some(member) = members.get_mut(place) {
                member.1 = *value;
            } else {
                members.push((key, *value));
            }
        }

        members
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(json: &str) -> Value<'_> {
        Value::parse(json.as_bytes()).unwrap()
    }

    fn object(json: &str) -> Object<'_> {
        Object::parse(json.as_bytes()).unwrap()
    }

    #[test]
    fn parse_takes_white_space_around_a_value_and_nothing_else() {
        assert!(Value::parse(b" \t\r\n[1] \r\n").is_some());
        assert!(Value::parse(b"[1] 2").is_none());
        assert!(Value::parse(b"  ").is_none());
        assert!(Object::parse(b" {} \r\n").is_some());
        assert!(Object::parse(b"{}{}").is_none());
    }

    #[test]
    fn parse_takes_bytes_that_arent_utf_8_in_a_string_only() {
        assert_eq!(
            Value::parse(b"\"caf\xe9\"").unwrap().text().unwrap(),
            "caf\u{fffd}"
        );
        assert!(Value::parse(b"[1, \xe9]").is_none());
    }

    #[test]
    fn object_parse_refuses_other_values() {
        for json in ["[1]", "null", "\"{}\"", "1", ""] {
            assert!(Object::parse(json.as_bytes()).is_none(), "{json}");
        }
    }

    #[test]
    fn get_gives_the_last_value_of_a_repeated_key() {
        let message = object(r#"{"role": "user", "id": 1, "role": "assistant"}"#);

        assert!(message.get("role").unwrap().is("assistant"));
        assert!(message.get("content").is_none());
    }

    #[test]
    fn get_finds_a_key_written_with_escapes() {
        let message = object(r#"{"r\u006fle": "user"}"#);

        assert!(message.get("role").unwrap().is("user"));
    }

    #[test]
    fn is_compares_the_text_and_not_the_json() {
        assert!(value(r#""user""#).is("user"));
        assert!(value(r#""us\u0065r""#).is("user"));
        assert!(!value(r#""users""#).is("user"));
        assert!(!value("1").is("1"));
        assert!(!value("null").is(""));

        // The same length as the JSON, which has a line break in it.
        assert!(value(r#""C:\new""#).is("C:\new"));
        assert!(!value(r#""C:\new""#).is(r"C:\new"));
    }

    #[test]
    fn is_and_get_take_bytes_that_arent_utf_8_as_text_does() {
        let message = Object::parse(b"{\"caf\xe9\": \"\xe9\"}").unwrap();

        assert!(message.get("caf\u{fffd}").unwrap().is("\u{fffd}"));
        assert!(message.get("caf").is_none());
    }

    #[test]
    fn object_gives_an_objects_members() {
        let message = value(r#"{"role": "user"}"#).object().unwrap();

        assert!(message.get("role").unwrap().is("user"));
        assert!(value("[1]").object().is_none());
    }

    #[test]
    fn debug_shows_the_json() {
        assert_eq!(format!("{:?}", value(r#" "hi" "#)), r#""hi""#);
    }

    #[test]
    fn is_null_takes_nothing_else() {
        assert!(value("null").is_null());
        assert!(!value("\"null\"").is_null());
        assert!(!value("0").is_null());
    }

    #[test]
    fn is_truthy_is_pythons() {
        let falsy = [
            "false", "null", "\"\"", "0", "-0", "0.0", "-0.0", "0e5", "1e-400", "[]", "[ ]", "{}",
            "{ }",
        ];
        let truthy = [
            "true",
            "\" \"",
            "\"false\"",
            "1",
            "-0.1",
            "1e400",
            "-Infinity",
            "NaN",
            "[0]",
            "{\"a\":0}",
        ];

        for json in falsy {
            assert!(!value(json).is_truthy(), "{json}");
        }

        for json in truthy {
            assert!(value(json).is_truthy(), "{json}");
        }
    }

    #[test]
    fn integer_reads_integers_that_fit() {
        assert_eq!(value("3").integer(), Some(3));
        assert_eq!(value("-3").integer(), Some(-3));
        assert_eq!(value("3.0").integer(), None);
        assert_eq!(value("123456789012345678901234567890").integer(), None);
        assert_eq!(value("\"3\"").integer(), None);
    }

    #[test]
    fn items_lists_an_arrays_values() {
        let items = value(r#"[1, "two" , [3, 4], {}]"#).items().unwrap();

        assert_eq!(items.len(), 4);
        assert!(items[1].is("two"));
        assert_eq!(items[2].items().unwrap().len(), 2);
        assert!(value("[ ]").items().unwrap().is_empty());
        assert!(value("{}").items().is_none());
        assert!(value("\"[]\"").items().is_none());
    }
}
