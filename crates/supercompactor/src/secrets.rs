//! Keys and tokens in a few known formats, those that are rarely anything else. Each is
//! replaced by `[redacted <kind>]` wherever a text is shown, stored or sent to a model, before
//! it's cut to length, since half of one isn't recognized. What has no shape of its own, such
//! as a password in a config file, stays: nothing could tell it from other text.

use std::fmt;
use std::ops::Range;
use std::sync::LazyLock;

use regex::bytes::Regex;

/// What a kind of key or token looks like.
struct Kind {
    name: &'static str,

    /// Matches one. A group named `value` is what's replaced, or else all of it.
    pattern: Regex,
}

/// Where a word can start: not in the middle of one, but after a JSON escape, a percent escape
/// or a color code, whose last letter or digit looks like part of one.
const START: &str = r"(?:\\[bfnrt]|\\u[0-9A-Fa-f]{4}|%[0-9A-Fa-f]{2}|[0-9;\[][mK]|(?-u:\b))";

/// The kinds, in the order in which they name what could be more than one. To them, a letter
/// that isn't ASCII isn't part of a word, since it isn't part of a key either.
static KINDS: LazyLock<[Kind; 17]> = LazyLock::new(|| {
    // Most kinds only start where a word can, so that the end of a longer word isn't one.
    let kind = |name, starts_word, pattern: &str| {
        let pattern = if starts_word {
            Regex::new(&format!("{START}(?<value>{pattern})"))
        } else {
            Regex::new(pattern)
        };

        Kind {
            name,
            pattern: pattern.unwrap(),
        }
    };

    [
        // A tool that shows a file can put a number, a file's name or a quote mark before each
        // of a key's lines. Such text is taken with the key if the rest of its line is part of
        // one, or if the key's last line follows soon. Otherwise, the key ends at the first
        // character that it can't hold. It never reaches past the end of a JSON string, but it
        // can go on from one string in code to the next, if each holds a line with its break.
        kind(
            "private_key",
            false,
            concat!(
                r"-----BEGIN[A-Z ]{0,40} PRIVATE KEY(?: BLOCK)?-----",
                r#"(?:(?:\s|\\+[nr])+(?:Version|Comment|Hash|Charset|MessageID): [^\n"\\]*)*"#,
                r"(?:-{0,4}(?:[A-Za-z0-9+/=\s:,→]|\\+(?:[nrt/]|u[0-9A-Fa-f]{4}))",
                r#"|[^\n"\\]{1,200}?[A-Za-z0-9+/=]{48,}"#,
                r#"|\\*"(?:[\s,+]|\\+[nrt])*\\*"[A-Za-z0-9+/=]+(?:\\+[nr])+)*"#,
                r#"(?:(?:\\*"(?:[\s,+]|\\+[nrt])*\\*")?[^"]{0,400}?"#,
                "-----END[A-Z ]{0,40} PRIVATE KEY(?: BLOCK)?-----)?",
            ),
        ),
        kind("encoded_private_key", true, "LS0tLS1CRUdJTi[A-Za-z0-9+/=]+"),
        // An app's token has a JWT in it, and so dots, but doesn't end with one.
        kind(
            "github_token",
            true,
            r"gh[pousr]_[A-Za-z0-9._-]{35,}[A-Za-z0-9_-]|github_pat_[A-Za-z0-9_]{22,}",
        ),
        kind("gitlab_token", true, "glpat-[A-Za-z0-9_-]{20,}"),
        kind(
            "slack_token",
            true,
            "xox[abeposr]-[A-Za-z0-9-]{10,}|xapp-[A-Za-z0-9-]{10,}",
        ),
        kind(
            "slack_token",
            false,
            r"https://hooks\.slack\.com/services/[A-Za-z0-9/]+",
        ),
        kind("aws_key", true, r"(?:AKIA|ASIA)[0-9A-Z]{16}(?-u:\b)"),
        kind(
            "aws_secret",
            false,
            concat!(
                "(?i-u:aws_secret_access_key|aws_session_token|SecretAccessKey|SessionToken)",
                r#"(?:\\*["'])?(?:\s|\\+[nrt])*[=:](?:\s|\\+[nrt])*(?:\\*["'])?"#,
                r"(?<value>(?:[A-Za-z0-9/+=]|\\+(?:/|u00(?:2[BbFf]|3[Dd]))){40,})",
            ),
        ),
        kind("google_api_key", true, "AIza[0-9A-Za-z_-]{35}"),
        kind("anthropic_key", true, "sk-ant-[A-Za-z0-9_-]{20,}"),
        kind(
            "openai_key",
            true,
            "sk-(?:proj|svcacct|admin)-[A-Za-z0-9_-]{20,}",
        ),
        kind(
            "stripe_key",
            true,
            "(?:sk|rk)_(?:live|test)_[A-Za-z0-9]{16,}",
        ),
        kind("npm_token", true, r"npm_[A-Za-z0-9]{36}(?-u:\b)"),
        kind("pypi_token", true, "pypi-AgEIcHlwaS5vcmc[A-Za-z0-9_-]{50,}"),
        kind("huggingface_token", true, r"hf_[A-Za-z]{34}(?-u:\b)"),
        kind(
            "jwt",
            true,
            r"eyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+",
        ),
        // It doesn't reach past the end of a JSON string.
        kind(
            "url_password",
            false,
            r#"(?-u)://[^/?#\s:"\\]*:(?<value>[^/?#\s"\\]+)@"#,
        ),
    ]
});

