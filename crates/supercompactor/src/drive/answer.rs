//! What the model answers about a window, and the records that this makes.
//!
//! The model writes the fields that take judgement. `drive` adds the others, such as the
//! time and where the record comes from.

use crate::id::Id;
use crate::json::Builder;
use crate::json::Json;
use crate::json::Object;
use crate::json::Value;
use crate::name::Subject;
use crate::record::Extra;
use crate::record::Invalid;
use crate::record::Record;
use crate::record::Source;
use crate::record::Text;
use crate::record::Type;
use crate::time;
use crate::time::Moment;
use crate::turns::Stamp;

use super::prompt::Audience;
use super::window::Window;

/// The types of record that the model can write. The others come from a session's
/// transcripts or a person, and from nothing that a model reads in them.
const TYPES: [Type; 5] = [
    Type::Summary,
    Type::Decision,
    Type::NeedsUser,
    Type::NeedsOrchestrator,
    Type::TopicDormant,
];

/// What a field holds.
#[derive(Clone, Copy)]
enum Shape {
    Type,
    Text,
    Texts,
    OptionalText,
    OptionalBoolean,
}

impl Shape {
    fn is_required(self) -> bool {
        matches!(self, Self::Type | Self::Text)
    }

    fn fits(self, value: Value<'_>) -> bool {
        match self {
            Self::Type => TYPES.iter().any(|known| value.is(known.name())),
            Self::Text => value.text().is_some(),
            Self::Texts => value
                .items()
                .is_some_and(|items| items.into_iter().all(|item| item.text().is_some())),
            Self::OptionalText => value.is_null() || value.text().is_some(),
            Self::OptionalBoolean => value.is_null() || value.boolean().is_some(),
        }
    }

    /// The shape as JSON Schema.
    fn schema(self) -> Json {
        let of_type = |name| {
            let mut json = Builder::default();
            json.text("type", name);

            json
        };

        let or_null = |name| {
            let mut json = Builder::default();
            let either = [of_type(name).finish(), of_type("null").finish()];
            json.add("anyOf", &Json::array(either));

            json.finish()
        };

        match self {
            Self::Type => {
                let mut json = of_type("string");
                let names = TYPES.iter().map(|known| Json::text(known.name()));
                json.add("enum", &Json::array(names));

                json.finish()
            }
            Self::Text => of_type("string").finish(),
            Self::Texts => {
                let mut json = of_type("array");
                json.add("items", &of_type("string").finish());

                json.finish()
            }
            Self::OptionalText => or_null("string"),
            Self::OptionalBoolean => or_null("boolean"),
        }
    }
}

/// When the last message that a record is about was sent, as the window has it.
const LAST: &str = "last";

/// The fields of a record as the model writes it.
const FIELDS: [(&str, Shape); 14] = [
    ("type", Shape::Type),
    ("topic", Shape::Text),
    ("title", Shape::Text),
    ("text", Shape::Text),
    ("audience", Shape::Text),
    (LAST, Shape::Text),
    ("links", Shape::Texts),
    ("continues", Shape::OptionalText),
    ("related", Shape::Texts),
    ("status", Shape::OptionalText),
    ("proposed_type", Shape::OptionalText),
    ("action", Shape::OptionalText),
    ("blocking", Shape::OptionalBoolean),
    ("refused", Shape::OptionalText),
];

/// The fields that only a record of something that's waited for has. The model sometimes
/// writes them on others, where they're left out.
const OF_A_WAIT: [&str; 3] = ["action", "blocking", "refused"];

/// An object with these properties and no others, as JSON Schema.
fn object<'a>(properties: impl IntoIterator<Item = (&'a str, Json, bool)>) -> Json {
    let mut required = Vec::new();
    let mut schemas = Builder::default();

    for (name, schema, is_required) in properties {
        schemas.add(name, &schema);

        if is_required {
            required.push(Json::text(name));
        }
    }

    let mut json = Builder::default();
    json.text("type", "object");
    json.add("properties", &schemas.finish());
    json.add("required", &Json::array(required));
    json.add("additionalProperties", &Json::boolean(false));

    json.finish()
}

