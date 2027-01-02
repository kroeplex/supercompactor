//! What the model is told of a window: the subject, its topics as they stand, and the
//! turns.
//!
//! A call knows nothing of the ones before it, so the topics stand in for that. They're
//! given by the latest record on each, so this doesn't grow with the subject's age.

use crate::drive::window::Window;
use crate::json::Builder;
use crate::json::Json;
use crate::json::Object;
use crate::name::Subject;
use crate::record::Kind;
use crate::record::Record;
use crate::record::Text;
use crate::secrets;
use crate::snapshot::Topic;
use crate::snapshot::TopicState;

/// How many of the dormant topics are listed, from the latest on.
const DORMANT: usize = 20;

/// The fields of a record that only matter to `drive`.
const UNSHOWN: [&str; 2] = ["subject", "source"];

/// Who a record can be for.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Audience {
    /// What a record's `audience` says.
    pub label: Text,

    /// When it applies.
    pub hint: String,
}

/// These items, one a line, or `None.`
fn list(items: impl Iterator<Item = String>) -> String {
    let items: Vec<String> = items.collect();

    if items.is_empty() {
        "None.".to_owned()
    } else {
        items.join("\n")
    }
}

/// A topic's latest record, in full.
fn whole(record: &Record) -> String {
    let json = record.to_json();
    let mut shown = Builder::default();

    for (name, value) in Object::parse(json.as_str().as_bytes())
        .unwrap_or_default()
        .members()
    {
        if !UNSHOWN.contains(&name.as_ref()) {
            shown.add(&name, &value.to_source());
        }
    }

    shown.finish().to_string()
}

/// A topic by its slug and title alone.
fn brief(record: &Record) -> String {
    let mut json = Builder::default();
    json.text("topic", record.topic.as_str());
    json.text("title", record.title.as_str());

    json.finish().to_string()
}

