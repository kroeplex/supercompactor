//! Reads records from JSON, and says what's wrong with one that isn't valid.

use std::borrow::Cow;

use chrono::DateTime;
use chrono::SubsecRound as _;
use chrono::Utc;

use crate::json::Builder;
use crate::json::Object;
use crate::json::Value;
use crate::name::Slug;
use crate::name::Subject;
use crate::record::Ask;
use crate::record::Defaults;
use crate::record::Evidence;
use crate::record::Extra;
use crate::record::Invalid;
use crate::record::Kind;
use crate::record::Mark;
use crate::record::Record;
use crate::record::Source;
use crate::record::State;
use crate::time;

/// The type of a mark from before marks had reasons, and its state where that's
/// `contaminated` now.
const FLAGGED: &str = "flagged";

/// What ends a line, in any text.
const LINE_ENDS: [char; 10] = [
    '\n', '\r', '\u{b}', '\u{c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}', '\u{2029}',
];

/// The fields that a record of any type can have.
const COMMON: [&str; 14] = [
    "time",
    "subject",
    "type",
    "topic",
    "title",
    "text",
    "audience",
    "status",
    "links",
    "continues",
    "related",
    "source",
    "as_of",
    "backfill",
];

/// Each type of record, with the fields that only some types have.
const TYPES: [(&str, &[&str]); 7] = [
    ("summary", &["proposed_type"]),
    ("decision", &[]),
    ("needs_user", &["action", "blocking", "refused"]),
    ("needs_orchestrator", &["action", "blocking", "refused"]),
    ("topic_dormant", &[]),
    (
        "contaminated",
        &["session", "reason", "state", "evidence", "by"],
    ),
    ("holding", &["enforce_from"]),
];

/// What's wrong with a field's value.
type Problem = &'static str;

/// The text that `value` is, without the space around it.
fn text(value: Value<'_>) -> Result<String, Problem> {
    let text = value.text().ok_or("isn't a string")?;
    let text = text.trim();

    (!text.is_empty())
        .then(|| text.to_owned())
        .ok_or("is empty")
}

/// The text that `value` is, if it's on one line.
fn line(value: Value<'_>) -> Result<String, Problem> {
    let text = text(value)?;

    (!text.contains(LINE_ENDS))
        .then_some(text)
        .ok_or("isn't on one line")
}

/// The slug that `value` is.
fn slug(value: Value<'_>) -> Result<Slug, Problem> {
    value
        .text()
        .and_then(|text| Slug::parse(&text))
        .ok_or("isn't snake_case, of a-z and 0-9, up to 64 characters long")
}

/// The subject's ID that `value` is.
fn subject(value: Value<'_>) -> Result<Subject, Problem> {
    value
        .text()
        .and_then(|text| Subject::parse(&text))
        .ok_or("isn't a letter or a digit, then letters, digits, _ and -, 64 in all at most")
}

/// The time that `value` is, to the second.
fn moment(value: Value<'_>) -> Result<DateTime<Utc>, Problem> {
    value
        .text()
        .and_then(|text| time::parse(&text))
        .map(|time| time.trunc_subsecs(0))
        .ok_or("isn't a time with its offset, such as 2026-12-01T12:00:00Z")
}

/// The boolean that `value` is.
fn boolean(value: Value<'_>) -> Result<bool, Problem> {
    value.boolean().ok_or("isn't true or false")
}

/// The state that `value` is.
fn state(value: Value<'_>) -> Result<State, Problem> {
    State::ALL
        .into_iter()
        .find(|state| value.is(state.name()))
        .ok_or("isn't contaminated, looks_clean or cleared")
}

/// The type that `value` proposes, which there isn't yet.
fn new_type(value: Value<'_>) -> Result<String, Problem> {
    let name = text(value)?;

    TYPES
        .iter()
        .all(|(known, _)| *known != name)
        .then_some(name)
        .ok_or("is a type already, so the record can have it")
}

/// An object's fields, which are read one by one.
struct Fields<'a> {
    object: &'a Object<'a>,

    /// What the names of its fields start with in an error.
    within: String,
}

