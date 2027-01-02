//! A subject's state: each of its topics, as the latest record on it has it.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::collections::BTreeSet;

use crate::json::Builder;
use crate::json::Json;
use crate::name::Slug;
use crate::name::Subject;
use crate::record::Ask;
use crate::record::Kind;
use crate::record::Record;
use crate::record::State;
use crate::record::Text;
use crate::time::Moment;
use crate::view::View;

/// Whether the record is a mark that a person cleared.
fn is_cleared(record: &Record) -> bool {
    matches!(&record.kind, Kind::Contaminated(mark) if mark.state == State::Cleared)
}

/// The latest record on each topic, the latest first. That goes by when what they're about
/// happened, and of two at once, by which was written later. Marks go by their order in the log,
/// whatever the clocks say. A topic has both its latest mark and its latest other record while the
/// mark stands, as neither may hide the other: a model can write on any topic, and ask for
/// something there.
fn latest(records: &[Record]) -> Vec<&Record> {
    let mut by_topic: BTreeMap<(&Slug, bool), (Moment, usize, &Record)> = BTreeMap::new();

    for (index, record) in records.iter().enumerate() {
        let happened = record.happened();
        let is_mark = matches!(record.kind, Kind::Contaminated(_));
        let place = (&record.topic, is_mark);

        let is_latest = by_topic
            .get(&place)
            .is_none_or(|(latest, ..)| is_mark || happened >= *latest);

        if is_latest {
            by_topic.insert(place, (happened, index, record));
        }
    }

    let mut latest: Vec<(Moment, usize, &Record)> = by_topic
        .iter()
        .filter(|((topic, _), (.., record))| {
            !is_cleared(record) || !by_topic.contains_key(&(*topic, false))
        })
        .map(|(_, latest)| *latest)
        .collect();

    latest.sort_by_key(|(happened, index, _)| Reverse((*happened, *index)));

    latest.into_iter().map(|(.., record)| record).collect()
}

/// When something happened, to the minute.
fn minute(moment: Moment) -> String {
    moment.time().format("%Y-%m-%d %H:%MZ").to_string()
}

/// `text` as code in Markdown, between more backticks than it has in a row.
fn code(text: &str) -> String {
    let run = text
        .split(|character| character != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();

    let fence = "`".repeat(run + 1);
    let space = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };

    format!("{fence}{space}{text}{space}{fence}")
}

/// What an ask is for, as paragraphs.
fn ask(ask: &Ask) -> Vec<String> {
    let action = ask
        .action
        .as_ref()
        .map(|action| format!("**Action:** {}", action.as_str()));

    let note = (ask.blocking == Some(false)).then(|| "(not blocking)".to_owned());
    let line: Vec<String> = action.into_iter().chain(note).collect();

    let refused = ask
        .refused
        .as_ref()
        .map(|refused| format!("**Refused:** {}", code(refused.as_str())));

    (!line.is_empty())
        .then(|| line.join(" "))
        .into_iter()
        .chain(refused)
        .collect()
}

/// How a topic stands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TopicState {
    NeedsUser,
    NeedsOrchestrator,
    Open,
    Dormant,
}

impl TopicState {
    /// In the order that they're shown in.
    const ALL: [Self; 4] = [
        Self::NeedsUser,
        Self::NeedsOrchestrator,
        Self::Open,
        Self::Dormant,
    ];

    /// The state of a topic whose latest record this is.
    fn of(record: &Record) -> Self {
        match &record.kind {
            Kind::NeedsUser(_) => Self::NeedsUser,
            Kind::NeedsOrchestrator(_) => Self::NeedsOrchestrator,
            Kind::TopicDormant => Self::Dormant,

            Kind::Contaminated(mark) => match mark.state {
                State::Contaminated | State::LooksClean => Self::NeedsUser,
                State::Cleared => Self::Dormant,
            },

            Kind::Summary { .. } | Kind::Decision | Kind::Holding { .. } => Self::Open,
        }
    }

    /// The state as the JSON names it.
    pub fn name(self) -> &'static str {
        match self {
            Self::NeedsUser => "needs_user",
            Self::NeedsOrchestrator => "needs_orchestrator",
            Self::Open => "open",
            Self::Dormant => "dormant",
        }
    }

    /// What the Markdown has above the topics in this state.
    fn heading(self) -> &'static str {
        match self {
            Self::NeedsUser => "Needs the user",
            Self::NeedsOrchestrator => "Needs the orchestrator",
            Self::Open => "Open",
            Self::Dormant => "Dormant",
        }
    }
}

