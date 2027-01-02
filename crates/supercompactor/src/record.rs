//! Records: what's noted about a subject, each a line of JSON in a store.
//!
//! Reading one checks it. The fields that this version doesn't know are kept, so that it can
//! pass on what a newer one wrote.

mod text;
mod read;
mod write;
mod mark;

use chrono::DateTime;
use chrono::Utc;

use crate::json::Json;
use crate::name::Slug;
use crate::name::Subject;
pub use crate::record::text::OneLine;
pub use crate::record::text::Text;
use crate::time::Moment;

/// The fields that this version doesn't know, each with its value. Only what was read has any.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Extra(Vec<(String, Json)>);

/// Where in a transcript a record comes from, for a reader to check it there.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Source {
    /// The transcript's ID.
    pub transcript: Text,

    /// The IDs of the first and last messages that the record is about.
    pub first: Option<Text>,
    pub last: Option<Text>,

    /// From `drive`: the cursors that the part it read starts after and ends at, and the
    /// session it's of.
    pub after: Option<Text>,
    pub end: Option<Text>,
    pub session: Option<Text>,

    pub extra: Extra,
}

/// What a record of something that somebody is waited on for says of it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Ask {
    /// The one thing to do.
    pub action: Option<OneLine>,

    /// Whether the subject can't go on without it, if that's known.
    pub blocking: Option<bool>,

    /// The tool call that a permission check refused, if it's the approval of one that's waited
    /// for. It's from the transcript, so it's only ever shown.
    pub refused: Option<OneLine>,
}

/// Where a mark's reason was noticed, but never what was. For a `line`, which can't be read or
/// has no ID, some of this is only what stands in for what nobody knows.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Evidence {
    /// The message's ID. A `line` is named by its transcript's ID and the byte where it starts,
    /// such as `t1:104`.
    pub message: Text,

    /// Its time, as the transcript has it, or `unknown` if it has none. A `line` that has
    /// none has that of the message before it, or else of the one after it. But if it can be from
    /// after marked sessions came to be held, and that message isn't, it has the time when they
    /// did.
    pub time: Text,

    /// The ID of the transcript that it's in.
    pub transcript: Text,

    /// What it is, in the reason's words: for a stop, a `reply`, a `line` that could be hiding
    /// one, or a `call` of `drive`'s, which goes by the first message that it was given. A `hold`
    /// and a `mark` are no stops, but what else a clear has to end.
    pub kind: Slug,

    pub extra: Extra,
}

impl Evidence {
    /// The evidence with every field, also those that a record can do without.
    pub fn to_json(&self) -> Json {
        write::evidence(self, true)
    }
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
    pub session: Text,
    pub reason: Slug,
    pub state: State,

    /// Everything that was noticed so far, in no particular order.
    pub evidence: Vec<Evidence>,

    /// The person who cleared the mark or held the session.
    pub by: Option<OneLine>,

    /// Whether a clear lists everything that held the session and that was known then. The
    /// Python's clears can't say so.
    pub lists_all: bool,
}

/// A record's type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Type {
    Summary,
    Decision,
    NeedsUser,
    NeedsOrchestrator,
    TopicDormant,
    Contaminated,
    Holding,
}

impl Type {
    const ALL: [Self; 7] = [
        Self::Summary,
        Self::Decision,
        Self::NeedsUser,
        Self::NeedsOrchestrator,
        Self::TopicDormant,
        Self::Contaminated,
        Self::Holding,
    ];

    /// The type as a record names it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::Decision => "decision",
            Self::NeedsUser => "needs_user",
            Self::NeedsOrchestrator => "needs_orchestrator",
            Self::TopicDormant => "topic_dormant",
            Self::Contaminated => "contaminated",
            Self::Holding => "holding",
        }
    }

    /// The fields that not every type has, and this one does.
    pub(crate) fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Summary => &["proposed_type"],
            Self::NeedsUser | Self::NeedsOrchestrator => &["action", "blocking", "refused"],
            Self::Contaminated => &["session", "reason", "state", "evidence", "by"],

            // `enforce_from` and `lists_all` aren't named, as a record of any type can have them.
            Self::Decision | Self::TopicDormant | Self::Holding => &[],
        }
    }
}

