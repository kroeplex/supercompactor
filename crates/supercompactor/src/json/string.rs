//! Reads the text of a JSON string. What no Rust string can hold comes out as U+FFFD: half of
//! a character that takes two escapes, as when a text was cut in the middle of an emoji, and
//! bytes that aren't UTF-8, which Python's `errors='replace'` replaces alike.

use std::borrow::Cow;

/// The UTF-16 unit that an escape such as `\u00e9` at the start of `text` gives.
fn unit(text: &[u8]) -> Option<u16> {
    let digits: &[u8; 4] = text.strip_prefix(b"\\u")?.first_chunk()?;
    let digits = std::str::from_utf8(digits).ok()?;

    u16::from_str_radix(digits, 16).ok()
}

/// The character that the escape at the start of `text` stands for, and the escape's length,
/// which covers both halves of a pair.
fn escaped(text: &[u8]) -> (char, usize) {
    let after = text.get(6..).unwrap_or_default();

    match unit(text) {
        Some(first) => {
            let units = [first, unit(after).unwrap_or_default()];

            let character = char::decode_utf16(units)
                .next()
                .and_then(Result::ok)
                .unwrap_or(char::REPLACEMENT_CHARACTER);

            (character, 6 * character.len_utf16())
        }
        None => {
            let character = match text[1] {
                b'b' => '\u{8}',
                b'f' => '\u{c}',
                b'n' => '\n',
                b'r' => '\r',
                b't' => '\t',
                byte => char::from(byte),
            };

            (character, 2)
        }
    }
}

/// A string's text, from its JSON, quotes included, which has been checked.
pub fn read(json: &[u8]) -> Cow<'_, str> {
    let mut rest = &json[1..json.len() - 1];

    if rest.contains(&b'\\') {
        let mut text = String::with_capacity(rest.len());

        while let Some(at) = rest.iter().position(|byte| *byte == b'\\') {
            let (character, length) = escaped(&rest[at..]);

            text.push_str(&String::from_utf8_lossy(&rest[..at]));
            text.push(character);
            rest = &rest[at + length..];
        }

        text.push_str(&String::from_utf8_lossy(rest));
        Cow::Owned(text)
    } else {
        String::from_utf8_lossy(rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_borrows_a_string_without_escapes() {
        assert!(matches!(read(br#""plain""#), Cow::Borrowed("plain")));
    }

    #[test]
    fn read_resolves_each_escape() {
        let text = read(br#""a\"b\\c\/d\b\f\n\r\te\u00e9\u00E9""#);

        assert_eq!(text, "a\"b\\c/d\u{8}\u{c}\n\r\te\u{e9}\u{e9}");
    }

    #[test]
    fn read_joins_a_pair_and_replaces_each_half_without_the_other() {
        assert_eq!(read(br#""\ud83d\ude00!""#), "\u{1f600}!");
        assert_eq!(read(br#""cut \ud83d""#), "cut \u{fffd}");
        assert_eq!(read(br#""\ude00\ud83d""#), "\u{fffd}\u{fffd}");
        assert_eq!(read(br#""\ud83d\ud83d\ude00""#), "\u{fffd}\u{1f600}");
        assert_eq!(read(br#""\ud83d\n""#), "\u{fffd}\n");
        assert_eq!(read(br#""\ud83d\u0041""#), "\u{fffd}A");
    }

    #[test]
    fn read_replaces_what_isnt_utf_8_as_python_does() {
        // One U+FFFD for each sequence that's cut short, and one for each other byte.
        assert_eq!(read(b"\"a\xffb\""), "a\u{fffd}b");
        assert_eq!(read(b"\"\xf0\x9f\x98\""), "\u{fffd}");
        assert_eq!(read(b"\"\xf0\x9f\x98\\n\""), "\u{fffd}\n");
        assert_eq!(read(b"\"\xed\xa0\x80\""), "\u{fffd}\u{fffd}\u{fffd}");
        assert_eq!(read(b"\"\xc0\xaf\""), "\u{fffd}\u{fffd}");
    }
}