/// A topic, by the latest record on it, or by the latest mark if that stands.
#[derive(Clone, Copy, Debug)]
pub struct Topic<'a> {
    pub state: TopicState,
    pub latest: &'a Record,
}

impl Topic<'_> {
    /// The topic in full, as paragraphs.
    fn whole(&self) -> Vec<String> {
        let record = self.latest;

        let status = record
            .status
            .as_ref()
            .map_or_else(String::new, |status| format!(" ({})", status.as_str()));

        let asked = match &record.kind {
            Kind::NeedsUser(asked) | Kind::NeedsOrchestrator(asked) => ask(asked),
            _ => Vec::new(),
        };

        let links: Vec<String> = record
            .links
            .iter()
            .map(|link| format!("- {}", link.as_str()))
            .collect();

        let mut paragraphs = vec![format!(
            "### {}: {}{status}",
            record.topic,
            record.title.as_str()
        )];

        paragraphs.extend(asked);
        paragraphs.push(record.text.as_str().to_owned());
        paragraphs.push(format!(
            "_{}, {}, audience `{}`_",
            record.kind.record_type().name(),
            minute(record.happened()),
            record.audience.as_str()
        ));

        if !links.is_empty() {
            paragraphs.push(links.join("\n"));
        }

        paragraphs
    }

    /// The topic as an item of a list. One that's from catching up has its type too, as it isn't
    /// under a heading that tells its state.
    fn item(&self) -> String {
        let record = self.latest;
        let name = record.kind.record_type().name();
        let kind = if record.backfill {
            format!("{name}, ")
        } else {
            String::new()
        };

        format!(
            "- **{}:** {} ({kind}{})",
            record.topic,
            record.title.as_str(),
            minute(record.happened())
        )
    }

    fn to_json(self) -> Json {
        let mut json = Builder::default();
        json.text("topic", self.latest.topic.as_str());
        json.text("state", self.state.name());
        json.add("backfill", &Json::boolean(self.latest.backfill));
        json.add("record", &self.latest.to_json());

        json.finish()
    }
}

/// What may be shown of how a subject stands.
#[derive(Clone, Debug)]
pub struct Snapshot<'a> {
    pub subject: &'a Subject,

    /// When the latest thing that its topics are about happened.
    pub updated: Moment,

    /// The latest first. A topic with a standing mark can be there twice: for the mark, and for
    /// its latest other record.
    pub topics: Vec<Topic<'a>>,

    /// How many records can't be read.
    pub skipped: usize,
}

impl<'a> Snapshot<'a> {
    /// The snapshot of a subject, or `None` if it has no topic to show. With `audiences`, a record
    /// is only shown if it's for one of them, and an earlier one isn't shown in its place, so that
    /// neither the record nor what it changed gets to anyone else. A standing mark and the other
    /// record on its topic each go by their own audience.
    pub fn new(view: &'a View, audiences: Option<&BTreeSet<Text>>) -> Option<Self> {
        let topics: Vec<Topic<'a>> = latest(&view.records)
            .into_iter()
            .filter(|record| audiences.is_none_or(|audiences| audiences.contains(&record.audience)))
            .map(|record| Topic {
                state: TopicState::of(record),
                latest: record,
            })
            .collect();

        Some(Self {
            subject: &view.subject,
            updated: topics.first()?.latest.happened(),
            topics,
            skipped: view.skipped,
        })
    }

    /// The snapshot as Markdown, for a person or a model. Topics that are dormant, or that
    /// haven't come up since a catch-up and so may be out of date, are only listed.
    pub fn to_markdown(&self) -> String {
        let mut paragraphs = vec![
            format!("# {}", self.subject),
            format!("Updated {}", minute(self.updated)),
        ];

        let (old, current): (Vec<&Topic<'_>>, Vec<&Topic<'_>>) =
            self.topics.iter().partition(|topic| topic.latest.backfill);

        let list = |topics: &[&Topic<'_>]| {
            let items: Vec<String> = topics.iter().map(|topic| topic.item()).collect();

            items.join("\n")
        };

        for state in TopicState::ALL {
            let topics: Vec<&Topic<'_>> = current
                .iter()
                .copied()
                .filter(|topic| topic.state == state)
                .collect();

            if !topics.is_empty() {
                paragraphs.push(format!("## {}", state.heading()));

                if state == TopicState::Dormant {
                    paragraphs.push(list(&topics));
                } else {
                    paragraphs.extend(topics.into_iter().flat_map(Topic::whole));
                }
            }
        }

        if !old.is_empty() {
            paragraphs.push("## Backfilled, not seen since".to_owned());
            paragraphs.push(list(&old));
        }

        if self.skipped > 0 {
            paragraphs.push(format!(
                "_Skipped {} unknown or invalid records._",
                self.skipped
            ));
        }

        paragraphs.join("\n\n") + "\n"
    }