/// A record's type, with the fields that only it has.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Kind {
    Summary {
        /// The type that the writer would have used if there were one.
        proposed_type: Option<Text>,
    },
    Decision,
    NeedsUser(Ask),
    NeedsOrchestrator(Ask),
    TopicDormant,
    Contaminated(Mark),

    /// Holding marked sessions was switched on at a time.
    Holding {
        enforce_from: Moment,
    },
}

impl Kind {
    pub fn record_type(&self) -> Type {
        match self {
            Self::Summary { .. } => Type::Summary,
            Self::Decision => Type::Decision,
            Self::NeedsUser(_) => Type::NeedsUser,
            Self::NeedsOrchestrator(_) => Type::NeedsOrchestrator,
            Self::TopicDormant => Type::TopicDormant,
            Self::Contaminated(_) => Type::Contaminated,
            Self::Holding { .. } => Type::Holding,
        }
    }
}

/// Why JSON isn't a record: the first problem that was found.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{field}: {problem}")]
pub struct Invalid {
    pub field: String,
    pub problem: &'static str,
}

impl Invalid {
    /// What's wrong with something that has no fields.
    fn not_an_object() -> Self {
        Self {
            field: "record".to_owned(),
            problem: "isn't a JSON object",
        }
    }
}

/// What can be read of a mark's record that isn't valid.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LegibleMark {
    /// When it was written.
    pub time: Option<DateTime<Utc>>,

    /// The mark, as one that stands, whatever state the record gives it. In its evidence,
    /// `unknown` is in place of what can't be read.
    pub mark: Mark,

    /// Who may see it, or `unknown`.
    pub audience: Text,
}

/// Why a line of a store's log can't be read, by what a reader has to make of it.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum UnreadableRecord {
    /// It isn't a JSON object in UTF-8. Nothing says what it was, so it could have been a mark.
    #[error("isn't a JSON object")]
    Line,

    /// It's a mark that doesn't name its session, so it could be on any.
    #[error(transparent)]
    Nameless(Invalid),

    /// It's a mark, which stands, with what can be read of it.
    #[error("{invalid}")]
    Mark {
        legible: Box<LegibleMark>,
        invalid: Invalid,
    },

    /// It switched holding on. Nothing says since when, so that's from the start.
    #[error(transparent)]
    Holding(Invalid),

    /// It's of another type, of one that only a newer version knows, or of none, which no version
    /// ever wrote. A reader passes over it.
    #[error(transparent)]
    Other(Invalid),
}

impl UnreadableRecord {
    /// The first thing that's wrong with it.
    pub fn invalid(&self) -> Invalid {
        match self {
            Self::Line => Invalid::not_an_object(),
            Self::Nameless(invalid)
            | Self::Mark { invalid, .. }
            | Self::Holding(invalid)
            | Self::Other(invalid) => invalid.clone(),
        }
    }
}

/// A record. Whoever writes one to a store has to see to what depends on two fields: `as_of`
/// isn't after `time`, and a proposed type isn't one that there is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    /// When it was written.
    pub time: Moment,
    pub subject: Subject,
    pub kind: Kind,
    pub topic: Slug,

    /// The topic's title, which can change as the topic does.
    pub title: Text,

    /// What happened, in a few sentences.
    pub text: Text,

    /// Who may see it.
    pub audience: Text,

    /// How things stand, in a few words.
    pub status: Option<Text>,

    /// Links that the session showed.
    pub links: Vec<Text>,

    /// The topic that this one goes on from, and others that have to do with it.
    pub continues: Option<Slug>,
    pub related: Vec<Slug>,

    pub source: Option<Source>,

    /// When what it's about happened, if that's well before `time`.
    pub as_of: Option<Moment>,

    /// Whether it was written while catching up, so that it isn't news.
    pub backfill: bool,

    pub extra: Extra,
}

