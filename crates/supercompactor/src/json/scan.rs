//! Finds where a JSON value ends, checking on the way that it's JSON as Python's `json`
//! module takes it. It builds nothing, and keeps what's open in a `Vec`, so no depth of
//! nesting overflows the stack.

/// A byte of 1 in each of a word's eight bytes.
const ONES: u64 = u64::MAX / 0xff;

/// The top bit of each of a word's eight bytes.
const TOPS: u64 = ONES * 0x80;

/// What comes next in an array or an object.
pub enum Next {
    /// An item, which starts here: in an object, with its key.
    Item(usize),

    /// Nothing, as it closed just before here.
    Closed(usize),
}

/// Where the white space from `at` on ends.
pub fn space_end(text: &[u8], at: usize) -> usize {
    let spaces = text[at..]
        .iter()
        .take_while(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
        .count();

    at + spaces
}

/// The top bit of each byte in `word` that's below `limit`, which is at most 0x80. Bytes
/// above such a one can be marked too, so only the lowest mark counts.
fn below(word: u64, limit: u64) -> u64 {
    word.wrapping_sub(ONES * limit) & !word & TOPS
}

/// Where the next byte is that a string can't hold as it is, which is a quote, a backslash or
/// a control character; or the text's end.
fn plain_end(text: &[u8], start: usize) -> usize {
    let mut at = start;
    let mut marks = 0;

    while marks == 0
        && let Some(bytes) = text[at..].first_chunk()
    {
        let word = u64::from_le_bytes(*bytes);
        let quotes = below(word ^ (ONES * u64::from(b'"')), 1);
        let backslashes = below(word ^ (ONES * u64::from(b'\\')), 1);

        marks = quotes | backslashes | below(word, 0x20);
        at += marks.trailing_zeros() as usize / 8;
    }

    let rest = text[at..]
        .iter()
        .take_while(|byte| !matches!(byte, b'"' | b'\\' | 0..0x20))
        .count();

    at + rest
}

/// Where the escape that starts at `at`, with its backslash, ends.
fn escape_end(text: &[u8], at: usize) -> Option<usize> {
    let end = match text.get(at + 1)? {
        b'u' => at + 6,
        b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => at + 2,
        _ => None?,
    };

    text.get(at + 2..end)?
        .iter()
        .all(u8::is_ascii_hexdigit)
        .then_some(end)
}

/// Where the string that starts at `at`, with its quote, ends.
pub fn string_end(text: &[u8], at: usize) -> Option<usize> {
    let opens = *text.get(at)? == b'"';
    let mut end = opens.then(|| plain_end(text, at + 1))?;

    while *text.get(end)? == b'\\' {
        end = plain_end(text, escape_end(text, end)?);
    }

    (text[end] == b'"').then_some(end + 1)
}

/// Where the number that starts at `at` ends. A fraction or an exponent without digits isn't
/// part of it.
fn number_end(text: &[u8], at: usize) -> Option<usize> {
    let digits_end = |at: usize| {
        at + text[at..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };

    let whole = at + usize::from(text.get(at) == Some(&b'-'));

    let mut end = match text.get(whole)? {
        b'0' => whole + 1,
        b'1'..=b'9' => digits_end(whole),
        _ => None?,
    };

    if text.get(end) == Some(&b'.') && digits_end(end + 1) > end + 1 {
        end = digits_end(end + 1);
    }

    if matches!(text.get(end), Some(b'e' | b'E')) {
        let signed = matches!(text.get(end + 1), Some(b'+' | b'-'));
        let exponent = end + 1 + usize::from(signed);

        if digits_end(exponent) > exponent {
            end = digits_end(exponent);
        }
    }

    Some(end)
}

/// Where the number, `true`, `false`, `null`, `NaN`, `Infinity` or `-Infinity` that starts at
/// `at` ends.
fn scalar_end(text: &[u8], at: usize) -> Option<usize> {
    let word: &[u8] = match text.get(at)? {
        b't' => b"true",
        b'f' => b"false",
        b'n' => b"null",
        b'N' => b"NaN",
        b'I' => b"Infinity",
        b'-' if text.get(at + 1) == Some(&b'I') => b"-Infinity",
        _ => b"",
    };

    if word.is_empty() {
        number_end(text, at)
    } else {
        text[at..].starts_with(word).then_some(at + word.len())
    }
}

/// Where the string, number or word that starts at `at` ends.
pub fn leaf_end(text: &[u8], at: usize) -> Option<usize> {
    if text.get(at) == Some(&b'"') {
        string_end(text, at)
    } else {
        scalar_end(text, at)
    }
}

/// What comes first in the array or object that opened just before `at`.
pub fn first_item(text: &[u8], at: usize, closer: u8) -> Option<Next> {
    let at = space_end(text, at);

    Some(if *text.get(at)? == closer {
        Next::Closed(at + 1)
    } else {
        Next::Item(at)
    })
}

/// What comes after an item that ends at `at`.
pub fn next_item(text: &[u8], at: usize, closer: u8) -> Option<Next> {
    let at = space_end(text, at);
    let byte = *text.get(at)?;

    if byte == closer {
        Some(Next::Closed(at + 1))
    } else {
        (byte == b',').then(|| Next::Item(space_end(text, at + 1)))
    }
}

/// Where an object's value starts, whose key ends at `at`.
pub fn member_value(text: &[u8], at: usize) -> Option<usize> {
    let colon = space_end(text, at);

    (*text.get(colon)? == b':').then(|| space_end(text, colon + 1))
}

/// Where the value that starts at `start` ends.
pub fn value_end(text: &[u8], start: usize) -> Option<usize> {
    let mut open: Vec<u8> = Vec::new();
    let mut at = start;
    let mut ended = false;

    loop {
        // `at` is where a value starts or, once it has `ended`, where it does.
        let next = match (ended, open.last()) {
            (true, None) => break Some(at),
            (true, Some(closer)) => next_item(text, at, *closer)?,
            (false, _) => match text.get(at)? {
                b'{' => {
                    open.push(b'}');
                    first_item(text, at + 1, b'}')?
                }
                b'[' => {
                    open.push(b']');
                    first_item(text, at + 1, b']')?
                }
                _ => {
                    at = leaf_end(text, at)?;
                    ended = true;
                    continue;
                }
            },
        };

        (at, ended) = match next {
            Next::Closed(end) => {
                open.pop();
                (end, true)
            }
            Next::Item(key) if open.last() == Some(&b'}') => {
                (member_value(text, string_end(text, key)?)?, false)
            }
            Next::Item(value) => (value, false),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether `text` is one value, from its first byte to its last.
    fn is_value(text: &str) -> bool {
        value_end(text.as_bytes(), 0) == Some(text.len())
    }

    #[test]
    fn value_end_takes_what_python_takes() {
        let values = [
            "null",
            "true",
            "false",
            "NaN",
            "Infinity",
            "-Infinity",
            "0",
            "-0",
            "10",
            "-12.50",
            "1e400",
            "1E+5",
            "1e-400",
            "0.1e5",
            r#""""#,
            r#""\"\\\/\b\f\n\r\t\u00e9\uD83D""#,
            "\"\u{7f}\u{85}\u{2028}\"",
            "[]",
            "[ ]",
            "{}",
            "{ }",
            "[1,2]",
            "[\t1 ,\r\n2 ]",
            r#"{"a":[{"b":{}}],"a":null}"#,
            r#"{ "a" : 1 , "b" : [ [ ] ] }"#,
        ];

        for value in values {
            assert!(is_value(value), "{value}");
        }
    }

    #[test]
    fn value_end_refuses_what_python_refuses() {
        let broken = [
            "",
            "nul",
            "None",
            "nan",
            "-NaN",
            "+1",
            "01",
            "-",
            "1.",
            ".5",
            "1e",
            "1e+",
            "0x10",
            "\u{661}",
            "'a'",
            r#"""#,
            r#""a"#,
            r#""a\"#,
            r#""\x41""#,
            r#""\u12""#,
            r#""\u+123""#,
            r#""\ud83d\u12""#,
            "\"\t\"",
            "\"\0\"",
            "[",
            "[1",
            "[1,",
            "[1,]",
            "[,1]",
            "[1 2]",
            "[1}",
            "{",
            "{]",
            r#"{"a"}"#,
            r#"{"a":}"#,
            r#"{"a":1,}"#,
            r#"{a:1}"#,
            r#"{1:1}"#,
            r#"{"a":1 "b":2}"#,
            r#"{"a" "b"}"#,
            "\u{a0}1",
            "\u{feff}{}",
        ];

        for text in broken {
            assert!(!is_value(text), "{text}");
        }
    }

    #[test]
    fn value_end_stops_where_the_value_does() {
        assert_eq!(value_end(b"[1, 2] tail", 0), Some(6));
        assert_eq!(value_end(b"[1, 23]", 4), Some(6));
    }

    #[test]
    fn value_end_takes_any_depth() {
        let depth = 1_000_000;
        let arrays = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        let objects = format!("{}1{}", r#"{"a":"#.repeat(depth), "}".repeat(depth));

        assert!(is_value(&arrays));
        assert!(is_value(&objects));
        assert!(!is_value(&arrays[1..]));
        assert!(!is_value(&arrays[..arrays.len() - 1]));
    }

    #[test]
    fn string_end_finds_each_stop_at_any_offset() {
        // Eight bytes are checked at a time, so each stop has to work in every place.
        for length in 0..24 {
            let plain = "é".repeat(length / 2) + &"x".repeat(length % 2);
            let whole = format!("\"{plain}\"");
            let escaped = format!("\"{plain}\\n\"");
            let control = format!("\"{plain}\u{1f}\"");

            assert_eq!(string_end(whole.as_bytes(), 0), Some(length + 2));
            assert_eq!(string_end(escaped.as_bytes(), 0), Some(length + 4));
            assert_eq!(string_end(control.as_bytes(), 0), None);
        }
    }
}