/// What the model's answer has to look like, as JSON Schema. It has only plain types,
/// which every service takes.
pub fn schema() -> Json {
    let record = object(FIELDS.map(|(name, shape)| (name, shape.schema(), shape.is_required())));

    let mut records = Builder::default();
    records.text("type", "array");
    records.add("items", &record);

    object([("records", records.finish(), true)])
}

/// How many tokens a call took, as far as it says.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Usage {
    /// Those of the prompt that were neither read from a cache nor written to one.
    pub input: Option<i64>,

    pub cache_read: Option<i64>,
    pub cache_write: Option<i64>,
    pub output: Option<i64>,
}

/// Why what a call printed isn't an answer. It has none of what the model said.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum NoAnswer {
    #[error("it isn't a JSON object with a list of records")]
    Shape,

    #[error("record {number} has no valid `{field}`")]
    Record { number: usize, field: &'static str },

    #[error("record {number} has a field that it can't have")]
    UnknownField { number: usize },
}

/// Checks that a record has the fields of one that the model writes.
fn check(number: usize, record: &Object<'_>) -> Result<(), NoAnswer> {
    for (field, shape) in FIELDS {
        let fits = record
            .get(field)
            .map_or(!shape.is_required(), |value| shape.fits(value));

        if !fits {
            return Err(NoAnswer::Record { number, field });
        }
    }

    let is_known = |name: &str| FIELDS.iter().any(|(field, _)| *field == name);

    if record.members().iter().all(|(name, _)| is_known(name)) {
        Ok(())
    } else {
        Err(NoAnswer::UnknownField { number })
    }
}

/// The usage that a call reports. What isn't a whole number isn't known.
fn usage(value: Value<'_>) -> Option<Usage> {
    let usage = value.object()?;
    let number = |name| usage.get(name).and_then(Value::integer);

    Some(Usage {
        input: number("input"),
        cache_read: number("cache_read"),
        cache_write: number("cache_write"),
        output: number("output"),
    })
}

/// One of the records isn't valid, such as for a topic that's no slug.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("record {number}: {invalid}")]
pub struct InvalidAnswer {
    /// Its number, from 1 on.
    pub number: usize,

    pub invalid: Invalid,
}

/// What `drive` knows about the records that the model writes about a window.
#[derive(Clone, Copy, Debug)]
pub struct Context<'a> {
    pub subject: &'a Subject,
    pub audiences: &'a [Audience],
    pub session: &'a Id,
    pub window: &'a Window,

    /// When the records are written.
    pub now: Moment,
}

impl Context<'_> {
    /// Where a record comes from whose last message this one is.
    fn source(&self, last: &Stamp) -> Source {
        let text = |text: &str| Text::parse(text);

        let first = self
            .window
            .turns
            .stamps
            .iter()
            .find(|stamp| stamp.transcript == last.transcript);

        let id = |stamp: &Stamp| text(&stamp.message.to_string());

        Source {
            transcript: text(&last.transcript).unwrap_or_else(Text::unknown),
            first: first.and_then(id),
            last: id(last),
            after: self
                .window
                .after
                .as_ref()
                .and_then(|after| text(&after.to_string())),
            end: self
                .window
                .turns
                .cursor
                .as_ref()
                .and_then(|end| text(&end.to_string())),
            session: text(self.session.as_str()),
            extra: Extra::default(),
        }
    }

    /// The record that the model's makes.
    fn record(&self, written: &Object<'_>) -> Result<Record, Invalid> {
        let invalid = |field: &str, problem| Invalid {
            field: field.to_owned(),
            problem,
        };

        // The same time can be written in several ways. The last message at that time
        // counts.
        let at = written
            .get(LAST)
            .and_then(|last| time::parse_as_utc(&last.text()?));

        let last = self
            .window
            .turns
            .stamps
            .iter()
            .rfind(|stamp| at.is_some() && time::parse_as_utc(&stamp.time) == at)
            .ok_or_else(|| invalid(LAST, "isn't the time of a message in the window"))?;

        let is_wait = written.get("type").is_some_and(|name| {
            name.is(Type::NeedsUser.name()) || name.is(Type::NeedsOrchestrator.name())
        });

        let mut json = Builder::default();

        for (name, value) in written.members() {
            let is_stray = !is_wait && OF_A_WAIT.contains(&name.as_ref());

            if name != LAST && !is_stray {
                json.add(&name, &value.to_source());
            }
        }

        let json = json.finish();
        let mut record = Record::read_new(json.as_str(), Some(self.subject), self.now)?;

        if !self
            .audiences
            .iter()
            .any(|audience| audience.label == record.audience)
        {
            Err(invalid("audience", "isn't one of the subject's"))?;
        }

        record.source = Some(self.source(last));
        record.backfill = self.window.is_backfill();
        record.as_of = at
            .and_then(Moment::new)
            .filter(|_| record.backfill)
            .map(|at| at.min(self.now));

        Ok(record)
    }
}

