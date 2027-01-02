//! What came of a model call, as it's kept in a state directory until it has been carried out. So
//! nothing of it is lost if the store can't be added to, or if `drive` ends.

use crate::id::Id;
use crate::json::Builder;
use crate::json::Json;
use crate::json::Object;
use crate::name::Slug;
use crate::name::Subject;
use crate::record::Evidence;
use crate::record::Kind;
use crate::record::Mark;
use crate::record::Record;
use crate::record::State;
use crate::record::Text;
use crate::scan;
use crate::time::Moment;

/// What a call came to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Called {
    /// The model answered, with these records to store.
    Answered(Vec<Record>),

    /// Its answer isn't valid, so that the window is passed over.
    Invalid,

    /// The model's safeguards stopped it, which the session's mark has to list so.
    Stopped(Box<Evidence>),
}

/// What came of a call on a part of this session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outcome {
    pub session: Id,

    /// Who a mark on the session is for. It's from the settings that the call was made by, as those
    /// can be gone by now, and a stop has to be marked all the same.
    pub audience: Text,

    /// Whether there was more to read after that part.
    pub is_backfill: bool,
    pub called: Called,
}

/// The JSON of `stop` as the only one of a mark on `session`, since a record can be read back.
fn mark(subject: &Subject, session: &Id, audience: &Text, stop: &Evidence) -> Json {
    let mark = Mark {
        session: scan::name(session),
        reason: Slug::REFUSAL,
        state: State::Contaminated,
        evidence: vec![stop.clone()],
        by: None,
        lists_all: false,
    };

    mark.to_record(subject, audience, Moment::now()).to_json()
}

impl Outcome {
    pub fn to_json(&self, subject: &Subject) -> Json {
        let mut json = Builder::default();
        json.text("session", self.session.as_str());
        json.text("audience", self.audience.as_str());
        json.add("is_backfill", &Json::boolean(self.is_backfill));

        match &self.called {
            Called::Answered(records) => {
                json.add("records", &Json::array(records.iter().map(Record::to_json)));
            }
            Called::Invalid => json.add("records", &Json::null()),
            Called::Stopped(stop) => json.add(
                "stopped",
                &mark(subject, &self.session, &self.audience, stop),
            ),
        }

        json.finish()
    }

    /// The one that `json` is, or `None` if it isn't all of one.
    pub fn parse(json: &[u8]) -> Option<Self> {
        let outcome = Object::parse(json)?;
        let session = Id::parse(&outcome.get("session")?.text()?).ok()?;
        let audience = Text::parse(&outcome.get("audience")?.text()?)?;
        let is_backfill = outcome.get("is_backfill")?.boolean()?;

        let called = if let Some(stopped) = outcome.get("stopped") {
            let record = Record::read_stored(stopped.to_json().as_bytes()).ok()?;
            let stop = match record.kind {
                Kind::Contaminated(mark) => mark.evidence.into_iter().next(),
                _ => None,
            };

            Called::Stopped(Box::new(stop?))
        } else if outcome.get("records")?.is_null() {
            Called::Invalid
        } else {
            let records = outcome.get("records")?.items()?;
            let read = |record: crate::json::Value<'_>| {
                Record::read_stored(record.to_json().as_bytes()).ok()
            };

            Called::Answered(records.into_iter().map(read).collect::<Option<_>>()?)
        };

        Some(Self {
            session,
            audience,
            is_backfill,
            called,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::record::Extra;

    fn text(text: &str) -> Text {
        Text::parse(text).unwrap()
    }

    fn outcomes() -> Vec<Outcome> {
        let record = concat!(
            r#"{"time":"2026-12-01T12:00:00Z","subject":"alpha","type":"summary","topic":"notes""#,
            r#","title":"Notes","text":"Über \"all\" of it.","audience":"team""#,
            r#","source":{"transcript":"t1","after":"m1","end":"m2","session":"local_1"}}"#
        );
        let record = Record::read_stored(record.as_bytes()).unwrap();
        let stop = Evidence {
            message: text("m1"),
            time: text("2026-12-01T12:00:00Z"),
            transcript: text("t1"),
            kind: Slug::CALL,
            extra: Extra::default(),
        };

        [
            Called::Answered(Vec::new()),
            Called::Answered(vec![record.clone(), record]),
            Called::Invalid,
            Called::Stopped(Box::new(stop)),
        ]
        .map(|called| Outcome {
            session: Id::parse("local_1").unwrap(),
            audience: text("team"),
            is_backfill: called == Called::Invalid,
            called,
        })
        .into()
    }

    #[test]
    fn parse_reads_what_to_json_wrote_and_nothing_less() {
        let alpha = Subject::parse("alpha").unwrap();

        for outcome in outcomes() {
            let json = outcome.to_json(&alpha);
            let json = json.as_str().as_bytes();

            assert_eq!(Outcome::parse(json).as_ref(), Some(&outcome));

            for end in 0..json.len() {
                assert_eq!(Outcome::parse(&json[..end]), None, "{end}");
            }
        }
    }

    #[test]
    fn parse_takes_nothing_that_lacks_a_part() {
        let alpha = Subject::parse("alpha").unwrap();
        let json = outcomes()[1].to_json(&alpha).as_str().to_owned();

        for (part, other) in [
            (r#""session":"local_1","#, ""),
            (r#""audience":"team","#, ""),
            (r#""is_backfill":false,"#, ""),
            (r#""records":"#, r#""record":"#),
            (r#""topic":"notes""#, r#""topic":7"#),
        ] {
            let json = json.replacen(part, other, 1);

            assert_eq!(Outcome::parse(json.as_bytes()), None, "{part}");
        }
    }
}