/// The name of each kind.
pub fn kinds() -> Vec<&'static str> {
    let mut names: Vec<&str> = KINDS.iter().map(|kind| kind.name).collect();
    names.dedup();

    names
}

/// A key or token in a text.
struct Found {
    kind: &'static str,

    /// Where what gives it away starts, such as the label before it.
    start: usize,

    value: Range<usize>,
}

/// The keys and tokens in `text`, in order. Each kind is looked for by itself, so they can
/// overlap: a token right after a key that lacks its end is also taken for more of the key.
fn find(text: &[u8]) -> Vec<Found> {
    let mut found = Vec::new();

    for kind in KINDS.iter() {
        found.extend(kind.pattern.captures_iter(text).map(|captures| {
            let whole = captures.get_match();

            Found {
                kind: kind.name,
                start: whole.start(),
                value: captures.name("value").unwrap_or(whole).range(),
            }
        }));
    }

    found.sort_by_key(|found| (found.value.start, found.start));
    found
}

/// `text` with each key or token replaced by `[redacted <kind>]`. It needn't be UTF-8, and
/// every other byte stays as it is.
pub fn blank_bytes(text: &[u8]) -> Vec<u8> {
    let mut blanked = Vec::with_capacity(text.len());
    let mut done = 0;

    for Found { kind, value, .. } in find(text) {
        // One that overlaps the one before only makes that one longer.
        if value.start >= done {
            blanked.extend_from_slice(&text[done..value.start]);
            blanked.extend_from_slice(format!("[redacted {kind}]").as_bytes());
        }

        done = done.max(value.end);
    }

    blanked.extend_from_slice(&text[done..]);
    blanked
}

/// `text` with each key or token replaced by `[redacted <kind>]`.
pub fn blank(text: &str) -> String {
    String::from_utf8(blank_bytes(text.as_bytes())).expect("a key holds only whole characters")
}

/// A text as it was found, which can hold keys and tokens. It's only given out blanked.
#[derive(Clone, Eq, PartialEq)]
pub struct Raw(String);

impl Raw {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    pub fn blank(&self) -> String {
        blank(&self.0)
    }
}