impl Record {
    /// A record from `now` that has nothing but what it can't be without.
    pub fn new(
        subject: &Subject,
        kind: Kind,
        topic: Slug,
        title: Text,
        text: Text,
        audience: &Text,
        now: Moment,
    ) -> Self {
        Self {
            time: now,
            subject: subject.clone(),
            kind,
            topic,
            title,
            text,
            audience: audience.clone(),
            status: None,
            links: Vec::new(),
            continues: None,
            related: Vec::new(),
            source: None,
            as_of: None,
            backfill: false,
            extra: Extra::default(),
        }
    }

    /// The record that the JSON of a new one is. It has to be of `subject`, if there is one,
    /// and it's from `now` unless it says otherwise.
    pub fn read_new(json: &str, subject: Option<&Subject>, now: Moment) -> Result<Self, Invalid> {
        read::new(json, subject, now)
    }

    /// The record that a line of a store's log is. A mark from before marks had reasons comes
    /// back as one for a stopped reply.
    pub fn read_stored(line: &[u8]) -> Result<Self, UnreadableRecord> {
        read::stored(line)
    }

    /// When what it's about happened.
    pub fn happened(&self) -> Moment {
        self.as_of.unwrap_or(self.time)
    }

    /// The record as a line of a store's log, without the newline. Fields that say nothing are
    /// left out.
    pub fn to_json(&self) -> Json {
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

    /// The record that a line of a log is.
    fn read(json: &str) -> Result<Record, UnreadableRecord> {
        Record::read_stored(json.as_bytes())
    }

    /// What's written of the record that a line of a log is.
    fn rewrite(json: &str) -> String {
        read(json).unwrap().to_json().to_string()
    }

    /// The field that keeps JSON from being a record, whether it's new or from a log.
    fn wrong_field(json: &str) -> String {
        let invalid = match read(json).unwrap_err() {
            UnreadableRecord::Line => Invalid::not_an_object(),
            UnreadableRecord::Mark { invalid, .. }
            | UnreadableRecord::Nameless(invalid)
            | UnreadableRecord::Holding(invalid)
            | UnreadableRecord::Other(invalid) => invalid,
        };

        assert_eq!(
            Record::read_new(json, None, Moment::now()),
            Err(invalid.clone())
        );

        invalid.field
    }

    /// What can be read of a mark's record that isn't valid, with these fields.
    fn legible(more: &str) -> Option<LegibleMark> {
        match read(&json("contaminated", more)) {
            Err(UnreadableRecord::Mark { legible, .. }) => Some(*legible),
            _ => None,
        }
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
                &format!(r#"{mark},"evidence":[{stop},{call}],"by":"Ada","lists_all":true"#),
            ),
            json("holding", r#","enforce_from":"2026-12-02T00:00:00Z""#),
            json(
                "summary",
                r#","priority":1.5,"owner":{"name":"Ada","on":null}"#,
            ),
        ];

        for json in records {
            assert_eq!(rewrite(&json), json);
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
                r#","kind":"reply"}],"by":null,"lists_all":false"#,
            ),
        );

        let written = json(
            "contaminated",
            concat!(
                r#","session":"local_1","reason":"refusal","state":"cleared""#,
                r#","evidence":[{"message":"m","time":"t","transcript":"t-1"}]"#,
            ),
        );

        assert_eq!(rewrite(&record), written);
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

        assert_eq!(record.unwrap().to_json().as_str(), written);
    }

