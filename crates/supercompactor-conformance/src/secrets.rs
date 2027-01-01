//! Made-up keys and tokens, each built from parts, so that no whole one is in the source.

/// Opens a private key.
pub const BEGIN: &str = concat!("-----BEGIN ", "PRIVATE KEY-----");

/// Closes a private key.
pub const END: &str = concat!("-----END ", "PRIVATE KEY-----");

/// An AWS secret key, which only its label tells from other text.
pub const AWS_SECRET: &str = concat!("wJalr", "XUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY");

/// One value of each kind that's known by its own shape, with the kind's name.
pub fn samples() -> Vec<(&'static str, String)> {
    vec![
        ("github_token", format!("gh{}{}", "p_", "Ab1".repeat(12))),
        (
            "github_token",
            format!("github{}{}", "_pat_", "Ab1_".repeat(8)),
        ),
        (
            "gitlab_token",
            format!("gl{}{}", "pat-", "a1B2c3D4e5".repeat(2)),
        ),
        (
            "slack_token",
            format!("xo{}{}", "xb-", "1234567890-abcdefghij"),
        ),
        (
            "slack_token",
            format!("xa{}{}", "pp-", "1-A0123456789-abcdefghij"),
        ),
        (
            "slack_token",
            format!("https://hooks.slack.com/{}/{}", "services", "T0/B0/a1B2c3"),
        ),
        ("aws_key", format!("AK{}{}", "IA", "ABCDEFGH23456789")),
        (
            "google_api_key",
            format!("AI{}{}x", "zaSy", "A1b2C3d4".repeat(4)),
        ),
        (
            "anthropic_key",
            format!("sk-{}{}", "ant-api03-", "a1B2c3D4".repeat(4)),
        ),
        (
            "openai_key",
            format!("sk-{}{}", "proj-", "a1B2c3D4".repeat(4)),
        ),
        (
            "stripe_key",
            format!("sk{}{}", "_live_", "a1B2c3D4".repeat(3)),
        ),
        (
            "npm_token",
            format!("np{}{}f6G7h8", "m_", "a1B2c3D4e5".repeat(3)),
        ),
        (
            "pypi_token",
            format!("pypi-{}{}", "AgEIcHlwaS5vcmc", "a1B2c3D4e5".repeat(6)),
        ),
        (
            "huggingface_token",
            format!("h{}{}klmn", "f_", "abcdefghij".repeat(3)),
        ),
        (
            "jwt",
            format!(
                "ey{}.ey{}.{}",
                "JhbGciOiJIUzI1NiJ9", "JzdWIiOiIxIn0", "a1B2c3"
            ),
        ),
        (
            "private_key",
            format!("{BEGIN}\nMIIEvQIBADANBg\nkqhkiG9w0BAQE\n{END}"),
        ),
        (
            "encoded_private_key",
            format!("LS0tLS1C{}", "RUdJTiBQUklWQVRFIEtFWS0tLS0t"),
        ),
    ]
}