impl fmt::Debug for Raw {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Raw(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeSet;

    use supercompactor_conformance::secrets;
    use supercompactor_conformance::secrets::AWS_SECRET;
    use supercompactor_conformance::secrets::BEGIN;
    use supercompactor_conformance::secrets::END;

    /// A value of each kind, with what gives it away, and the kind's name.
    fn samples() -> Vec<(&'static str, String)> {
        let labelled = [
            ("aws_secret", format!("SecretAccessKey={AWS_SECRET}")),
            (
                "url_password",
                format!("ftp://sam:{}@host", "Xy7".repeat(5)),
            ),
        ];

        secrets::samples().into_iter().chain(labelled).collect()
    }

    /// The first sample of a kind.
    fn sample(kind: &str) -> String {
        let (_, value) = samples().into_iter().find(|(own, _)| *own == kind).unwrap();

        value
    }

    #[test]
    fn kinds_are_those_of_the_samples() {
        let sampled: BTreeSet<&str> = samples().iter().map(|(kind, _)| *kind).collect();

        assert_eq!(kinds().len(), sampled.len());
        assert_eq!(BTreeSet::from_iter(kinds()), sampled);
    }

    #[test]
    fn blank_finds_a_value_beside_letters_that_arent_ascii() {
        for (kind, value) in secrets::samples() {
            assert_eq!(
                blank(&format!(
                    "\u{5bc6}\u{94a5}{value}\u{3002}\u{e9}{value}\u{e9}"
                )),
                format!("\u{5bc6}\u{94a5}[redacted {kind}]\u{3002}\u{e9}[redacted {kind}]\u{e9}")
            );
        }
    }

    #[test]
    fn blank_takes_a_github_token_whole() {
        let tokens = [
            format!("gh{}1234567_{}", "s_", sample("jwt")),
            format!("gh{}1234567_{}-B2_c3", "s_", sample("jwt")),
            format!("gh{}{}", "p_", "Ab1".repeat(120)),
            format!("github{}{}", "_pat_", "Ab1_".repeat(80)),
        ];

        for token in tokens {
            assert_eq!(
                blank(&format!("Used {token}.")),
                "Used [redacted github_token]."
            );
        }
    }

    #[test]
    fn blank_takes_a_key_with_the_numbers_of_its_lines() {
        for after in ["\t", "\u{2192}", r"\t", r"\u2192"] {
            let newline = if after.starts_with('\\') { r"\n" } else { "\n" };
            let lines = [BEGIN, "MIIEvQIBADANBg", "kqhkiG9w0BAQE", END, "the rest"];
            let shown: Vec<String> = (1..)
                .zip(lines)
                .map(|(number, line)| format!("{number:6}{after}{line}"))
                .collect();

            assert_eq!(
                blank(&shown.join(newline)),
                format!("     1{after}[redacted private_key]{newline}     5{after}the rest")
            );
        }
    }

    #[test]
    fn blank_takes_a_key_with_anything_before_its_lines() {
        let (line, last) = ("MIIEvQIBADANBgkq".repeat(4), "kiG9w0==");
        let key = [BEGIN, &line, &line, last, END];

        for before in [
            "certs/key.pem-",
            "> ",
            "# ",
            " 12 | ",
            " 12 \u{2502} ",
            "2026-12-01T12:00:00.1234567Z ",
            "\u{1b}[32m+\u{1b}[m",
            r"\u001b[32m+",
        ] {
            let newline = if before.starts_with('\\') {
                r"\n"
            } else {
                "\n"
            };
            let shown = |lines: &[&str]| {
                let lines: Vec<String> =
                    lines.iter().map(|line| format!("{before}{line}")).collect();

                blank(&format!("{}{newline}the rest", lines.join(newline)))
            };
            let blanked = format!("{before}[redacted private_key]{newline}the rest");

            assert_eq!(shown(&key), blanked);

            // Cut off, as by a tool that shows only so many lines after a match.
            assert!(!shown(&key[..3]).contains(&line[..8]), "{before}");
        }
    }

    #[test]
    fn blank_takes_a_key_written_as_strings_in_code() {
        let line = "MIIEvQIBADANBgkq".repeat(4);
        let code = [BEGIN, &line, &line, "kiG9w0==", END].join("\\n\" +\n\t\"");

        assert_eq!(
            blank(&format!("key := \"{code}\"")),
            "key := \"[redacted private_key]\""
        );

        // The same in JSON.
        let code = code.replace('\\', r"\\").replace('"', r#"\""#);
        let code = code.replace('\n', r"\n").replace('\t', r"\t");

        assert_eq!(
            blank(&format!(r#"{{"text": "key := \"{code}\"", "id": 1}}"#)),
            r#"{"text": "key := \"[redacted private_key]\"", "id": 1}"#
        );
    }

    #[test]
    fn blank_never_reaches_past_a_json_string() {
        let long = "QUJD".repeat(16);

        for (text, blanked) in [
            (BEGIN.to_owned(), "[redacted private_key]"),
            (format!(r"{BEGIN}\nComment: x"), "[redacted private_key]"),
            (format!("{BEGIN}. Done"), "[redacted private_key]. Done"),
            (format!("ftp://sam:{}", "x"), "ftp://sam:x"),
        ] {
            for quote in [r#"""#, r#"\""#] {
                let record = |text: &str| {
                    format!(
                        "{{{quote}a{quote}:{quote}{text}{quote},{quote}b{quote}:{quote}{long}@host {END}{quote}}}"
                    )
                };

                assert_eq!(blank(&record(&text)), record(blanked));
            }
        }
    }

    #[test]
    fn blank_takes_a_labelled_value_with_escapes() {
        for (character, escape) in [("/", r"\/"), ("/", r"\u002f"), ("+", r"\u002B")] {
            let secret = AWS_SECRET.replace('/', character);

            for text in [&secret, &format!("{character}{}", &secret[1..])] {
                let shown = format!(r#"{{"SecretAccessKey": "{text}", "n": 1}}"#);

                assert_eq!(
                    blank(&shown.replace(character, escape)),
                    r#"{"SecretAccessKey": "[redacted aws_secret]", "n": 1}"#
                );
            }
        }
    }

    #[test]
    fn blank_takes_a_long_session_token_whole() {
        assert_eq!(
            blank(&format!("AWS_SESSION_TOKEN={}==", AWS_SECRET.repeat(8))),
            "AWS_SESSION_TOKEN=[redacted aws_secret]"
        );
    }

    #[test]
    fn blank_leaves_what_follows_a_header_that_was_only_mentioned() {
        let text = format!("Looked for {BEGIN}. Found it in app/config.py (see 12 above).\nDone.");

        assert_eq!(
            blank(&text),
            "Looked for [redacted private_key]. Found it in app/config.py (see 12 above).\nDone."
        );
    }

    #[test]
    fn blank_takes_a_pgp_key_with_its_version() {
        let line = |edge: &str| format!("-----{edge} PGP PRIVATE {}-----", "KEY BLOCK");
        let shown = format!(
            "{}\nVersion: GnuPG v2.0.22 (GNU/Linux)\n\nMIIE",
            line("BEGIN")
        );

        assert_eq!(blank(&shown), "[redacted private_key]");
        assert_eq!(blank(&shown.replace('\n', r"\n")), "[redacted private_key]");
    }

    #[test]
    fn blank_finds_a_value_after_a_color_or_percent_escape() {
        for (kind, value) in secrets::samples() {
            for before in [
                "\u{1b}[32m",
                "\u{1b}[01;31m\u{1b}[K",
                r"\u001b[32m",
                "%3D",
                "%2f",
            ] {
                assert_eq!(
                    blank(&format!("see {before}{value}")),
                    format!("see {before}[redacted {kind}]")
                );
            }
        }
    }

    #[test]
    fn blank_takes_a_value_on_the_line_after_its_label() {
        for between in [":\n  \"", r#":\n  \""#, r#"\\\" :\\n\\\""#] {
            assert_eq!(
                blank(&format!("aws_secret_access_key{between}{AWS_SECRET}\"")),
                format!("aws_secret_access_key{between}[redacted aws_secret]\"")
            );
        }
    }

    #[test]
    fn blank_takes_a_key_with_escaped_slashes() {
        assert_eq!(
            blank(&format!(r#""{BEGIN}\u000aMIIE\/vQIB\u002fADAN""#)),
            r#""[redacted private_key]""#
        );
    }

    #[test]
    fn blank_takes_two_keys_of_which_the_first_is_cut_off() {
        let half = format!("{BEGIN}\nMIIE--vQ-");

        assert_eq!(
            blank(&format!("{half}{half}\n{END} {BEGIN}")),
            "[redacted private_key] [redacted private_key]"
        );
    }

    #[test]
    fn blank_finds_what_another_kind_runs_into() {
        let (token, jwt) = (sample("github_token"), sample("jwt"));

        assert_eq!(
            blank(&format!("{BEGIN}\nMIIE\n{token}")),
            "[redacted private_key]"
        );
        assert_eq!(
            blank(&format!("{token}{}", sample("private_key"))),
            "[redacted github_token]"
        );
        assert_eq!(
            blank(&format!("{BEGIN}\nMIIE {jwt}.")),
            "[redacted private_key]."
        );
        assert_eq!(
            blank(&format!("https://{token}:{}@host", "x-oauth-basic")),
            "https://[redacted github_token]:[redacted url_password]@host"
        );
        assert_eq!(
            blank(&format!("https://sam:{token}@host")),
            "https://sam:[redacted url_password]@host"
        );
    }

    #[test]
    fn blank_takes_all_of_a_value_with_another_inside() {
        assert_eq!(
            blank(&format!("https://sam:Xy7-{}-Xy7@host", sample("aws_key"))),
            "https://sam:[redacted url_password]@host"
        );
    }

    #[test]
    fn blank_leaves_the_end_of_a_longer_word() {
        for text in ["task-proj-migrate-the-database-schema", "self_abcdefghij"] {
            let text = format!("{text}{text}{text}{text}");

            assert_eq!(blank(&text), text);
        }

        // What starts in the middle of it can be one.
        assert_eq!(
            blank(&format!("task-proj-{}", sample("openai_key"))),
            "task-proj-[redacted openai_key]"
        );

        // The word's end isn't one, and the next word is.
        let token = sample("huggingface_token");

        assert_eq!(
            blank(&format!("s{token} {token}")),
            format!("s{token} [redacted huggingface_token]")
        );
    }

    #[test]
    fn blank_bytes_takes_a_password_that_isnt_utf8() {
        let text = [b"ftp://sam:\xff\xfe".as_slice(), b"!\xe9@host \xff"].concat();

        assert_eq!(
            blank_bytes(&text),
            b"ftp://sam:[redacted url_password]@host \xff"
        );
    }

    #[test]
    fn blank_leaves_nothing_of_a_value_whatever_it_follows() {
        let samples = samples();
        let secret = |value: &str| {
            let end = value.trim_end_matches("@host").to_owned();

            end[end.len() - 6..].to_owned()
        };

        for (first_kind, first) in &samples {
            for (second_kind, second) in &samples {
                for between in [" ", "\n", r"\n", r"\u003c", "\"", ".", ":", "&b=", "\u{e9}"] {
                    let blanked = blank(&format!("{first}{between}{second}"));

                    for value in [first, second] {
                        assert!(
                            !blanked.contains(&secret(value)),
                            "{first_kind}, {between:?}, {second_kind}: {blanked}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn raw_shows_its_text_only_blanked() {
        let token = sample("github_token");
        let raw = Raw::new(format!("Used {token}"));

        assert_eq!(raw.blank(), "Used [redacted github_token]");
        assert!(!format!("{raw:?}").contains(&token));
    }
}
