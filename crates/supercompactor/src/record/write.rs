//! Writes records as JSON, with their fields in a fixed order, and without those that say
//! nothing. Each type is taken apart whole, so that no field is left out by mistake.

use crate::json::Builder;
use crate::json::Json;
use crate::name::Slug;
use crate::record::Ask;
use crate::record::Evidence;
use crate::record::Extra;
use crate::record::Kind;
use crate::record::Mark;
use crate::record::OneLine;
use crate::record::Record;
use crate::record::Source;
use crate::record::Text;

/// Adds a text, if there is one.
fn add(json: &mut Builder, name: &str, text: Option<&Text>) {
    if let Some(text) = text {
        json.text(name, text.as_str());
    }
}

/// Adds a text on one line, if there is one.
fn add_line(json: &mut Builder, name: &str, line: Option<&OneLine>) {
    if let Some(line) = line {
        json.text(name, line.as_str());
    }
}

/// Adds a list, if it has items.
fn add_list(json: &mut Builder, name: &str, items: impl ExactSizeIterator<Item = Json>) {
    if items.len() > 0 {
        json.add(name, &Json::array(items));
    }
}

/// Adds the fields that this version doesn't know.
fn add_extra(json: &mut Builder, extra: &Extra) {
    for (name, value) in &extra.0 {
        json.add(name, value);
    }
}

fn source(source: &Source) -> Json {
    let Source {
        transcript,
        first,
        last,
        after,
        end,
        session,
        extra,
    } = source;

    let mut json = Builder::default();
    json.text("transcript", transcript.as_str());
    add(&mut json, "first", first.as_ref());
    add(&mut json, "last", last.as_ref());
    add(&mut json, "after", after.as_ref());
    add(&mut json, "end", end.as_ref());
    add(&mut json, "session", session.as_ref());
    add_extra(&mut json, extra);

    json.finish()
}

/// The JSON of evidence, which says what kind it is, or may leave that out for a reply.
pub fn evidence(evidence: &Evidence, is_full: bool) -> Json {
    let Evidence {
        message,
        time,
        transcript,
        kind,
        extra,
    } = evidence;

    let mut json = Builder::default();
    json.text("message", message.as_str());
    json.text("time", time.as_str());
    json.text("transcript", transcript.as_str());

    if is_full || *kind != Slug::REPLY {
        json.text("kind", kind.as_str());
    }

    add_extra(&mut json, extra);

    json.finish()
}

fn add_ask(json: &mut Builder, ask: &Ask) {
    let Ask {
        action,
        blocking,
        refused,
    } = ask;

    add_line(json, "action", action.as_ref());

    if let Some(blocking) = blocking {
        json.add("blocking", &Json::boolean(*blocking));
    }

    add_line(json, "refused", refused.as_ref());
}

fn add_mark(json: &mut Builder, mark: &Mark) {
    let Mark {
        session,
        reason,
        state,
        evidence: stops,
        by,
        lists_all,
    } = mark;

    json.text("session", session.as_str());
    json.text("reason", reason.as_str());
    json.text("state", state.name());
    add_list(
        json,
        "evidence",
        stops.iter().map(|stop| evidence(stop, false)),
    );
    add_line(json, "by", by.as_ref());

    if *lists_all {
        json.add("lists_all", &Json::boolean(true));
    }
}

/// Adds the fields that only the record's type has.
fn add_kind(json: &mut Builder, kind: &Kind) {
    match kind {
        Kind::Summary { proposed_type } => add(json, "proposed_type", proposed_type.as_ref()),
        Kind::NeedsUser(ask) | Kind::NeedsOrchestrator(ask) => add_ask(json, ask),
        Kind::Contaminated(mark) => add_mark(json, mark),
        Kind::Holding { enforce_from } => json.text("enforce_from", &enforce_from.to_string()),
        Kind::Decision | Kind::TopicDormant => {}
    }
}

/// A record's JSON.
pub fn record(record: &Record) -> Json {
    let Record {
        time,
        subject,
        kind,
        topic,
        title,
        text,
        audience,
        status,
        links,
        continues,
        related,
        source: from,
        as_of,
        backfill,
        extra,
    } = record;

    let slug = |slug: &Slug| Json::text(slug.as_str());

    let mut json = Builder::default();
    json.text("time", &time.to_string());
    json.text("subject", subject.as_str());
    json.text("type", kind.record_type().name());
    json.text("topic", topic.as_str());
    json.text("title", title.as_str());
    json.text("text", text.as_str());
    json.text("audience", audience.as_str());
    add(&mut json, "status", status.as_ref());
    add_list(
        &mut json,
        "links",
        links.iter().map(|link| Json::text(link.as_str())),
    );

    if let Some(continues) = continues {
        json.add("continues", &slug(continues));
    }

    add_list(&mut json, "related", related.iter().map(slug));

    if let Some(from) = from {
        json.add("source", &source(from));
    }

    if let Some(as_of) = as_of {
        json.text("as_of", &as_of.to_string());
    }

    if *backfill {
        json.add("backfill", &Json::boolean(true));
    }

    add_kind(&mut json, kind);
    add_extra(&mut json, extra);

    json.finish()
}