impl<'a> Fields<'a> {
    fn invalid(&self, name: &str, problem: Problem) -> Invalid {
        Invalid {
            field: format!("{}{name}", self.within),
            problem,
        }
    }

    /// A field's value. `null` is the same as none.
    fn value(&self, name: &str) -> Option<Value<'a>> {
        self.object.get(name).filter(|value| !value.is_null())
    }

    fn optional<T>(
        &self,
        name: &str,
        read: impl Fn(Value<'a>) -> Result<T, Problem>,
    ) -> Result<Option<T>, Invalid> {
        self.value(name)
            .map(|value| read(value).map_err(|problem| self.invalid(name, problem)))
            .transpose()
    }

    fn required<T>(
        &self,
        name: &str,
        read: impl Fn(Value<'a>) -> Result<T, Problem>,
    ) -> Result<T, Invalid> {
        self.optional(name, read)?
            .ok_or_else(|| self.invalid(name, "is missing"))
    }

    /// A list's items, or none without the field. Here `null` isn't the same as none: in a
    /// mark, it could stand for evidence that was lost.
    fn list(&self, name: &str) -> Result<Vec<Value<'a>>, Invalid> {
        self.object
            .get(name)
            .map_or(Some(Vec::new()), Value::items)
            .ok_or_else(|| self.invalid(name, "isn't a list"))
    }

    /// A list's items, each of which `read` takes.
    fn list_of<T>(
        &self,
        name: &str,
        read: impl Fn(Value<'a>) -> Result<T, Problem>,
    ) -> Result<Vec<T>, Invalid> {
        self.list(name)?
            .into_iter()
            .map(|item| read(item).map_err(|problem| self.invalid(name, problem)))
            .collect()
    }

    /// What `read` makes of the object that a field holds.
    fn inner<T>(
        &self,
        name: &str,
        value: Value<'_>,
        read: impl Fn(&Fields<'_>) -> Result<T, Invalid>,
    ) -> Result<T, Invalid> {
        let object = value
            .object()
            .ok_or_else(|| self.invalid(name, "isn't an object"))?;

        read(&Fields {
            object: &object,
            within: format!("{name}."),
        })
    }

    /// The fields that aren't any of `known`.
    fn extra(&self, known: &[&str]) -> Extra {
        self.object
            .members()
            .into_iter()
            .filter(|(name, _)| !known.contains(&name.as_ref()))
            .map(|(name, value)| (name.into_owned(), value.to_json()))
            .collect()
    }
}

/// Where a record comes from, as the value of its `source` says.
fn source(fields: &Fields<'_>) -> Result<Source, Invalid> {
    Ok(Source {
        transcript: fields.required("transcript", text)?,
        first: fields.optional("first", text)?,
        last: fields.optional("last", text)?,
        after: fields.optional("after", text)?,
        end: fields.optional("end", text)?,
        session: fields.optional("session", text)?,
        extra: fields.extra(&["transcript", "first", "last", "after", "end", "session"]),
    })
}

/// One item of a mark's evidence.
fn evidence(fields: &Fields<'_>) -> Result<Evidence, Invalid> {
    Ok(Evidence {
        message: fields.required("message", text)?,
        time: fields.required("time", text)?,
        transcript: fields.required("transcript", text)?,
        kind: fields.optional("kind", slug)?.unwrap_or(Slug::REPLY),
        extra: fields.extra(&["message", "time", "transcript", "kind"]),
    })
}

/// What a record asks somebody for.
fn ask(fields: &Fields<'_>) -> Result<Ask, Invalid> {
    Ok(Ask {
        action: fields.optional("action", line)?,
        blocking: fields.optional("blocking", boolean)?,
        refused: fields.optional("refused", line)?,
    })
}

/// A record's mark.
fn mark(fields: &Fields<'_>) -> Result<Mark, Invalid> {
    let evidence = fields
        .list("evidence")?
        .into_iter()
        .enumerate()
        .map(|(i, item)| fields.inner(&format!("evidence.{i}"), item, evidence))
        .collect::<Result<_, _>>()?;

    Ok(Mark {
        session: fields.required("session", text)?,
        reason: fields.required("reason", slug)?,
        state: fields.required("state", state)?,
        evidence,
        by: fields.optional("by", line)?,
    })
}

/// A record's type, with its own fields. Those of other types have to be missing.
fn kind(fields: &Fields<'_>) -> Result<Kind, Invalid> {
    let name = fields.required("type", text)?;

    let kind = match name.as_str() {
        "summary" => Kind::Summary {
            proposed_type: fields.optional("proposed_type", new_type)?,
        },
        "decision" => Kind::Decision,
        "needs_user" => Kind::NeedsUser(ask(fields)?),
        "needs_orchestrator" => Kind::NeedsOrchestrator(ask(fields)?),
        "topic_dormant" => Kind::TopicDormant,
        "contaminated" => Kind::Contaminated(mark(fields)?),
        "holding" => Kind::Holding {
            enforce_from: fields.required("enforce_from", moment)?,
        },
        _ => Err(fields.invalid("type", "isn't a type of record"))?,
    };

    let own = TYPES
        .iter()
        .find(|(known, _)| *known == name)
        .map_or(&[][..], |(_, own)| own);
    let misplaced = TYPES
        .iter()
        .flat_map(|(_, others)| *others)
        .find(|field| !own.contains(field) && fields.value(field).is_some());

    match misplaced {
        Some(field) => Err(fields.invalid(field, "isn't a field of this type of record")),
        None => Ok(kind),
    }
}

/// The record that `object` is.
pub fn record(object: &Object<'_>, defaults: &Defaults) -> Result<Record, Invalid> {
    let fields = Fields {
        object,
        within: String::new(),
    };
    let missing = |name: &str| fields.invalid(name, "is missing");

    let time = fields
        .optional("time", moment)?
        .or(defaults.time)
        .ok_or_else(|| missing("time"))?;
    let as_of = fields.optional("as_of", moment)?;

    if as_of.is_some_and(|as_of| as_of > time) {
        Err(fields.invalid("as_of", "is after the record's time"))?;
    }

    let known: Vec<&str> = TYPES
        .iter()
        .flat_map(|(_, own)| *own)
        .chain(&COMMON)
        .copied()
        .collect();

    Ok(Record {
        time,
        subject: fields
            .optional("subject", subject)?
            .or_else(|| defaults.subject.clone())
            .ok_or_else(|| missing("subject"))?,
        kind: kind(&fields)?,
        topic: fields.required("topic", slug)?,
        title: fields.required("title", text)?,
        text: fields.required("text", text)?,
        audience: fields.required("audience", text)?,
        status: fields.optional("status", text)?,
        links: fields.list_of("links", text)?,
        continues: fields.optional("continues", slug)?,
        related: fields.list_of("related", slug)?,
        source: fields
            .value("source")
            .map(|value| fields.inner("source", value, source))
            .transpose()?,
        as_of,
        backfill: fields.optional("backfill", boolean)?.unwrap_or_default(),
        extra: fields.extra(&known),
    })
}

/// A line of a store's log, or what it would be today if it's a mark from before marks had
/// reasons.
pub fn as_current(line: &[u8]) -> Cow<'_, [u8]> {
    let flagged = Object::parse(line)
        .filter(|object| object.get("type").is_some_and(|name| name.is(FLAGGED)));

    flagged.map_or(Cow::Borrowed(line), |object| {
        let mut json = Builder::default();

        for (name, value) in object.members() {
            match name.as_ref() {
                "type" => json.text("type", "contaminated"),
                "state" if value.is(FLAGGED) => json.text("state", State::Contaminated.name()),
                "refusals" => json.json("evidence", &value.to_json()),
                "reason" | "evidence" => {}
                "topic" if object.get("session").and_then(Value::text).is_some() => {}
                _ => json.json(&name, &value.to_json()),
            }
        }

        json.text("reason", Slug::REFUSAL.as_str());

        if let Some(session) = object.get("session").and_then(Value::text) {
            json.text("topic", Slug::of_marks(&session, &Slug::REFUSAL).as_str());
        }

        Cow::Owned(json.finish().into_bytes())
    })
}
