//! Builds JSON that fits on one line and has no spaces, as the lines of a store's logs are.

use crate::json::write;

/// A string's JSON.
pub fn quote(text: &str) -> String {
    let mut json = String::new();
    write::write_string(&mut json, text);

    json
}

/// The JSON of an array, from that of each item.
pub fn array(items: impl IntoIterator<Item = String>) -> String {
    let items: Vec<String> = items.into_iter().collect();

    format!("[{}]", items.join(","))
}

/// An object, written member by member.
#[derive(Clone, Debug, Default)]
pub struct Builder(String);

impl Builder {
    /// Adds a member whose value is `json`.
    pub fn json(&mut self, key: &str, json: &str) {
        if !self.0.is_empty() {
            self.0.push(',');
        }

        write::write_string(&mut self.0, key);
        self.0.push(':');
        self.0.push_str(json);
    }

    /// Adds a member whose value is a string.
    pub fn text(&mut self, key: &str, text: &str) {
        self.json(key, &quote(text));
    }

    /// The object's JSON.
    pub fn finish(self) -> String {
        format!("{{{}}}", self.0)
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
        outer.json("none", &array([]));
        outer.json("two", &array([quote("x"), inner.finish()]));

        assert_eq!(
            outer.finish(),
            r#"{"none":[],"two":["x",{"a \"key\"":"two\nlines, é"}]}"#
        );
        assert_eq!(Builder::default().finish(), "{}");
    }
}
