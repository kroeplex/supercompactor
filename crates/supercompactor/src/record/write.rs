//! Writes records as JSON, with their fields in a fixed order, and without those that say
//! nothing.

use crate::json;
use crate::json::Builder;
use crate::name::Slug;
use crate::record::Evidence;
use crate::record::Extra;
use crate::record::Kind;
use crate::record::Record;
use crate::record::Source;
use crate::time;

/// Adds a text, if there is one.
fn add(json: &mut Builder, name: &str, text: Option<&str>) {
    if let Some(text) = text {
        json.text(name, text);
    }
}

/// Adds a list, if it has items, from the JSON of each.
fn add_list(json: &mut Builder, name: &str, items: Vec<String>) {
    if !items.is_empty() {
        json.json(name, &json::array(items));
    }
}

/// Adds the fields that this version doesn't know.
fn add_extra(json: &mut Builder, extra: &Extra) {
    for (name, value) in extra {
        json.json(name, value);
    }
}

fn source(source: &Source) -> String {
    let mut json = Builder::default();
    json.text("transcript", &source.transcript);
    add(&mut json, "first", source.first.as_deref());
    add(&mut json, "last", source.last.as_deref());
    add(&mut json, "after", source.after.as_deref());
    add(&mut json, "end", source.end.as_deref());
    add(&mut json, "session", source.session.as_deref());
    add_extra(&mut json, &source.extra);

    json.finish()
}

fn evidence(evidence: &Evidence) -> String {
    let mut json = Builder::default();
    json.text("message", &evidence.message);
    json.text("time", &evidence.time);
    json.text("transcript", &evidence.transcript);

    if evidence.kind != Slug::REPLY {
        json.text("kind", evidence.kind.as_str());
    }

    add_extra(&mut json, &evidence.extra);

    json.finish()
}

/// Adds the fields that only the record's type has.
fn add_kind(json: &mut Builder, kind: &Kind) {
    match kind {
        Kind::Summary { proposed_type } => add(json, "proposed_type", proposed_type.as_deref()),
        Kind::NeedsUser(ask) | Kind::NeedsOrchestrator(ask) => {
            add(json, "action", ask.action.as_deref());

            if let Some(blocking) = ask.blocking {
                json.json("blocking", if blocking { "true" } else { "false" });
            }

            add(json, "refused", ask.refused.as_deref());
        }
        Kind::Contaminated(mark) => {
            json.text("session", &mark.session);
            json.text("reason", mark.reason.as_str());
            json.text("state", mark.state.name());
            add_list(
                json,
                "evidence",
                mark.evidence.iter().map(evidence).collect(),
            );
            add(json, "by", mark.by.as_deref());
        }
        Kind::Holding { enforce_from } => json.text("enforce_from", &time::format(*enforce_from)),
        Kind::Decision | Kind::TopicDormant => {}
    }
}

/// A record's JSON.
pub fn record(record: &Record) -> String {
    let mut json = Builder::default();
    json.text("time", &time::format(record.time));
    json.text("subject", record.subject.as_str());
    json.text("type", record.kind.name());
    json.text("topic", record.topic.as_str());
    json.text("title", &record.title);
    json.text("text", &record.text);
    json.text("audience", &record.audience);
    add(&mut json, "status", record.status.as_deref());
    add_list(
        &mut json,
        "links",
        record.links.iter().map(|link| json::quote(link)).collect(),
    );
    add(
        &mut json,
        "continues",
        record.continues.as_ref().map(Slug::as_str),
    );
    add_list(
        &mut json,
        "related",
        record
            .related
            .iter()
            .map(|topic| json::quote(topic.as_str()))
            .collect(),
    );

    if let Some(from) = &record.source {
        json.json("source", &source(from));
    }

    if let Some(as_of) = record.as_of {
        json.text("as_of", &time::format(as_of));
    }

    if record.backfill {
        json.json("backfill", "true");
    }

    add_kind(&mut json, &record.kind);
    add_extra(&mut json, &record.extra);

    json.finish()
}
