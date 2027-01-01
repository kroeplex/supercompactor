//! Writes JSON as Python's `json.dumps(value, ensure_ascii=False)` does, with the keys in their
//! order and Python's numbers and escapes, or as a store's logs have it.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::json::scan;
use crate::json::string;

/// The most digits that Python reads an integer of.
const MOST_DIGITS: usize = 4300;

/// How a value is written.
#[derive(Clone, Copy, Debug)]
pub struct Style {
    /// What's between two items, and between a key and its value.
    separator: &'static str,
    colon: &'static str,

    /// Whether `null` stands for a number that JSON doesn't have, which is `NaN` or one that's
    /// too large for a float, and for an integer that's too long for Python.
    is_strict: bool,
}

impl Style {
    /// As Python's `json.dumps` does.
    pub const PYTHON: Self = Self {
        separator: ", ",
        colon: ": ",
        is_strict: false,
    };

    /// As a store's logs have it, which any program can read.
    pub const LOG: Self = Self {
        separator: ",",
        colon: ":",
        is_strict: true,
    };
}

/// Appends a string, with its quotes.
pub fn write_string(out: &mut String, string: &str) {
    out.push('"');

    for character in string.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\0'..' ' => write!(out, "\\u{:04x}", u32::from(character)).unwrap(),
            _ => out.push(character),
        }
    }

    out.push('"');
}

/// A float as Python's `repr` writes it: the fewest digits that read back as the same float,
/// with an exponent of at least two digits below 1e-4 and from 1e16 on.
fn float(number: f64) -> String {
    let shortest = format!("{number:e}");
    let fraction = shortest.split_once('.').map_or("", |(_, rest)| rest);
    let precision = fraction.find('e').unwrap_or_default();

    // Of two that are as near to the float, Python takes the one that ends in an even digit,
    // as rounding to that many digits does.
    let rounded = format!("{number:.precision$e}");
    let is_same = rounded.parse() == Ok(number);
    let scientific = if is_same { rounded } else { shortest };

    match scientific.split_once('e') {
        Some((digits, exponent)) => {
            let sign = if digits.starts_with('-') { "-" } else { "" };
            let significant = digits.replace(['-', '.'], "");
            let power: i32 = exponent.parse().unwrap_or_default();
            let places = power.unsigned_abs() as usize;

            match power {
                0..16 => {
                    let whole = places + 1;
                    let padded = format!("{significant:0<width$}", width = whole + 1);

                    format!("{sign}{}.{}", &padded[..whole], &padded[whole..])
                }
                -4..0 => format!("{sign}0.{}{significant}", "0".repeat(places - 1)),
                _ => format!("{digits}e{power:+03}"),
            }
        }

        // One too large for a float has no exponent.
        None if number > 0.0 => "Infinity".to_owned(),
        None => "-Infinity".to_owned(),
    }
}

/// A number or a word, such as `1E5` or `NaN`, as Python writes it.
fn scalar(token: &str) -> String {
    let is_float =
        token.ends_with(|last: char| last.is_ascii_digit()) && token.contains(['.', 'e', 'E']);

    if is_float {
        token.parse().map_or_else(|_| token.to_owned(), float)
    } else if token == "-0" {
        // Python's integers have no negative zero.
        "0".to_owned()
    } else {
        token.to_owned()
    }
}

/// Whether any program can read this number or word.
fn is_portable(scalar: &str) -> bool {
    let digits = scalar.trim_start_matches('-');

    !digits.ends_with("NaN") && !digits.ends_with("Infinity") && digits.len() <= MOST_DIGITS
}

/// A member written into an object that's still open.
struct Member {
    key: String,

    /// Where it starts in what's written, at its key.
    start: usize,
}

/// Leaves each key of the object at the end of `out` once: in its first place, with its last
/// value.
/// This copies the object again. Nested in each other, repeats would make that slow, but a
/// program that builds an object before it writes it can't repeat a key.
fn drop_repeats(out: &mut String, members: &[Member], separator: &str) {
    let mut last: BTreeMap<&str, usize> = members
        .iter()
        .enumerate()
        .map(|(i, member)| (member.key.as_str(), i))
        .collect();

    if last.len() < members.len() {
        let written = |i: usize| {
            let end = members
                .get(i + 1)
                .map_or(out.len(), |next| next.start - separator.len());

            &out[members[i].start..end]
        };

        let kept: Vec<&str> = members
            .iter()
            .filter_map(|member| last.remove(member.key.as_str()))
            .map(written)
            .collect();

        let kept = kept.join(separator);

        out.truncate(members[0].start);
        out.push_str(&kept);
    }
}

