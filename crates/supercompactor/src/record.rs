//! Records: what's noted about a subject, each a line of JSON in a store.
//!
//! Reading one checks it. The fields that this version doesn't know are kept, so that it can
//! pass on what a newer one wrote.

mod read;
mod write;

use chrono::DateTime;
use chrono::Utc;

use crate::json::Object;
use crate::name::Slug;
use crate::name::Subject;

/// The fields that this version doesn't know, each with its value's JSON.
pub type Extra = Vec<(String, String)>;

/// Where in a transcript a record comes from, for a reader to check it there.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Source {
    /// The transcript's ID.
    pub transcript: String,

    /// The IDs of the first and last messages that the record is about.
    pub first: Option<String>,
    pub last: Option<String>,

    /// From `drive`: the cursors that the part it read starts after and ends at, and the
    /// session it's of.
    pub after: Option<String>,
    pub end: Option<String>,
    pub session: Option<String>,

    pub extra: Extra,
}

/// What a record of something that somebody is waited on for says of it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Ask {
    /// The one thing to do, on one line.
    pub action: Option<String>,

    /// Whether the subject can't go on without it, if that's known.
    pub blocking: Option<bool>,

    /// The tool call that a permission check refused, on one line, if it's the approval of
    /// one that's waited for. It's from the transcript, so it's only ever shown.
    pub refused: Option<String>,
}

/// Where a mark's reason was noticed, but never what was.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Evidence {
    /// The message's ID.
    pub message: String,

    /// Its time, as the transcript has it.
    pub time: String,

    /// The ID of the transcript that it's in.
    pub transcript: String,

    /// What it is, in the reason's words: for a stop, a `reply`, or a `call` of `drive`'s,
    /// which goes by the first message that it was given.
    pub kind: Slug,

    pub extra: Extra,
}

/// What a mark says of its session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// What was noticed is in the session's live context.
    Contaminated,

    /// A rewind undid it, or a new transcript started without it.
    LooksClean,

    /// A person cleared it.
    Cleared,
}

impl State {
    const ALL: [Self; 3] = [Self::Contaminated, Self::LooksClean, Self::Cleared];

    /// The state as a record names it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Contaminated => "contaminated",
            Self::LooksClean => "looks_clean",
            Self::Cleared => "cleared",
        }
    }
}

/// A mark on a session: that something was noticed in it, or that a person cleared that.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mark {
    pub session: String,
    pub reason: Slug,
    pub state: State,

    /// Everything that was noticed so far, in order.
    pub evidence: Vec<Evidence>,

    /// The person who cleared the mark or held the session, on one line.
    pub by: Option<String>,
}

/// A record's type, with the fields that only it has.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Kind {
    Summary {
        /// The type that the writer would have used if there were one.
        proposed_type: Option<String>,
    },
    Decision,
    NeedsUser(Ask),
    NeedsOrchestrator(Ask),
    TopicDormant,
    Contaminated(Mark),

    /// Holding marked sessions was switched on at a time.
    Holding {
        enforce_from: DateTime<Utc>,
    },
}

impl Kind {
    /// The type as a record names it.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Summary { .. } => "summary",
            Self::Decision => "decision",
            Self::NeedsUser(_) => "needs_user",
            Self::NeedsOrchestrator(_) => "needs_orchestrator",
            Self::TopicDormant => "topic_dormant",
            Self::Contaminated(_) => "contaminated",
            Self::Holding { .. } => "holding",
        }
    }
}

/// A record. Its times are to the second, and its texts aren't empty and have no space around
/// them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    /// When it was written.
    pub time: DateTime<Utc>,
    pub subject: Subject,
    pub kind: Kind,
    pub topic: Slug,

    /// The topic's title, which can change as the topic does.
    pub title: String,

    /// What happened, in a few sentences.
    pub text: String,

    /// Who may see it.
    pub audience: String,

    /// How things stand, in a few words.
    pub status: Option<String>,

    /// Links that the session showed.
    pub links: Vec<String>,

    /// The topic that this one goes on from, and others that have to do with it.
    pub continues: Option<Slug>,
    pub related: Vec<Slug>,

    pub source: Option<Source>,

    /// When what it's about happened, if that's well before `time`.
    pub as_of: Option<DateTime<Utc>>,

    /// Whether it was written while catching up, so that it isn't news.
    pub backfill: bool,

    pub extra: Extra,
}

