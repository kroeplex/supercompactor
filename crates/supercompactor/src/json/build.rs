//! Builds JSON that fits on one line and has no spaces, as the lines of a store's logs are, and
//! breaks it up again for a person.

use std::fmt;

use crate::json::scan;
use crate::json::write;

/// The JSON of a value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Json(String);

impl Json {
    /// The JSON of nothing.
    pub fn null() -> Self {
        Self("null".to_owned())
    }

    /// A string's JSON.
    pub fn text(text: &str) -> Self {
        let mut json = String::new();
        write::write_string(&mut json, text);

        Self(json)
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

    /// The JSON with each item and member on a line of its own, indented by two spaces a level.
    pub fn to_indented(&self) -> String {
        let line_break = |depth: usize| format!("\n{}", "  ".repeat(depth));

        let mut indented = String::new();
        let mut depth = 0;
        let mut at = 0;

        while let Some(&byte) = self.0.as_bytes().get(at) {
            let is_empty = matches!(self.0.get(at..at + 2), Some("[]" | "{}"));

            let end = match byte {
                b'[' | b'{' if is_empty => at + 2,
                b'[' | b'{' | b']' | b'}' | b',' | b':' => at + 1,
                _ => scan::leaf_end(self.0.as_bytes(), at).unwrap_or(self.0.len()),
            };

            if matches!(byte, b']' | b'}') {
                depth -= 1;
                indented.push_str(&line_break(depth));
            }

            indented.push_str(&self.0[at..end]);

            match byte {
                b'[' | b'{' if !is_empty => {
                    depth += 1;
                    indented.push_str(&line_break(depth));
                }
                b',' => indented.push_str(&line_break(depth)),
                b':' => indented.push(' '),
                _ => {}
            }

            at = end;
        }

        indented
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

    #[test]
    fn to_indented_breaks_up_everything_but_strings() {
        let mut inner = Builder::default();
        inner.text("[", r#"a \", {b: [1]}"#);
        inner.text(",", "\\");
        let mut outer = Builder::default();
        outer.add("none", &Json::array([]));
        outer.add("empty", &Builder::default().finish());
        outer.add("two", &Json::array([Json::text("["), inner.finish()]));

        assert_eq!(
            outer.finish().to_indented(),
            r#"{
  "none": [],
  "empty": {},
  "two": [
    "[",
    {
      "[": "a \\\", {b: [1]}",
      ",": "\\"
    }
  ]
}"#
        );
        assert_eq!(Json::array([]).to_indented(), "[]");
    }
}