/// A value's JSON in this style, from the JSON that it was read from, which has been checked.
pub fn write(json: &[u8], style: Style) -> String {
    let mut out = String::with_capacity(json.len());

    // The members of each object that's open, and `None` for each array.
    let mut open: Vec<Option<Vec<Member>>> = Vec::new();
    let mut before_key = false;
    let mut at = 0;

    while let Some(byte) = json.get(at) {
        let mut end = at + 1;

        match byte {
            b'{' | b'[' => {
                before_key = *byte == b'{';
                open.push(before_key.then(Vec::new));
                out.push(char::from(*byte));
            }
            b'}' | b']' => {
                let members = open.pop().flatten().unwrap_or_default();

                drop_repeats(&mut out, &members, style.separator);
                out.push(char::from(*byte));
            }
            b',' => {
                before_key = matches!(open.last(), Some(Some(_)));
                out.push_str(style.separator);
            }
            b':' => {
                before_key = false;
                out.push_str(style.colon);
            }
            b' ' | b'\t' | b'\n' | b'\r' => {}
            _ => {
                end = scan::leaf_end(json, at).expect("a value's JSON has been checked");
                let leaf = &json[at..end];
                let start = out.len();

                if *byte == b'"' {
                    write_string(&mut out, &string::read(leaf));
                } else {
                    let scalar = scalar(&String::from_utf8_lossy(leaf));

                    out.push_str(if is_portable(&scalar) || !style.is_strict {
                        &scalar
                    } else {
                        "null"
                    });
                }

                if before_key && let Some(Some(members)) = open.last_mut() {
                    let key = out[start..].to_owned();

                    members.push(Member { key, start });
                }
            }
        }

        at = end;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewrite(json: &str) -> String {
        write(json.as_bytes(), Style::PYTHON)
    }

    #[test]
    fn write_spaces_items_as_python_does() {
        assert_eq!(
            rewrite("{\"path\":\"a.txt\" ,\"lines\" : [1,2 ,3],\"none\":{ },\"empty\":[ ]}"),
            r#"{"path": "a.txt", "lines": [1, 2, 3], "none": {}, "empty": []}"#
        );
    }

    #[test]
    fn write_formats_floats_as_python_does() {
        let cases = [
            ("1E5", "100000.0"),
            ("1e-5", "1e-05"),
            // A power of two. The nearest number with as many digits is the float below it.
            ("5.684341886080802e-14", "5.684341886080802e-14"),
            ("0.0001", "0.0001"),
            ("0.00012345", "0.00012345"),
            ("0.000012345", "1.2345e-05"),
            ("1e15", "1000000000000000.0"),
            ("9999999999999998.0", "9999999999999998.0"),
            ("1e16", "1e+16"),
            ("12345678901234567890.0", "1.2345678901234567e+19"),
            ("1.50", "1.5"),
            ("-1.0e+300", "-1e+300"),
            ("5e-324", "5e-324"),
            ("1e-400", "0.0"),
            ("-0.0", "-0.0"),
            ("0.1000000000000000055", "0.1"),
            ("12.5", "12.5"),
            ("-0.00125", "-0.00125"),
            ("159092460100137.125", "159092460100137.12"),
            ("1209948631969899.25", "1209948631969899.2"),
            ("1209948631969899.75", "1209948631969899.8"),
            ("9007199254740993", "9007199254740993"),
            ("9007199254740993.0", "9007199254740992.0"),
            ("2.2250738585072014e-308", "2.2250738585072014e-308"),
            ("1.7976931348623157e308", "1.7976931348623157e+308"),
            ("1e400", "Infinity"),
            ("-1e400", "-Infinity"),
        ];

        for (json, expected) in cases {
            assert_eq!(rewrite(json), expected, "{json}");
        }
    }

    #[test]
    fn write_keeps_integers_and_words() {
        for json in [
            "0",
            "-7",
            "123456789012345678901234567890",
            "true",
            "false",
            "null",
            "NaN",
            "Infinity",
            "-Infinity",
        ] {
            assert_eq!(rewrite(json), json);
        }

        assert_eq!(rewrite("-0"), "0");
    }

    #[test]
    fn write_escapes_only_what_python_does() {
        assert_eq!(
            rewrite(
                r#""\u0022 \\ \/ \b\f\n\r\t \u0000\u001F \u007f\u00e9\u2028 \ud83d\ude00 \ud83d""#
            ),
            "\"\\\" \\\\ / \\b\\f\\n\\r\\t \\u0000\\u001f \u{7f}\u{e9}\u{2028} \u{1f600} \u{fffd}\""
        );
    }

    #[test]
    fn write_gives_a_repeated_key_its_last_value_in_its_first_place() {
        assert_eq!(
            rewrite(r#"{"a":1,"b":{"c":1,"c":[2]},"\u0061":3,"d":4,"b":5}"#),
            r#"{"a": 3, "b": 5, "d": 4}"#
        );
        assert_eq!(
            rewrite(r#"[{"b":{"c":1,"c":[2]}},{"c":0}]"#),
            r#"[{"b": {"c": [2]}}, {"c": 0}]"#
        );
        assert_eq!(rewrite(r#"{"a":"a","a":"b"}"#), r#"{"a": "b"}"#);
    }

    #[test]
    fn write_takes_any_depth() {
        let depth = 200_000;
        let json = format!("{}1{}", r#"{"a":["#.repeat(depth), "]}".repeat(depth));
        let expected = format!("{}1{}", r#"{"a": ["#.repeat(depth), "]}".repeat(depth));

        assert!(rewrite(&json) == expected);
    }

    #[test]
    fn write_puts_no_integer_into_a_log_that_python_cant_read() {
        let longest = "9".repeat(4300);
        let log = |json: &str| write(json.as_bytes(), Style::LOG);

        assert_eq!(log(&longest), longest);
        assert_eq!(log(&format!("-{longest}")), format!("-{longest}"));
        assert_eq!(log(&format!("{longest}0")), "null");
    }

    #[test]
    fn write_fits_a_log() {
        let json =
            r#"{"a": [1, 1e400, -1e400], "b": {"c": NaN, "d": "NaN, x: y"}, "a": -Infinity}"#;

        assert_eq!(
            write(json.as_bytes(), Style::LOG),
            r#"{"a":null,"b":{"c":null,"d":"NaN, x: y"}}"#
        );
        assert_eq!(write(b"[1, 1e400, 2.50]", Style::LOG), "[1,null,2.5]");
    }
}