/// Why JSON isn't a record: the first problem that was found.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{field}: {problem}")]
pub struct Invalid {
    pub field: String,
    pub problem: &'static str,
}

/// What a record that doesn't say its subject or its time gets.
#[derive(Clone, Debug, Default)]
pub struct Defaults {
    pub subject: Option<Subject>,
    pub time: Option<DateTime<Utc>>,
}

impl Record {
    /// The record that `object` is.
    pub fn read(object: &Object<'_>, defaults: &Defaults) -> Result<Self, Invalid> {
        read::record(object, defaults)
    }

    /// The record that a line of a store's log is. A mark from before marks had reasons comes
    /// back as one for a stopped reply.
    pub fn read_stored(line: &[u8]) -> Result<Self, Invalid> {
        let current = read::as_current(line);
        let object = Object::parse(&current).ok_or_else(|| Invalid {
            field: "record".to_owned(),
            problem: "isn't a JSON object",
        })?;

        Self::read(&object, &Defaults::default())
    }

    /// When what it's about happened.
    pub fn happened(&self) -> DateTime<Utc> {
        self.as_of.unwrap_or(self.time)
    }

    /// The record as a line of a store's log, without the newline. Fields that say nothing are
    /// left out.
    pub fn to_json(&self) -> String {
        write::record(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time;

    /// The fields that every record has, but for its type.
    const COMMON: &str =
        r#""topic":"release","title":"Release","text":"It's out.","audience":"team""#;

    /// A record with its type and more fields, as JSON.
    fn json(kind: &str, more: &str) -> String {
        format!(
            r#"{{"time":"2026-12-01T12:00:00Z","subject":"alpha","type":"{kind}",{COMMON}{more}}}"#
        )
    }

    /// The record that `json` is.
    fn read(json: &str) -> Result<Record, Invalid> {
        Record::read_stored(json.as_bytes())
    }

    #[test]
    fn to_json_writes_what_was_read() {
        let mark = r#","session":"local_1","reason":"refusal","state":"looks_clean""#;
        let stop = r#"{"message":"m-1","time":"2026-12-01T11:00:00.123Z","transcript":"t-1"}"#;
        let call = r#"{"message":"m-2","time":"?","transcript":"t-1","kind":"call","tries":2}"#;

        let records = [
            json("decision", ""),
            json("topic_dormant", ""),
            json("summary", r#","proposed_type":"risk""#),
            json(
                "summary",
                concat!(
                    r#","status":"done","links":["https://example.com/1","two\nlines"]"#,
                    r#","continues":"beta","related":["r2_d2","7"]"#,
                    r#","source":{"transcript":"t-1","first":"m-1","last":"m-2","after":"c-1""#,
                    r#","end":"c-2","session":"local_1","model":"small"}"#,
                    r#","as_of":"2026-11-30T08:00:00Z","backfill":true"#,
                ),
            ),
            json("needs_user", r#","action":"Merge it","blocking":false"#),
            json("needs_orchestrator", r#","blocking":true,"refused":"rm x""#),
            json("contaminated", mark),
            json(
                "contaminated",
                &format!(r#"{mark},"evidence":[{stop},{call}],"by":"Ada""#),
            ),
            json("holding", r#","enforce_from":"2026-12-02T00:00:00Z""#),
            json(
                "summary",
                r#","priority":1.5,"owner":{"name": "Ada", "on": null}"#,
            ),
        ];

        for json in records {
            assert_eq!(read(&json).unwrap().to_json(), json);
        }
    }

    #[test]
    fn to_json_leaves_out_what_says_nothing() {
        let record = json(
            "contaminated",
            concat!(
                r#","status":null,"links":[],"related":[],"source":null,"as_of":null"#,
                r#","backfill":false,"action":null,"session":"local_1","reason":"refusal""#,
                r#","state":"cleared","evidence":[{"message":"m","time":"t","transcript":"t-1""#,
                r#","kind":"reply"}],"by":null"#,
            ),
        );

        let written = json(
            "contaminated",
            concat!(
                r#","session":"local_1","reason":"refusal","state":"cleared""#,
                r#","evidence":[{"message":"m","time":"t","transcript":"t-1"}]"#,
            ),
        );

        assert_eq!(read(&record).unwrap().to_json(), written);
    }

    #[test]
    fn read_trims_texts_and_cuts_times_to_the_second() {
        let record = read(
            r#"{"text":" a\n b\t","type":"needs_user","title":"T ","audience":"\u00a0team",
                "topic":"release","subject":"alpha","action":"Merge it\n",
                "time":"2026-12-01T14:30:05.987+02:00"}"#,
        );

        let written = concat!(
            r#"{"time":"2026-12-01T12:30:05Z","subject":"alpha","type":"needs_user""#,
            r#","topic":"release","title":"T","text":"a\n b","audience":"team""#,
            r#","action":"Merge it"}"#,
        );

        let record = record.unwrap();

        assert_eq!(record.to_json(), written);
        assert_eq!(Some(record.time), time::parse("2026-12-01T12:30:05Z"));
    }

    #[test]
    fn read_takes_the_last_of_a_repeated_field() {
        let record = read(&json("summary", r#","a":1,"b":2,"a":3,"topic":"other""#)).unwrap();

        assert_eq!(record.topic.as_str(), "other");
        assert_eq!(
            record.extra,
            [
                ("a".to_owned(), "3".to_owned()),
                ("b".to_owned(), "2".to_owned())
            ]
        );
    }

    #[test]
    fn read_gives_a_subject_and_a_time_to_a_record_without() {
        let defaults = Defaults {
            subject: Subject::parse("beta"),
            time: time::parse("2026-12-24T00:00:00Z"),
        };

        let bare = format!(r#"{{"type":"decision",{COMMON}}}"#);
        let own = json("decision", "");

        let bare = Record::read(&Object::parse(bare.as_bytes()).unwrap(), &defaults).unwrap();
        let own = Record::read(&Object::parse(own.as_bytes()).unwrap(), &defaults).unwrap();

        assert_eq!(bare.subject.as_str(), "beta");
        assert_eq!(Some(bare.time), defaults.time);
        assert_eq!(own.subject.as_str(), "alpha");
        assert_eq!(own.time, time::parse("2026-12-01T12:00:00Z").unwrap());
    }

    #[test]
    fn read_names_the_field_thats_wrong() {
        let mark = r#","session":"s","reason":"refusal","state":"contaminated""#;
        let stop = r#"{"message":"m","time":"t","transcript":"t"}"#;

        let cases = [
            // Of the wrong type, or not in the form that its field has.
            ("summary", r#","topic":"Release""#.to_owned(), "topic"),
            ("summary", r#","topic":null"#.to_owned(), "topic"),
            ("summary", r#","subject":"../alpha""#.to_owned(), "subject"),
            ("summary", r#","title":" ""#.to_owned(), "title"),
            ("summary", r#","text":1"#.to_owned(), "text"),
            (
                "summary",
                r#","time":"2026-12-01T12:00:00""#.to_owned(),
                "time",
            ),
            ("summary", r#","links":"one""#.to_owned(), "links"),
            ("summary", r#","links":["one",""]"#.to_owned(), "links"),
            ("summary", r#","related":null"#.to_owned(), "related"),
            ("summary", r#","related":["A"]"#.to_owned(), "related"),
            ("summary", r#","backfill":"true""#.to_owned(), "backfill"),
            ("summary", r#","source":"t-1""#.to_owned(), "source"),
            (
                "summary",
                r#","source":{"first":"m"}"#.to_owned(),
                "source.transcript",
            ),
            ("needs_user", r#","action":"a\nb""#.to_owned(), "action"),
            (
                "needs_user",
                r#","refused":"a\u2028b""#.to_owned(),
                "refused",
            ),
            ("needs_user", r#","blocking":0"#.to_owned(), "blocking"),
            // Later than the record.
            (
                "summary",
                r#","as_of":"2026-12-01T12:00:01Z""#.to_owned(),
                "as_of",
            ),
            // A type that there isn't, and one that's proposed though there is.
            ("risk", String::new(), "type"),
            (
                "summary",
                r#","proposed_type":"decision""#.to_owned(),
                "proposed_type",
            ),
            // What a mark or a switch needs.
            (
                "contaminated",
                r#","reason":"refusal","state":"cleared""#.to_owned(),
                "session",
            ),
            (
                "contaminated",
                r#","session":"s","state":"cleared""#.to_owned(),
                "reason",
            ),
            (
                "contaminated",
                r#","session":"s","reason":"refusal""#.to_owned(),
                "state",
            ),
            (
                "contaminated",
                r#","session":"s","reason":"refusal","state":"flagged""#.to_owned(),
                "state",
            ),
            (
                "contaminated",
                format!(r#"{mark},"evidence":null"#),
                "evidence",
            ),
            (
                "contaminated",
                format!(r#"{mark},"evidence":[{stop},7]"#),
                "evidence.1",
            ),
            (
                "contaminated",
                format!(r#"{mark},"evidence":[{stop},{{"message":"m","transcript":"t"}}]"#),
                "evidence.1.time",
            ),
            ("holding", String::new(), "enforce_from"),
            // Another type's.
            (
                "decision",
                r#","proposed_type":"risk""#.to_owned(),
                "proposed_type",
            ),
            ("summary", r#","action":"Merge it""#.to_owned(), "action"),
            ("decision", r#","blocking":false"#.to_owned(), "blocking"),
            ("summary", r#","refused":"rm x""#.to_owned(), "refused"),
            ("summary", r#","session":"s""#.to_owned(), "session"),
            ("needs_user", r#","reason":"refusal""#.to_owned(), "reason"),
            ("summary", r#","state":"cleared""#.to_owned(), "state"),
            ("summary", format!(r#","evidence":[{stop}]"#), "evidence"),
            ("decision", r#","by":"Ada""#.to_owned(), "by"),
            (
                "summary",
                r#","enforce_from":"2026-12-01T12:00:00Z""#.to_owned(),
                "enforce_from",
            ),
        ];

        for (kind, more, field) in cases {
            let invalid = read(&json(kind, &more)).unwrap_err();

            assert_eq!(invalid.field, field, "{kind}{more}");
        }
    }

    #[test]
    fn read_stored_needs_an_object() {
        for line in ["", "[]", "{", "null"] {
            assert_eq!(read(line).unwrap_err().field, "record", "{line:?}");
        }
    }

    #[test]
    fn read_stored_takes_a_mark_from_before_reasons() {
        let stop = r#"{"message":"m-1","time":"2026-12-01T11:00:00Z","transcript":"t-1"}"#;

        let states = [
            ("flagged", "contaminated"),
            ("looks_clean", "looks_clean"),
            ("cleared", "cleared"),
        ];

        for (old, new) in states {
            let flagged = json(
                "flagged",
                &format!(r#","session":"local_1","state":"{old}","refusals":[{stop}],"by":"Ada""#),
            );

            let current = json(
                "contaminated",
                &format!(
                    r#","session":"local_1","reason":"refusal","state":"{new}","evidence":[{stop}],"by":"Ada""#
                ),
            )
            .replace(r#""release""#, r#""contaminated_refusal_local_1""#);

            assert_eq!(read(&flagged).unwrap().to_json(), current);
        }

        // Without its session it says nothing, so it isn't a mark.
        let unnamed = read(&json("flagged", r#","state":"flagged""#)).unwrap_err();

        assert_eq!(unnamed.field, "session");
    }

    #[test]
    fn happened_is_when_what_its_about_did() {
        let news = read(&json("summary", "")).unwrap();
        let just_now = read(&json("summary", r#","as_of":"2026-12-01T12:00:00Z""#)).unwrap();
        let old = read(&json("summary", r#","as_of":"2026-11-30T08:00:00Z""#)).unwrap();

        assert_eq!(news.happened(), news.time);
        assert_eq!(just_now.happened(), news.time);
        assert_eq!(old.happened(), time::parse("2026-11-30T08:00:00Z").unwrap());
    }
}
