//! Made-up keys and tokens, each built from parts, so that no whole one is in the source.

use crate::record;

/// Opens a private key.
pub const BEGIN: &str = concat!("-----BEGIN ", "PRIVATE KEY-----");

/// Closes a private key.
pub const END: &str = concat!("-----END ", "PRIVATE KEY-----");

/// An AWS secret key, which only its label tells from other text.
pub const AWS_SECRET: &str = concat!("wJalr", "XUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY");

/// A private key whose header names its `type`, such as `RSA `, with `block` after it.
fn private_key(r#type: &str, block: &str) -> String {
    let line = |edge: &str| format!("-----{edge} {type}PRIVATE KEY{block}-----");

    format!(
        "{}\nMIIEvQIBADANBg\nkqhkiG9w0BAQE\n{}",
        line("BEGIN"),
        line("END")
    )
}

/// An ask with `key` in every field that can hold one: those with free text, and those that
/// this version doesn't know.
pub fn ask(key: &str) -> serde_json::Value {
    record::record(&serde_json::json!({
        "type": "needs_user",
        "title": format!("Rotate {key}"),
        "text": format!("Used {key} to test."),
        "audience": format!("team {key}"),
        "status": format!("waits on {key}"),
        "action": format!("Revoke {key}"),
        "refused": format!("curl -H 'Authorization: {key}'"),
        "links": [format!("https://example.com/?key={key}")],
        "source": {"transcript": "t1", "note": key},
        "mood": {"new": [key]},
    }))
}

/// A value of each kind that's known by its own shape, in every form it comes in, with the
/// kind's name.
pub fn samples() -> Vec<(&'static str, String)> {
    let github = ["p", "o", "u", "s", "r"]
        .map(|letter| ("github_token", format!("gh{letter}_{}", "Ab1".repeat(12))));
    let slack = ["a", "b", "e", "p", "o", "s", "r"]
        .map(|letter| ("slack_token", format!("xox{letter}-1234567890-abcdefghij")));
    let aws = ["AKIA", "ASIA"].map(|prefix| ("aws_key", format!("{prefix}ABCDEFGH23456789")));
    let openai = ["proj", "svcacct", "admin"].map(|owner| {
        (
            "openai_key",
            format!("sk-{owner}-{}-_e5", "a1B2c3D4".repeat(4)),
        )
    });
    let stripe = ["sk_live", "sk_test", "rk_live", "rk_test"]
        .map(|prefix| ("stripe_key", format!("{prefix}_{}", "a1B2c3D4".repeat(3))));
    let private = [
        ("", ""),
        ("RSA ", ""),
        ("EC ", ""),
        ("OPENSSH ", ""),
        ("ENCRYPTED ", ""),
        ("PGP ", " BLOCK"),
    ]
    .map(|(r#type, block)| ("private_key", private_key(r#type, block)));
    let others = [
        (
            "github_token",
            format!("github{}{}", "_pat_", "Ab1_".repeat(8)),
        ),
        (
            "gitlab_token",
            format!("gl{}{}-_f6", "pat-", "a1B2c3D4e5".repeat(2)),
        ),
        (
            "slack_token",
            format!("xa{}{}", "pp-", "1-A0123456789-abcdefghij"),
        ),
        (
            "slack_token",
            format!("https://hooks.slack.com/{}/{}", "services", "T0/B0/a1B2c3"),
        ),
        (
            "google_api_key",
            format!("AI{}{}x", "zaSy", "A1b2-3d_".repeat(4)),
        ),
        (
            "anthropic_key",
            format!("sk-{}{}", "ant-api03-", "a1B2c3D4".repeat(4)),
        ),
        (
            "npm_token",
            format!("np{}{}f6G7h8", "m_", "a1B2c3D4e5".repeat(3)),
        ),
        (
            "pypi_token",
            format!("pypi-{}{}", "AgEIcHlwaS5vcmc", "a1B2c3D4e5-_".repeat(6)),
        ),
        (
            "huggingface_token",
            format!("h{}{}klmn", "f_", "abcdefghij".repeat(3)),
        ),
        (
            "jwt",
            format!(
                "ey{}.ey{}.{}",
                "JhbGciOi-_JIUzI1NiJ9", "JzdWIi-_OiIxIn0", "a1B2-_c3"
            ),
        ),
        (
            "encoded_private_key",
            format!("LS0tLS1C{}", "RUdJTiBQUklWQVRFIEtFWS0tLS0t"),
        ),
    ];

    github
        .into_iter()
        .chain(slack)
        .chain(aws)
        .chain(openai)
        .chain(stripe)
        .chain(private)
        .chain(others)
        .collect()
}