    /// The snapshot as JSON, for a program.
    pub fn to_json(&self) -> Json {
        let topics = self.topics.iter().map(|topic| topic.to_json());

        let mut json = Builder::default();
        json.text("subject", self.subject.as_str());
        json.text("updated", &self.updated.to_string());
        json.add("topics", &Json::array(topics));
        json.add("skipped", &Json::number(self.skipped));

        json.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The view of these records, each as its topic, its type, the minutes of the hour when it
    /// was written, and the rest of its fields.
    fn view(records: &[(&str, &str, u32, &str)]) -> View {
        let records = records
            .iter()
            .map(|(topic, kind, minute, more)| {
                let json = format!(
                    r#"{{"time":"2026-12-01T12:{minute:02}:30Z","subject":"alpha","type":"{kind}","topic":"{topic}","title":"The {topic}","text":"Took notes.","audience":"team"{more}}}"#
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

    /// Each topic of a snapshot, with its state.
    fn states(view: &View) -> Vec<(&str, &'static str)> {
        Snapshot::new(view, None)
            .unwrap()
            .topics
            .iter()
            .map(|topic| (topic.latest.topic.as_str(), topic.state.name()))
            .collect()
    }

    #[test]
    fn new_goes_by_what_happened_last_on_each_topic() {
        let view = view(&[
            ("caught_up", "needs_user", 10, ""),
            (
                "caught_up",
                "decision",
                50,
                r#","as_of":"2026-12-01T12:05:00Z""#,
            ),
            ("first", "needs_orchestrator", 20, ""),
            ("second", "needs_user", 20, ""),
            ("second", "topic_dormant", 20, ""),
            ("latest", "summary", 30, ""),
        ]);

        assert_eq!(
            states(&view),
            [
                ("latest", "open"),
                ("second", "dormant"),
                ("first", "needs_orchestrator"),
                ("caught_up", "needs_user"),
            ]
        );
        assert_eq!(
            Snapshot::new(&view, None).unwrap().updated.to_string(),
            "2026-12-01T12:30:30Z"
        );
    }

    #[test]
    fn new_goes_by_a_marks_order_in_the_log() {
        let marked = |state| {
            format!(r#","session":"local_1","reason":"refusal","state":"{state}","evidence":[]"#)
        };
        let (contaminated, clean, cleared) = (
            marked("contaminated"),
            marked("looks_clean"),
            marked("cleared"),
        );

        // The clock of the machine that wrote the clear was behind.
        for (last, state) in [
            (&cleared, "dormant"),
            (&clean, "needs_user"),
            (&contaminated, "needs_user"),
        ] {
            let view = view(&[
                ("mark", "contaminated", 20, &contaminated),
                ("mark", "contaminated", 10, last),
            ]);

            assert_eq!(states(&view), [("mark", state)]);
        }
    }

    /// An ask on a mark's topic needs the user as much as the mark does.
    #[test]
    fn new_shows_a_standing_mark_beside_what_else_is_on_its_topic() {
        // Whether each of the topic's places has the mark, where asks came at these minutes.
        let places = |state: &str, asks: &[u32]| -> Vec<bool> {
            let mark = format!(
                r#","session":"local_1","reason":"refusal","state":"{state}","evidence":[]"#
            );

            let mut records: Vec<(&str, &str, u32, &str)> = asks
                .iter()
                .map(|minute| ("mark", "needs_user", *minute, ""))
                .chain([("mark", "contaminated", 20, mark.as_str())])
                .collect();
            records.sort_by_key(|(_, _, minute, _)| *minute);

            let view = view(&records);
            let snapshot = Snapshot::new(&view, None).unwrap();

            snapshot
                .topics
                .iter()
                .map(|topic| matches!(topic.latest.kind, Kind::Contaminated(_)))
                .collect()
        };

        for state in ["contaminated", "looks_clean"] {
            assert_eq!(places(state, &[]), [true]);
            assert_eq!(places(state, &[10]), [true, false]);
            assert_eq!(places(state, &[10, 30]), [false, true]);
        }

        assert_eq!(places("cleared", &[]), [true]);
        assert_eq!(places("cleared", &[10]), [false]);
        assert_eq!(places("cleared", &[30]), [false]);
    }

    #[test]
    fn new_shows_a_topic_only_while_it_is_for_an_audience() {
        let private = r#","audience":"private""#;
        let view = view(&[
            ("moved", "needs_user", 10, ""),
            ("moved", "summary", 20, private),
            ("shared", "summary", 15, ""),
        ]);

        let shown = |audiences: &[&str]| {
            let audiences = audiences
                .iter()
                .map(|text| Text::parse(text).unwrap())
                .collect();

            Snapshot::new(&view, Some(&audiences)).map(|snapshot| {
                let topics = snapshot.topics.iter();
                let topics: Vec<&str> = topics.map(|topic| topic.latest.topic.as_str()).collect();

                (snapshot.updated.to_string(), topics)
            })
        };

        assert_eq!(
            shown(&["team"]),
            Some(("2026-12-01T12:15:30Z".to_owned(), vec!["shared"]))
        );
        assert_eq!(
            shown(&["team", "private"]),
            Some(("2026-12-01T12:20:30Z".to_owned(), vec!["moved", "shared"]))
        );
        assert_eq!(shown(&[]), None);
    }

    #[test]
    fn to_markdown_has_every_kind_of_topic() {
        let mut view = view(&[
            (
                "idea",
                "needs_user",
                50,
                r#","as_of":"2026-11-20T08:15:30Z","backfill":true"#,
            ),
            ("old", "topic_dormant", 4, ""),
            ("older", "topic_dormant", 2, ""),
            (
                "release",
                "needs_user",
                40,
                concat!(
                    r#","status":"blocked","action":"Merge it","blocking":false"#,
                    r#","refused":"git push origin `main`","links":["a://1","a://2"]"#
                ),
            ),
            ("question", "needs_user", 30, r#","blocking":false"#),
            (
                "handoff",
                "needs_orchestrator",
                35,
                r#","action":"Take it","blocking":true"#,
            ),
            ("review", "needs_orchestrator", 33, ""),
            (
                "parser",
                "decision",
                55,
                r#","as_of":"2026-12-01T12:45:00Z""#,
            ),
        ]);
        view.skipped = 2;

        assert_eq!(
            Snapshot::new(&view, None).unwrap().to_markdown(),
            "\
# alpha

Updated 2026-12-01 12:45Z

## Needs the user

### release: The release (blocked)

**Action:** Merge it (not blocking)

**Refused:** `` git push origin `main` ``

Took notes.

_needs_user, 2026-12-01 12:40Z, audience `team`_

- a://1
- a://2

### question: The question

(not blocking)

Took notes.

_needs_user, 2026-12-01 12:30Z, audience `team`_

## Needs the orchestrator

### handoff: The handoff

**Action:** Take it

Took notes.

_needs_orchestrator, 2026-12-01 12:35Z, audience `team`_

### review: The review

Took notes.

_needs_orchestrator, 2026-12-01 12:33Z, audience `team`_

## Open

### parser: The parser

Took notes.

_decision, 2026-12-01 12:45Z, audience `team`_

## Dormant

- **old:** The old (2026-12-01 12:04Z)
- **older:** The older (2026-12-01 12:02Z)

## Backfilled, not seen since

- **idea:** The idea (needs_user, 2026-11-20 08:15Z)

_Skipped 2 unknown or invalid records._
"
        );
    }

    #[test]
    fn to_markdown_leaves_out_what_there_is_none_of() {
        let view = view(&[("parser", "decision", 45, "")]);

        assert_eq!(
            Snapshot::new(&view, None).unwrap().to_markdown(),
            "\
# alpha

Updated 2026-12-01 12:45Z

## Open

### parser: The parser

Took notes.

_decision, 2026-12-01 12:45Z, audience `team`_
"
        );
    }

    #[test]
    fn code_has_more_backticks_around_a_text_than_in_it() {
        for (text, expected) in [
            ("ls", "`ls`"),
            ("a `b` c", "``a `b` c``"),
            ("`a", "`` `a ``"),
            ("a```", "```` a``` ````"),
        ] {
            assert_eq!(code(text), expected);
        }
    }

    #[test]
    fn to_json_has_each_topics_latest_record_as_it_was_written() {
        let mut view = view(&[
            ("idea", "summary", 10, r#","backfill":true,"mood":"new""#),
            ("release", "needs_user", 20, ""),
        ]);
        view.skipped = 3;

        assert_eq!(
            Snapshot::new(&view, None).unwrap().to_json().as_str(),
            format!(
                concat!(
                    r#"{{"subject":"alpha","updated":"2026-12-01T12:20:30Z","topics":["#,
                    r#"{{"topic":"release","state":"needs_user","backfill":false,"record":{}}},"#,
                    r#"{{"topic":"idea","state":"open","backfill":true,"record":{}}}"#,
                    r#"],"skipped":3}}"#
                ),
                view.records[1].to_json(),
                view.records[0].to_json()
            )
        );
    }
}