    #[test]
    fn read_takes_the_last_of_a_repeated_field() {
        let record = read(&json("summary", r#","a":1,"b":2,"a":3,"topic":"other""#)).unwrap();

        assert_eq!(record.topic.as_str(), "other");
        assert!(record.to_json().as_str().ends_with(r#","a":3,"b":2}"#));
    }

    #[test]
    fn to_json_writes_null_for_what_json_doesnt_have() {
        let stop = r#"{"message":"m","time":"t","transcript":"t","a":NaN}"#;
        let mark = r#","session":"s","reason":"refusal","state":"cleared""#;
        let record = json(
            "contaminated",
            &format!(r#"{mark},"evidence":[{stop}],"b":[1e400]"#),
        );
        let written = record.replace("NaN", "null").replace("1e400", "null");

        assert_eq!(rewrite(&record), written);
    }

    #[test]
    fn read_new_gives_a_subject_and_a_time_to_a_record_without() {
        let beta = Subject::parse("beta").unwrap();
        let alpha = Subject::parse("alpha").unwrap();
        let now = Moment::parse("2026-12-24T00:00:00Z").unwrap();
        let bare = format!(r#"{{"type":"decision",{COMMON}}}"#);
        let own = json("decision", "");

        let given = Record::read_new(&bare, Some(&beta), now).unwrap();
        let kept = Record::read_new(&own, Some(&alpha), now).unwrap();

        assert_eq!((given.subject, given.time), (beta, now));
        assert_eq!(kept.subject, alpha);
        assert_eq!(kept.time.to_string(), "2026-12-01T12:00:00Z");
        assert_eq!(
            Record::read_new(&bare, None, now).unwrap_err().field,
            "subject"
        );
        assert!(read(&bare).is_err());
    }

    #[test]
    fn read_new_refuses_another_subjects_record() {
        let beta = Subject::parse("beta").unwrap();
        let own = json("decision", "");

        let invalid = Record::read_new(&own, Some(&beta), Moment::now()).unwrap_err();

        assert_eq!(invalid.field, "subject");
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
            ("decision ", String::new(), "type"),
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
            (
                "contaminated",
                format!(r#"{mark},"lists_all":"yes""#),
                "lists_all",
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
                "decision",
                r#","enforce_from":"soon""#.to_owned(),
                "enforce_from",
            ),
        ];

        for (kind, more, field) in cases {
            assert_eq!(wrong_field(&json(kind, &more)), field, "{kind}{more}");
        }
    }

    /// The Python writes either with a record of any type, if it's given one.
    #[test]
    fn read_keeps_another_types_enforce_from_and_lists_all() {
        let on = r#","enforce_from":"2026-12-02T00:00:00Z","lists_all":7,"other":1"#;
        let ask = json("needs_user", &format!(r#","action":"Merge it"{on}"#));

        assert_eq!(rewrite(&ask), ask);
    }

    #[test]
    fn read_new_takes_no_more_nesting_than_the_python() {
        let (open, close) = (r#"{"a":["#.repeat(127), "]}".repeat(127));
        let nested =
            |inner: &str| json("decision", &format!(r#","newer":{open}"]",{inner}{close}"#));

        let deepest = nested("1");
        let deeper = nested("{}");

        let read_new = |json: &str| Record::read_new(json, None, Moment::now());

        assert!(read_new(&deepest).is_ok());
        assert_eq!(
            read_new(&deeper).unwrap_err().to_string(),
            "record: is nested more than 255 deep"
        );
        assert!(read(&deeper).is_ok());
    }

    #[test]
    fn read_stored_tells_what_cant_be_read() {
        for line in ["", "[]", "{", "null"] {
            assert_eq!(read(line), Err(UnreadableRecord::Line), "{line:?}");
        }

        // A session's ID that's cut inside a character, which would name another session.
        let (start, end) = (br#"{"type":"contaminated","session":"local_"#, br#""}"#);
        let cut = [&start[..], b"\xe9", end].concat();

        assert_eq!(Record::read_stored(&cut), Err(UnreadableRecord::Line));

        for kind in ["contaminated", "flagged"] {
            assert!(
                matches!(read(&json(kind, "")), Err(UnreadableRecord::Nameless(_))),
                "{kind}"
            );
        }

        assert!(matches!(
            read(&json("holding", "")),
            Err(UnreadableRecord::Holding(_))
        ));

        for other in ["{}", &json("risk", ""), &json("decision", r#","by":"Ada""#)] {
            assert!(
                matches!(read(other), Err(UnreadableRecord::Other(_))),
                "{other}"
            );
        }
    }

    #[test]
    fn read_stored_keeps_what_can_be_read_of_a_mark() {
        let known = |known: &str| Text::parse(known).unwrap();

        let of_evidence = |message: &str, time: &str, transcript: &str| Evidence {
            message: known(message),
            time: known(time),
            transcript: known(transcript),
            kind: Slug::UNKNOWN,
            extra: Extra::default(),
        };

        let some = legible(concat!(
            r#","session":" local_1 ","reason":"leak","state":"cleared","by":"Ada\nEve""#,
            r#","evidence":[{"message":"m-1","time":"2026-12-01T09:00:00Z","transcript":"t-1""#,
            r#","kind":"Newer"},{"message":" ","time":7,"transcript":"t-1"},8]"#,
        ));
        let least = legible(r#","session":"local_1","reason":7,"state":"?","evidence":7"#);

        assert_eq!(
            some,
            Some(LegibleMark {
                time: time::parse("2026-12-01T12:00:00Z"),
                mark: Mark {
                    session: known("local_1"),
                    reason: Slug::parse("leak").unwrap(),
                    state: State::Contaminated,
                    evidence: vec![
                        of_evidence("m-1", "2026-12-01T09:00:00Z", "t-1"),
                        of_evidence("unknown", "unknown", "t-1"),
                        of_evidence("unknown", "unknown", "unknown"),
                    ],
                    by: None,
                    lists_all: false,
                },
                audience: Text::parse("team").unwrap(),
            })
        );
        assert_eq!(least.as_ref().unwrap().mark.reason, Slug::REFUSAL);
        assert_eq!(least.unwrap().mark.evidence, []);
        assert_eq!(legible(r#","session":" ""#), None);
    }

    /// As with the time of any record that a store has.
    #[test]
    fn read_stored_takes_a_broken_marks_time_without_an_offset_for_utc() {
        let broken = json("contaminated", r#","session":"local_1""#).replace("00Z", "00");

        let time = match read(&broken) {
            Err(UnreadableRecord::Mark { legible, .. }) => legible.time,
            _ => None,
        };

        assert_eq!(time.unwrap(), time::parse("2026-12-01T12:00:00Z").unwrap());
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

            let mark = format!(r#","session":"local_1","reason":"refusal","state":"{new}""#);
            let current = json(
                "contaminated",
                &format!(r#"{mark},"evidence":[{stop}],"by":"Ada""#),
            )
            .replace(r#""release""#, r#""contaminated_refusal_local_1""#);

            assert_eq!(rewrite(&flagged), current);

            // A new one has to say its reason.
            assert!(Record::read_new(&flagged, None, Moment::now()).is_err());

            // What's wrong with it stays wrong.
            assert!(read(&flagged.replace(r#""Ada""#, "NaN")).is_err());
        }
    }

    #[test]
    fn happened_is_when_what_its_about_did() {
        let news = read(&json("summary", "")).unwrap();
        let just_now = read(&json("summary", r#","as_of":"2026-12-01T12:00:00Z""#)).unwrap();
        let old = read(&json("summary", r#","as_of":"2026-11-30T08:00:00Z""#)).unwrap();

        assert_eq!(news.happened(), news.time);
        assert_eq!(just_now.happened(), news.time);
        assert_eq!(old.happened().to_string(), "2026-11-30T08:00:00Z");
    }
}