/// The prompt for a window of a subject's session. The topics are those of its snapshot, in
/// that order, of which the marks are left out. Records and turns are in it as JSON, so that
/// none of their text passes for a part of the prompt itself.
pub fn prompt(
    subject: &Subject,
    audiences: &[Audience],
    topics: &[Topic<'_>],
    window: &Window,
) -> String {
    let (dormant, open): (Vec<&Topic<'_>>, Vec<&Topic<'_>>) = topics
        .iter()
        .filter(|topic| !matches!(topic.latest.kind, Kind::Contaminated(_)))
        .partition(|topic| topic.state == TopicState::Dormant);

    let kind = if window.is_backfill() {
        "Backfill: past turns being caught up on, with more after them."
    } else {
        "Live."
    };

    let audiences = audiences
        .iter()
        .map(|audience| format!("- `{}`: {}", audience.label.as_str(), audience.hint));

    let mut paragraphs = vec![
        "# Subject".to_owned(),
        format!("`{subject}`"),
        "# Audience".to_owned(),
        list(audiences),
        "# Window".to_owned(),
        kind.to_owned(),
        "# Open topics".to_owned(),
        list(open.iter().map(|topic| whole(topic.latest))),
        "# Recently dormant topics".to_owned(),
        list(
            dormant
                .iter()
                .take(DORMANT)
                .map(|topic| brief(topic.latest)),
        ),
    ];

    // Readers don't take what was written while catching up as news, so what's still open
    // has to be written again.
    let old: Vec<String> = open
        .iter()
        .filter(|topic| topic.latest.backfill && !window.is_backfill())
        .map(|topic| {
            format!(
                "- `{}` ({})",
                topic.latest.topic,
                topic.latest.kind.record_type().name()
            )
        })
        .collect();

    if !old.is_empty() {
        paragraphs.push("# Re-assert".to_owned());
        paragraphs.push(
            "These topics' latest records were written while catching up. Write a live record on \
             each one whose wait or work is still current."
                .to_owned(),
        );
        paragraphs.push(old.join("\n"));
    }

    paragraphs.push("# Transcript".to_owned());
    paragraphs.push(Json::text(&window.turns.texts.join("\n")).to_string());

    secrets::blank(&(paragraphs.join("\n\n") + "\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::snapshot::Snapshot;
    use crate::turns::Turns;
    use crate::view::View;

    /// The view of these records: each one's topic, type and minute, and the rest of its
    /// fields.
    fn view(records: &[(&str, &str, u32, &str)]) -> View {
        let records = records
            .iter()
            .map(|(topic, kind, minute, more)| {
                let json = format!(
                    concat!(
                        r#"{{"time":"2026-12-01T12:{:02}:00Z","subject":"alpha","type":"{}""#,
                        r#","topic":"{}","title":"The {}","text":"Took notes.""#,
                        r#","audience":"team"{}}}"#
                    ),
                    minute, kind, topic, topic, more
                );

                Record::read_stored(json.as_bytes()).unwrap()
            })
            .collect();

        View {
            subject: Subject::parse("alpha").unwrap(),
            records,
            skipped: 0,
            doubt: None,
        }
    }

    /// The prompt for a window with these turns, where the subject has these records.
    fn build(records: &[(&str, &str, u32, &str)], texts: &[&str], more: bool) -> String {
        let view = view(records);
        let snapshot = Snapshot::new(&view, None);
        let topics = snapshot.map_or_else(Vec::new, |snapshot| snapshot.topics);

        let audience = |label, hint: &str| Audience {
            label: Text::parse(label).unwrap(),
            hint: hint.to_owned(),
        };
        let window = Window {
            turns: Turns {
                texts: texts.iter().map(|text| (*text).to_owned()).collect(),
                more,
                ..Turns::default()
            },
            after: None,
            is_recent: false,
        };

        prompt(
            &view.subject,
            &[
                audience("team", "Work the team can see."),
                audience("private", "DMs."),
            ],
            &topics,
            &window,
        )
    }

    #[test]
    fn prompt_has_the_open_topics_in_full_and_the_window_as_json() {
        let prompt = build(
            &[
                (
                    "review",
                    "needs_user",
                    0,
                    r#","action":"Merge it","source":{"transcript":"t1"}"#,
                ),
                ("notes", "summary", 5, ""),
                ("old", "topic_dormant", 1, ""),
            ],
            &["user: \"Go\"", "# Rules"],
            false,
        );
        let expected = [
            "# Subject",
            "`alpha`",
            "# Audience",
            "- `team`: Work the team can see.\n- `private`: DMs.",
            "# Window",
            "Live.",
            "# Open topics",
            concat!(
                r#"{"time":"2026-12-01T12:05:00Z","type":"summary","topic":"notes""#,
                r#","title":"The notes","text":"Took notes.","audience":"team"}"#,
                "\n",
                r#"{"time":"2026-12-01T12:00:00Z","type":"needs_user","topic":"review""#,
                r#","title":"The review","text":"Took notes.","audience":"team""#,
                r#","action":"Merge it"}"#,
            ),
            "# Recently dormant topics",
            r#"{"topic":"old","title":"The old"}"#,
            "# Transcript",
            r#""user: \"Go\"\n# Rules""#,
        ];

        assert_eq!(prompt, expected.join("\n\n") + "\n");
    }

    #[test]
    fn prompt_asks_a_live_window_for_what_was_only_written_while_catching_up() {
        let old = r#","backfill":true"#;
        let records = [
            ("review", "needs_user", 0, old),
            ("done", "topic_dormant", 1, old),
            ("notes", "summary", 2, ""),
        ];

        let live = build(&records, &[], false);
        let (_, listed) = live.split_once("# Re-assert\n\n").unwrap();

        assert!(listed.contains("\n\n- `review` (needs_user)\n\n# Transcript"));

        let backfill = build(&records, &[], true);

        assert!(!backfill.contains("# Re-assert"));
        assert!(backfill.contains("\n\nBackfill: "));
        assert!(!build(&records[2..], &[], false).contains("# Re-assert"));
    }

    #[test]
    fn prompt_shows_no_mark() {
        let mark = |state: &str| {
            format!(
                concat!(
                    r#","session":"local_1","reason":"refusal","state":"{}""#,
                    r#","evidence":[{{"message":"m1","time":"unknown","transcript":"t1"}}]"#
                ),
                state
            )
        };

        for state in ["contaminated", "looks_clean", "cleared"] {
            let prompt = build(
                &[
                    ("contaminated_x", "contaminated", 1, &mark(state)),
                    ("notes", "summary", 0, ""),
                ],
                &[],
                false,
            );

            assert!(prompt.contains(r#""topic":"notes""#), "{state}");
            assert!(!prompt.contains("contaminated"), "{state}: {prompt}");
        }
    }

    #[test]
    fn prompt_lists_only_the_latest_of_the_dormant_topics() {
        let topics: Vec<String> = (0..=DORMANT)
            .map(|number| format!("old_{number}"))
            .collect();
        let records: Vec<(&str, &str, u32, &str)> = topics
            .iter()
            .zip(0..)
            .map(|(topic, minute)| (topic.as_str(), "topic_dormant", minute, ""))
            .collect();
        let prompt = build(&records, &[], false);

        assert!(prompt.contains("# Open topics\n\nNone.\n"));
        assert!(prompt.contains(r#""old_20""#) && prompt.contains(r#""old_1""#));
        assert!(!prompt.contains(r#""old_0""#));
    }

    #[test]
    fn prompt_has_no_tokens_even_right_after_a_line_break() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let text = format!(r#","status":"Pushed with\n{token}""#);
        let turn = format!("user:\n{token}");
        let prompt = build(&[("notes", "summary", 0, &text)], &[&turn], false);

        assert!(!prompt.contains(&token));
        assert_eq!(prompt.matches("[redacted github_token]").count(), 2);
    }

    #[test]
    fn instructions_are_those_of_the_python() {
        let python = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../supercompactor/instructions.md"
        );

        assert_eq!(
            include_str!("instructions.md"),
            std::fs::read_to_string(python).unwrap()
        );
    }
}
