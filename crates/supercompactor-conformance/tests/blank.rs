//! `blank`: which keys and tokens it replaces, and that it leaves everything else as it was.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::secrets;
use supercompactor_conformance::secrets::AWS_SECRET;
use supercompactor_conformance::secrets::BEGIN;
use supercompactor_conformance::secrets::END;

/// What `blank` makes of `text`.
#[track_caller]
fn blank(harness: &Harness, text: impl AsRef<[u8]>) -> Vec<u8> {
    let finished = harness.run_with(&["blank"], text);

    finished.assert_code(0);

    finished.stdout
}

/// What `blank` makes of `text`, as text.
#[track_caller]
fn blank_text(harness: &Harness, text: &str) -> String {
    String::from_utf8(blank(harness, text)).expect("blanked text is UTF-8")
}

/// Each kind of key is replaced by its name, and the text around it is kept.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn blank_replaces_each_kind() {
    Harness::test(|harness| {
        let samples = secrets::samples();
        let input: String = samples
            .iter()
            .map(|(_, secret)| format!("see {secret} here\n"))
            .collect();
        let expected: String = samples
            .iter()
            .map(|(kind, _)| format!("see [redacted {kind}] here\n"))
            .collect();

        assert_eq!(blank_text(harness, &input), expected);
    });
}

/// In JSON, a key can follow an escape such as `\n`, whose last letter would otherwise look
/// like part of a word.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn blank_finds_a_key_after_a_json_escape() {
    Harness::test(|harness| {
        for escape in [r"\n", r"\t", r"\r", r"\b", r"\f", r"\u201c", r"\u003c"] {
            let encoded = |text: &str| text.replace('\n', r"\n");
            let samples = secrets::samples();
            let input: String = samples
                .iter()
                .map(|(_, secret)| format!("\"see{escape}{}{escape}here\"\n", encoded(secret)))
                .collect();
            let expected: String = samples
                .iter()
                .map(|(kind, _)| format!("\"see{escape}[redacted {kind}]{escape}here\"\n"))
                .collect();

            assert_eq!(blank_text(harness, &input), expected, "after {escape}");
        }
    });
}

/// A value that only its label gives away keeps the label.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn blank_keeps_a_label() {
    Harness::test(|harness| {
        let cases = [
            (
                format!("aws_secret_access_key = {AWS_SECRET}"),
                "aws_secret_access_key = [redacted aws_secret]",
            ),
            (
                format!("export AWS_SECRET_ACCESS_KEY={AWS_SECRET}"),
                "export AWS_SECRET_ACCESS_KEY=[redacted aws_secret]",
            ),
            (
                format!(r#"{{"SecretAccessKey": "{AWS_SECRET}"}}"#),
                r#"{"SecretAccessKey": "[redacted aws_secret]"}"#,
            ),
            (
                format!("AWS_SESSION_TOKEN={AWS_SECRET}"),
                "AWS_SESSION_TOKEN=[redacted aws_secret]",
            ),
            (
                format!(r#"{{\"SessionToken\": \"{AWS_SECRET}\"}}"#),
                r#"{\"SessionToken\": \"[redacted aws_secret]\"}"#,
            ),
            (
                format!("postgres://app:{}@db.example.com:5432/app", "hunter2"),
                "postgres://app:[redacted url_password]@db.example.com:5432/app",
            ),
            (
                format!("redis://:{}@cache:6379", "hunter2"),
                "redis://:[redacted url_password]@cache:6379",
            ),
            (
                format!("https://sam:{}@host/x?mail=a@example.com", "p@ss"),
                "https://sam:[redacted url_password]@host/x?mail=a@example.com",
            ),
        ];

        for (text, expected) in cases {
            assert_eq!(blank_text(harness, &text), expected);
        }
    });
}

/// A private key goes up to its end, or without one, up to the first character that a key
/// can't hold, so JSON around it stays whole.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn blank_ends_a_private_key() {
    Harness::test(|harness| {
        let cases = [
            (
                format!(r#"{{"private_key": "{BEGIN}\nMIIEvQIBADANBg\n{END}\n", "id": 1}}"#),
                r#"{"private_key": "[redacted private_key]\n", "id": 1}"#,
            ),
            (
                format!(
                    r#"{{"text": "{{\"private_key\": \"{BEGIN}\\nMIIEvQIBADANBg\\n{END}\\n\"}}"}}"#
                ),
                r#"{"text": "{\"private_key\": \"[redacted private_key]\\n\"}"}"#,
            ),
            (
                format!("cat key.pem\n{BEGIN}\nMIIEvQIB"),
                "cat key.pem\n[redacted private_key]",
            ),
            (
                format!(r#"{{"text": "{BEGIN}\nMIIEvQIBADANBg\nkqhk", "id": 1}}"#),
                r#"{"text": "[redacted private_key]", "id": 1}"#,
            ),
        ];

        for (text, expected) in cases {
            assert_eq!(blank_text(harness, &text), expected);
        }

        let text = format!(r#"{{"text": "Printed {BEGIN} and stopped.", "id": 1}}"#);
        let blanked: serde_json::Value =
            serde_json::from_str(&blank_text(harness, &text)).expect("it's still JSON");
        let text = blanked["text"].as_str().expect("its text is a string");

        assert_eq!(blanked["id"], 1);
        assert!(text.starts_with("Printed [redacted private_key]"), "{text}");
        assert!(!text.contains("PRIVATE KEY"), "{text}");
    });
}

/// What only looks like a key, such as a prefix by itself, is left alone.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn blank_leaves_lookalikes() {
    Harness::test(|harness| {
        let text = [
            "AKIA is a prefix",
            "sk-ant- alone",
            "-----BEGIN PUBLIC KEY-----\nMIIB\n-----END PUBLIC KEY-----",
            "ghp_short",
            "git@github.com:example-org/service.git",
            "ssh://git@host:22/service",
            "https://host:443?to=sam@example.com",
            "npm_config_cache",
            "hf_hub_download",
            "task-proj-migrate-the-database-schema",
            r#"{"first":"see http://host:80","second":"@ops"}"#,
        ]
        .join("\n");

        assert_eq!(blank_text(harness, &text), text);
    });
}

/// What isn't a key comes through byte for byte: bytes that aren't UTF-8, a carriage return,
/// and a last line with or without its newline. The Python keeps the first only where no
/// locale is set, as here; in one that names UTF-8, it fails.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn blank_leaves_every_other_byte() {
    Harness::test(|harness| {
        let (kind, secret) = secrets::samples().swap_remove(0);
        let text = [b"\xff\xfe\x00 caf\xc3 ", secret.as_bytes(), b" \x80\r\nend"].concat();
        let expected = [
            b"\xff\xfe\x00 caf\xc3 ",
            format!("[redacted {kind}]").as_bytes(),
            b" \x80\r\nend",
        ]
        .concat();

        assert_eq!(blank(harness, text), expected);
        assert_eq!(blank(harness, "one line\n"), b"one line\n");
        assert_eq!(blank(harness, ""), b"");
    });
}
