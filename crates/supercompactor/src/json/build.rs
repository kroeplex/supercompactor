//! Builds JSON that fits on one line and has no spaces, as the lines of a store's logs are.

use std::fmt;

use crate::json::write;

/// The JSON of a value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Json(String);

impl Json {
    /// A string's JSON.
    pub fn text(text: &str) -> Self {
        let mut json = String::new();
        write::write_string(&mut json, text);

        Self(json)
    }

    pub fn null() -> Self {
        Self("null".to_owned())
    }

    /// A number's JSON.
    pub fn integer(value: i64) -> Self {
        Self(value.to_string())
    }

    /// A boolean's JSON.
    pub fn boolean(value: bool) -> Self {
        Self(value.to_string())
    }

    /// A whole number's JSON.
    pub fn number(value: usize) -> Self {
        Self(value.to_string())
    }

    /// An array's JSON, from that of each item.
    pub fn array(items: impl IntoIterator<Item = Self>) -> Self {
        let items: Vec<String> = items.into_iter().map(|item| item.0).collect();

        Self(format!("[{}]", items.join(",")))
    }

    /// JSON that has been checked, or that `write` gave.
    pub(super) fn written(json: String) -> Self {
        Self(json)
    }

    /// The JSON as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Json {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// An object, written member by member.
#[derive(Clone, Debug, Default)]
pub struct Builder(String);

impl Builder {
    /// Adds a member.
    pub fn add(&mut self, key: &str, value: &Json) {
        if !self.0.is_empty() {
            self.0.push(',');
        }

        write::write_string(&mut self.0, key);
        self.0.push(':');
        self.0.push_str(&value.0);
    }

    /// Adds a member whose value is a string.
    pub fn text(&mut self, key: &str, text: &str) {
        self.add(key, &Json::text(text));
    }

    /// The object's JSON.
    pub fn finish(self) -> Json {
        Json(format!("{{{}}}", self.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_writes_one_line() {
        let mut inner = Builder::default();
        inner.text("a \"key\"", "two\nlines, é");
        let mut outer = Builder::default();
        outer.add("none", &Json::array([]));
        outer.add("two", &Json::array([Json::text("x"), inner.finish()]));
        outer.add("yes", &Json::boolean(true));

        assert_eq!(
            outer.finish().as_str(),
            r#"{"none":[],"two":["x",{"a \"key\"":"two\nlines, é"}],"yes":true}"#
        );
        assert_eq!(Builder::default().finish().as_str(), "{}");
    }
}