/// What a call answered.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Answer {
    /// The records as the model wrote them.
    records: Vec<Json>,

    pub usage: Option<Usage>,
}

impl Answer {
    /// The answer that a call printed.
    pub fn parse(printed: &[u8]) -> Result<Self, NoAnswer> {
        let answer = Object::parse(printed).ok_or(NoAnswer::Shape)?;

        let records = answer
            .get("records")
            .and_then(Value::items)
            .ok_or(NoAnswer::Shape)?;

        for (index, record) in records.iter().enumerate() {
            check(index + 1, &record.object().ok_or(NoAnswer::Shape)?)?;
        }

        Ok(Self {
            records: records.into_iter().map(Value::to_source).collect(),
            usage: answer.get("usage").and_then(usage),
        })
    }

    /// How many records there are.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether there are no records, as when nothing was worth one.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// The records to add to the store: all of them, or none if one isn't valid.
    pub fn records(&self, context: &Context<'_>) -> Result<Vec<Record>, InvalidAnswer> {
        self.records
            .iter()
            .enumerate()
            .map(|(index, written)| {
                let written = Object::parse(written.as_str().as_bytes()).unwrap_or_default();

                context.record(&written).map_err(|invalid| InvalidAnswer {
                    number: index + 1,
                    invalid,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::index::message::MessageId;
    use crate::turns::Turns;

    /// An answer with this record, whose other fields are fine.
    fn answer(fields: &str) -> String {
        format!(
            concat!(
                r#"{{"records":[{{"type":"summary","topic":"notes","title":"Notes","text":"Took notes.""#,
                r#","audience":"team","last":"2026-12-01T12:01:00.500Z"{}}}]}}"#
            ),
            fields
        )
    }

    /// The fields of `answer`'s record, changed as the pairs say.
    fn changed(changes: &[(&str, &str)]) -> String {
        changes.iter().fold(answer(""), |answer, (old, new)| {
            assert!(answer.contains(old));

            answer.replace(old, new)
        })
    }

    fn stamp(time: &str, transcript: &str, message: &str) -> Stamp {
        Stamp {
            time: time.to_owned(),
            transcript: transcript.to_owned(),
            message: MessageId::of(message),
        }
    }

    /// What the answer's records are as JSON, for a window with these messages.
    fn read_in(stamps: &[Stamp], answer: &str, more: bool) -> Result<Vec<String>, String> {
        let window = Window {
            turns: Turns {
                stamps: stamps.to_vec(),
                cursor: Some(MessageId::of("m9")),
                more,
                ..Turns::default()
            },
            after: Some(MessageId::of("m0")),
            is_recent: false,
        };
        let context = Context {
            subject: &Subject::parse("alpha").unwrap(),
            audiences: &[Audience {
                label: Text::parse("team").unwrap(),
                hint: String::new(),
            }],
            session: &Id::parse("local_1").unwrap(),
            window: &window,
            now: Moment::parse("2026-12-02T00:00:00Z").unwrap(),
        };

        Answer::parse(answer.as_bytes())
            .map_err(|error| error.to_string())?
            .records(&context)
            .map(|records| {
                records
                    .iter()
                    .map(|record| record.to_json().to_string())
                    .collect()
            })
            .map_err(|error| error.to_string())
    }

    /// The same, for a live window of three messages in two transcripts.
    fn read(answer: &str) -> Result<Vec<String>, String> {
        let stamps = [
            stamp("2026-12-01T12:00:00Z", "t1", "m1"),
            stamp("2026-12-01T12:00:30Z", "t2", "m2"),
            stamp("2026-12-01T12:01:00.500Z", "t2", "m3"),
        ];

        read_in(&stamps, answer, false)
    }

    #[test]
    fn records_say_where_they_come_from() {
        let record = read(&answer(
            r#","links":["https://example.com/1"],"status":null"#,
        ))
        .unwrap();

        assert_eq!(
            record,
            [concat!(
                r#"{"time":"2026-12-02T00:00:00Z","subject":"alpha","type":"summary""#,
                r#","topic":"notes","title":"Notes","text":"Took notes.","audience":"team""#,
                r#","links":["https://example.com/1"],"source":{"transcript":"t2","first":"m2""#,
                r#","last":"m3","after":"m0","end":"m9","session":"local_1"}}"#
            )]
        );
    }

    #[test]
    fn records_of_a_backfill_are_from_when_it_happened() {
        let stamps = [stamp("2026-12-01T12:01:00.500Z", "t1", "m1")];
        let record = read_in(&stamps, &answer(""), true).unwrap().concat();
        assert!(record.contains(r#""as_of":"2026-12-01T12:01:00Z","backfill":true"#));

        // A message can be from a clock that's ahead.
        let later = [stamp("2026-12-09T00:00:00Z", "t1", "m1")];
        let answer = changed(&[("2026-12-01T12:01:00.500Z", "2026-12-09T00:00:00Z")]);
        let record = read_in(&later, &answer, true).unwrap().concat();
        assert!(record.contains(r#""as_of":"2026-12-02T00:00:00Z""#));
    }

    #[test]
    fn records_go_up_to_the_last_message_at_the_time_however_its_written() {
        let stamps = [
            stamp("2026-12-01T12:00:00Z", "t1", "m1"),
            stamp("2026-12-01T12:00:00.000Z", "t1", "m2"),
            stamp("not a time", "t1", "m3"),
        ];
        let at = |last: &str| {
            let answer = changed(&[("2026-12-01T12:01:00.500Z", last)]);

            read_in(&stamps, &answer, false)
        };

        for last in [
            "2026-12-01T12:00:00Z",
            "2026-12-01T13:00:00+01:00",
            "2026-12-01T12:00:00",
        ] {
            assert!(at(last).unwrap().concat().contains(r#""last":"m2""#));
        }

        for last in ["2026-12-01T12:00:01Z", "not a time", "soon"] {
            assert_eq!(
                at(last).unwrap_err(),
                "record 1: last: isn't the time of a message in the window"
            );
        }
    }

    #[test]
    fn records_have_what_a_wait_is_for_only_on_a_wait() {
        let asked = r#","action":"Merge it","blocking":false,"refused":"gh pr merge 1""#;
        assert!(!read(&answer(asked)).unwrap().concat().contains("Merge it"));

        for kind in ["needs_user", "needs_orchestrator"] {
            let wait = answer(asked).replace("summary", kind);
            let record = read(&wait).unwrap().concat();

            assert!(record.contains(asked), "{record}");
        }
    }

    #[test]
    fn records_are_none_if_one_isnt_valid() {
        for (old, new, problem) in [
            (r#""notes""#, r#""My notes""#, "record 1: topic: "),
            (r#""team""#, r#""public""#, "record 1: audience: "),
            (r#""Notes""#, r#"" ""#, "record 1: title: is empty"),
        ] {
            let error = read(&changed(&[(old, new)])).unwrap_err();

            assert!(error.starts_with(problem), "{error}");
            assert!(!error.contains("My notes"), "{error}");
        }

        let second = changed(&[(
            "]}",
            &format!(
                ",{}]}}",
                answer("")
                    .replace("notes", "My notes")
                    .trim_start_matches(r#"{"records":["#)
                    .trim_end_matches("]}")
            ),
        )]);
        assert!(read(&second).unwrap_err().starts_with("record 2: topic: "));
    }

    #[test]
    fn parse_takes_only_what_the_model_can_write() {
        let unknown = "record 1 has a field that it can't have";

        for (answer, error) in [
            ("Sorry".to_owned(), NoAnswer::Shape.to_string()),
            ("[]".to_owned(), NoAnswer::Shape.to_string()),
            (r#"{"records": {}}"#.to_owned(), NoAnswer::Shape.to_string()),
            (
                r#"{"records": ["Sorry"]}"#.to_owned(),
                NoAnswer::Shape.to_string(),
            ),
            (answer(r#","backfill":true"#), unknown.to_owned()),
            (answer(r#","source":{}"#), unknown.to_owned()),
            (
                answer("").replace("summary", "contaminated"),
                "record 1 has no valid `type`".to_owned(),
            ),
            (
                answer("").replace("summary", "holding"),
                "record 1 has no valid `type`".to_owned(),
            ),
            (
                answer("").replace(r#""title":"Notes","#, ""),
                "record 1 has no valid `title`".to_owned(),
            ),
            (
                answer(r#","links":[1]"#),
                "record 1 has no valid `links`".to_owned(),
            ),
            (
                answer(r#","links":null"#),
                "record 1 has no valid `links`".to_owned(),
            ),
            (
                answer(r#","blocking":"no""#),
                "record 1 has no valid `blocking`".to_owned(),
            ),
        ] {
            assert_eq!(
                Answer::parse(answer.as_bytes()).unwrap_err().to_string(),
                error,
                "{answer}"
            );
        }
    }

    #[test]
    fn parse_reads_the_usage_if_theres_any() {
        let usage = |json: &str| {
            let answer = format!(r#"{{"records": [], "more": 1{json}}}"#);

            Answer::parse(answer.as_bytes()).unwrap().usage
        };

        assert_eq!(usage(""), None);
        assert_eq!(usage(r#", "usage": null"#), None);
        assert_eq!(
            usage(r#", "usage": {"input": "many"}"#),
            Some(Usage::default())
        );
        assert_eq!(
            usage(r#", "usage": {"input": 3, "cache_read": null, "output": 9, "other": {}}"#),
            Some(Usage {
                input: Some(3),
                output: Some(9),
                ..Usage::default()
            })
        );
    }

    #[test]
    fn schema_asks_for_what_an_answer_is_checked_for() {
        let schema = schema();
        let schema = Object::parse(schema.as_str().as_bytes()).unwrap();
        let inner = |object: &Object<'_>, name| object.get(name).unwrap().to_source().to_string();

        let records = inner(&schema, "properties");
        let record = Object::parse(records.as_bytes())
            .unwrap()
            .get("records")
            .and_then(|records| records.object()?.get("items")?.object())
            .map(|record| (inner(&record, "required"), inner(&record, "properties")))
            .unwrap();

        assert_eq!(
            record.0,
            r#"["type","topic","title","text","audience","last"]"#
        );
        assert!(record.1.contains(concat!(
            r#""type":{"type":"string","enum":["summary","decision","needs_user","#,
            r#""needs_orchestrator","topic_dormant"]}"#
        )));
        assert!(
            record
                .1
                .contains(r#""links":{"type":"array","items":{"type":"string"}}"#)
        );
        assert!(
            record
                .1
                .contains(r#""blocking":{"anyOf":[{"type":"boolean"},{"type":"null"}]}"#)
        );
        assert_eq!(
            schema.get("additionalProperties").unwrap().boolean(),
            Some(false)
        );
    }
}
