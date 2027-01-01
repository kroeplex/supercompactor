//! Reads records from JSON, and says what's wrong with one that isn't valid.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeSet;

use crate::json::Builder;
use crate::json::Json;
use crate::json::Object;
use crate::json::Value;
use crate::name::Slug;
use crate::name::Subject;
use crate::record::Ask;
use crate::record::Evidence;
use crate::record::Extra;
use crate::record::Invalid;
use crate::record::Kind;
use crate::record::LegibleMark;
use crate::record::Mark;
use crate::record::OneLine;
use crate::record::Record;
use crate::record::Source;
use crate::record::State;
use crate::record::Text;
use crate::record::Type;
use crate::record::UnreadableRecord;
use crate::time;
use crate::time::Moment;

/// The type of a mark from before marks had reasons, and its state where that's
/// `contaminated` now.
const FLAGGED: &str = "flagged";

/// How deep a new record can be nested, itself included. The Python writes none that's deeper.
const DEEPEST: usize = 255;

/// What's wrong with a field's value.
type Problem = &'static str;

/// The text that `value` is.
fn text(value: Value<'_>) -> Result<Text, Problem> {
    let text = value.text().ok_or("isn't a string")?;

    Text::parse(&text).ok_or("is empty")
}

/// The text that `value` is, if it's on one line.
fn line(value: Value<'_>) -> Result<OneLine, Problem> {
    OneLine::new(text(value)?).ok_or("isn't on one line")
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
fn moment(value: Value<'_>) -> Result<Moment, Problem> {
    value
        .text()
        .and_then(|text| Moment::parse(&text))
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

/// The type of record that `value` names.
fn record_type(value: Value<'_>) -> Result<Type, Problem> {
    Type::ALL
        .into_iter()
        .find(|known| value.is(known.name()))
        .ok_or("isn't a type of record")
}

/// The type that `value` proposes, which there isn't yet.
fn new_type(value: Value<'_>) -> Result<Text, Problem> {
    let name = text(value)?;

    Type::ALL
        .into_iter()
        .all(|known| known.name() != name.as_str())
        .then_some(name)
        .ok_or("is a type already, so the record can have it")
}

/// An object's fields, which are read one by one. Those that nothing asked for are the ones that
/// this version doesn't know.
struct Fields<'a> {
    object: &'a Object<'a>,
    asked: RefCell<BTreeSet<&'static str>>,

    /// What the names of its fields start with in an error.
    within: String,
}

impl<'a> Fields<'a> {
    fn of(object: &'a Object<'a>) -> Self {
        Self {
            object,
            asked: RefCell::default(),
            within: String::new(),
        }
    }

    fn invalid(&self, name: &str, problem: Problem) -> Invalid {
        Invalid {
            field: format!("{}{name}", self.within),
            problem,
        }
    }

    fn get(&self, name: &'static str) -> Option<Value<'a>> {
        self.asked.borrow_mut().insert(name);

        self.object.get(name)
    }

    /// A field's value. `null` is the same as none.
    fn value(&self, name: &'static str) -> Option<Value<'a>> {
        self.get(name).filter(|value| !value.is_null())
    }

    fn optional<T>(
        &self,
        name: &'static str,
        read: impl Fn(Value<'a>) -> Result<T, Problem>,
    ) -> Result<Option<T>, Invalid> {
        self.value(name)
            .map(|value| read(value).map_err(|problem| self.invalid(name, problem)))
            .transpose()
    }

    fn required<T>(
        &self,
        name: &'static str,
        read: impl Fn(Value<'a>) -> Result<T, Problem>,
    ) -> Result<T, Invalid> {
        self.optional(name, read)?
            .ok_or_else(|| self.invalid(name, "is missing"))
    }

    /// A list's items, or none without the field. Here `null` isn't the same as none: in a
    /// mark, it could stand for evidence that was lost.
    fn list(&self, name: &'static str) -> Result<Vec<Value<'a>>, Invalid> {
        self.get(name)
            .map_or(Some(Vec::new()), Value::items)
            .ok_or_else(|| self.invalid(name, "isn't a list"))
    }

    /// A list's items, each of which `read` takes.
    fn list_of<T>(
        &self,
        name: &'static str,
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
            asked: RefCell::default(),
            within: format!("{name}."),
        })
    }

    /// The fields that nothing asked for so far.
    fn extra(&self) -> Extra {
        let asked = self.asked.borrow();

        let extra = self
            .object
            .members()
            .into_iter()
            .filter(|(name, _)| !asked.contains(name.as_ref()))
            .map(|(name, value)| (name.into_owned(), value.to_log()))
            .collect();

        Extra(extra)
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
        extra: fields.extra(),
    })
}

/// One item of a mark's evidence.
fn evidence(fields: &Fields<'_>) -> Result<Evidence, Invalid> {
    Ok(Evidence {
        message: fields.required("message", text)?,
        time: fields.required("time", text)?,
        transcript: fields.required("transcript", text)?,
        kind: fields.optional("kind", slug)?.unwrap_or(Slug::REPLY),
        extra: fields.extra(),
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
        lists_all: fields.optional("lists_all", boolean)?.unwrap_or_default(),
    })
}

/// A record's type, with its own fields. Those of other types have to be missing.
fn kind(fields: &Fields<'_>) -> Result<Kind, Invalid> {
    let own = fields.required("type", record_type)?;

    let kind = match own {
        Type::Summary => Kind::Summary {
            proposed_type: fields.optional("proposed_type", new_type)?,
        },
        Type::Decision => Kind::Decision,
        Type::NeedsUser => Kind::NeedsUser(ask(fields)?),
        Type::NeedsOrchestrator => Kind::NeedsOrchestrator(ask(fields)?),
        Type::TopicDormant => Kind::TopicDormant,
        Type::Contaminated => Kind::Contaminated(mark(fields)?),
        Type::Holding => Kind::Holding {
            enforce_from: fields.required("enforce_from", moment)?,
        },
    };

    let misplaced = Type::ALL
        .into_iter()
        .flat_map(Type::fields)
        .find(|field| !own.fields().contains(field) && fields.value(field).is_some());

    match misplaced {
        Some(field) => Err(fields.invalid(field, "isn't a field of this type of record")),
        None => Ok(kind),
    }
}

/// The record that `object` is, which is of `subject` and from `time` if it doesn't say.
fn record(
    object: &Object<'_>,
    subject: Option<&Subject>,
    time: Option<Moment>,
) -> Result<Record, Invalid> {
    let fields = Fields::of(object);
    let missing = |name: &str| fields.invalid(name, "is missing");

    let time = fields
        .optional("time", moment)?
        .or(time)
        .ok_or_else(|| missing("time"))?;
    let as_of = fields.optional("as_of", moment)?;

    if as_of.is_some_and(|as_of| as_of > time) {
        Err(fields.invalid("as_of", "is after the record's time"))?;
    }

    let kind = kind(&fields)?;

    // The Python takes this with any type of record, and writes it again.
    let stray = match kind {
        Kind::Holding { .. } => None,
        _ => fields.optional("enforce_from", moment)?,
    };

    let stray = stray.map(|time| {
        let time = Json::text(&time.to_string());

        ("enforce_from".to_owned(), time)
    });

    Ok(Record {
        time,
        subject: fields
            .optional("subject", self::subject)?
            .or_else(|| subject.cloned())
            .ok_or_else(|| missing("subject"))?,
        kind,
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

        // Last, as it's what none of the others asked for.
        extra: Extra(stray.into_iter().chain(fields.extra().0).collect()),
    })
}

/// The record that a new one's JSON is, which has to be of `subject` if there is one.
pub fn new(json: &str, subject: Option<&Subject>, now: Moment) -> Result<Record, Invalid> {
    let value = Value::parse(json.as_bytes()).ok_or_else(Invalid::not_an_object)?;
    let object = value.object().ok_or_else(Invalid::not_an_object)?;

    if value.depth() > DEEPEST {
        Err(Invalid {
            field: "record".to_owned(),
            problem: "is nested more than 255 deep",
        })?;
    }

    let record = record(&object, subject, Some(now))?;

    if subject.is_some_and(|subject| *subject != record.subject) {
        Err(Invalid {
            field: "subject".to_owned(),
            problem: "isn't the one that the record is for",
        })?;
    }

    Ok(record)
}

/// A line of a store's log, or what it would be today if it's a mark from before marks had
/// reasons.
fn as_current(line: &str) -> Cow<'_, str> {
    let flagged = Object::parse(line.as_bytes())
        .filter(|object| object.get("type").is_some_and(|name| name.is(FLAGGED)));

    flagged.map_or(Cow::Borrowed(line), |object| {
        let mut json = Builder::default();

        for (name, value) in object.members() {
            match name.as_ref() {
                "type" => json.text("type", "contaminated"),
                "state" if value.is(FLAGGED) => json.text("state", State::Contaminated.name()),
                "refusals" => json.add("evidence", &value.to_source()),
                "reason" | "evidence" => {}
                "topic" if object.get("session").and_then(Value::text).is_some() => {}
                _ => json.add(&name, &value.to_source()),
            }
        }

        json.text("reason", Slug::REFUSAL.as_str());

        if let Some(session) = object.get("session").and_then(Value::text) {
            json.text("topic", Slug::of_marks(&session, &Slug::REFUSAL).as_str());
        }

        Cow::Owned(json.finish().to_string())
    })
}

/// What `read` makes of a field of `object`, if it can be read.
fn legible<'a, T>(
    object: &Object<'a>,
    name: &str,
    read: impl Fn(Value<'a>) -> Result<T, Problem>,
) -> Option<T> {
    object.get(name).and_then(|value| read(value).ok())
}

/// What can be read of an item of a mark's evidence.
fn legible_evidence(item: Value<'_>) -> Evidence {
    let object = item.object().unwrap_or_default();
    let known = |name| legible(&object, name, text).unwrap_or_else(Text::unknown);

    evidence(&Fields::of(&object)).unwrap_or_else(|_| Evidence {
        message: known("message"),
        time: known("time"),
        transcript: known("transcript"),
        kind: legible(&object, "kind", slug).unwrap_or(Slug::UNKNOWN),
        extra: Extra::default(),
    })
}

/// What can be read of a mark's record, or `None` if it doesn't name its session. A reason that
/// can't be read is taken for a stopped reply's, so that what clears such a mark clears this one.
fn legible_mark(object: &Object<'_>) -> Option<LegibleMark> {
    Some(LegibleMark {
        time: legible(object, "time", text).and_then(|time| time::parse_as_utc(time.as_str())),
        mark: Mark {
            session: legible(object, "session", text)?,
            reason: legible(object, "reason", slug).unwrap_or(Slug::REFUSAL),
            state: State::Contaminated,
            evidence: object
                .get("evidence")
                .and_then(Value::items)
                .unwrap_or_default()
                .into_iter()
                .map(legible_evidence)
                .collect(),
            by: legible(object, "by", line),
            lists_all: false,
        },
        audience: legible(object, "audience", text).unwrap_or_else(Text::unknown),
    })
}

/// The record that a line of a store's log is.
pub fn stored(line: &[u8]) -> Result<Record, UnreadableRecord> {
    let line = std::str::from_utf8(line).map_err(|_| UnreadableRecord::Line)?;
    let line = as_current(line);
    let object = Object::parse(line.as_bytes()).ok_or(UnreadableRecord::Line)?;

    record(&object, None, None).map_err(|invalid| match object.get("type").map(record_type) {
        Some(Ok(Type::Contaminated)) => match legible_mark(&object) {
            Some(legible) => UnreadableRecord::Mark {
                legible: Box::new(legible),
                invalid,
            },
            None => UnreadableRecord::Nameless(invalid),
        },
        Some(Ok(Type::Holding)) => UnreadableRecord::Holding(invalid),
        _ => UnreadableRecord::Other(invalid),
    })
}
