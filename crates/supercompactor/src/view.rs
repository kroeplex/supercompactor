//! What may be shown of a subject's log. Nothing may be that was read from a session while it
//! was held, and that doesn't change once it's cleared.
//!
//! What can't be read counts as what hides more.

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::DateTime;
use chrono::Utc;

use crate::holding::Setting;
use crate::id::Id;
use crate::json::Object;
use crate::log::Log;
use crate::log::LogLine;
use crate::log::UnreadableLog;
use crate::marks::Marks;
use crate::name::Slug;
use crate::name::Subject;
use crate::record::Extra;
use crate::record::Kind;
use crate::record::LegibleMark;
use crate::record::Record;
use crate::record::State;
use crate::record::Text;
use crate::record::UnreadableRecord;
use crate::session::Records;
use crate::session::SessionError;
use crate::time;
use crate::time::Moment;

/// The text of a mark whose record can't be read.
const UNREADABLE: &str = "This mark can't be read. It may be from a newer version of \
                          supercompactor. It stands until a person clears it.";

/// Where a line's record says that it was read from.
struct Origin {
    /// The line's number among those of the log.
    index: usize,

    transcript: Text,
    session: Option<Text>,

    /// When the record was written, if that can be read.
    written: Option<DateTime<Utc>>,
}

impl Origin {
    /// Where the line at `index` was read from, if its record says so, even one that isn't valid.
    fn of(index: usize, line: &LogLine) -> Option<Self> {
        let record = Object::parse(&line.text)?;
        let source = record.get("source")?.object()?;
        let text = |name| Text::parse(&source.get(name)?.text()?);

        Some(Self {
            index,
            transcript: text("transcript")?,
            session: text("session"),
            written: record
                .get("time")
                .and_then(|time| time::parse(&time.text()?)),
        })
    }
}

/// The IDs of a session's transcripts, as the app's records of it on this computer have them.
fn recorded(sessions: &Records, session: &Text) -> Result<Vec<Text>, SessionError> {
    // The app never made one with a name that isn't an ID.
    let records = match Id::parse(session.as_str()) {
        Ok(id) => sessions.all(&id)?,
        Err(_) => Vec::new(),
    };

    Ok(records
        .iter()
        .flat_map(|record| record.transcript_ids())
        .filter_map(|id| Text::parse(id.as_str()))
        .collect())
}

/// Which of `origins`' lines were read from `session` while it was held. That goes by the
/// transcript, as two sessions can have one in common.
fn hidden(
    session: &Text,
    origins: &[Origin],
    marks: &Marks<'_>,
    sessions: &Records,
) -> Result<Vec<usize>, SessionError> {
    let holds = marks.holds(session);
    let over_a_hold: Vec<&Origin> = origins
        .iter()
        .filter(|origin| {
            let written = origin.written;

            written.is_some_and(|time| holds.iter().any(|hold| hold.covers(time)))
        })
        .collect();

    let named = origins
        .iter()
        .filter(|origin| origin.session.as_ref() == Some(session))
        .map(|origin| &origin.transcript);

    let mut transcripts: BTreeSet<Text> =
        marks.transcripts(session).chain(named).cloned().collect();

    let is_known = |origin: &&Origin| transcripts.contains(&origin.transcript);

    // If the app's records can't be read, that only matters where they could tell something.
    if !over_a_hold.iter().all(is_known) {
        let recorded = recorded(sessions, session)?;

        // Without one, as on a computer that the session never ran on, any transcript could be its
        // own that no line says is another session's.
        if recorded.is_empty() {
            let of_others: BTreeSet<&Text> = origins
                .iter()
                .filter(|origin| origin.session.is_some())
                .map(|origin| &origin.transcript)
                .collect();

            let others = over_a_hold
                .iter()
                .map(|origin| &origin.transcript)
                .filter(|transcript| !of_others.contains(transcript));

            transcripts.extend(others.cloned());
        }

        transcripts.extend(recorded);
    }

    Ok(over_a_hold
        .into_iter()
        .filter(|origin| transcripts.contains(&origin.transcript))
        .map(|origin| origin.index)
        .collect())
}

/// When a line's record was written, if that can be read.
fn written(line: &LogLine) -> Option<Moment> {
    match &line.record {
        Ok(record) => Some(record.time),
        Err(UnreadableRecord::Mark { legible, .. }) => legible.time.and_then(Moment::new),
        Err(_) => None,
    }
}

/// Whether a line's record is a mark's, even one that can't be read.
fn is_mark(line: &LogLine) -> bool {
    match &line.record {
        Ok(record) => matches!(record.kind, Kind::Contaminated(_)),
        Err(error) => matches!(error, UnreadableRecord::Mark { .. }),
    }
}

/// The title of a mark for this reason.
fn title(reason: &Slug) -> Text {
    let title = if *reason == Slug::REFUSAL {
        "Stopped by the model's safeguards"
    } else {
        reason.as_str()
    };

    Text::parse(title).unwrap_or_else(Text::unknown)
}

/// The record that's shown in place of the mark's on `line`, which can't be read. If that goes
/// for its time too, it's from `latest`.
fn stand_in(subject: &Subject, line: &LogLine, legible: &LegibleMark, latest: Moment) -> Record {
    let LegibleMark { time, mark } = legible;

    let audience =
        Object::parse(&line.text).and_then(|record| Text::parse(&record.get("audience")?.text()?));

    Record {
        time: time.and_then(Moment::new).unwrap_or(latest),
        subject: subject.clone(),
        kind: Kind::Contaminated(mark.clone()),
        topic: Slug::of_marks(mark.session.as_str(), &mark.reason),
        title: title(&mark.reason),
        text: Text::parse(UNREADABLE).unwrap_or_else(Text::unknown),
        audience: audience.unwrap_or_else(Text::unknown),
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

/// Why there's no telling what may be shown.
#[derive(Debug, thiserror::Error)]
pub enum UnreadableView {
    /// What's missing could be a mark.
    #[error(transparent)]
    Log(#[from] Arc<UnreadableLog>),

    /// The app's record of a held session could name a transcript that something was read from.
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// What may be shown of a subject's log.
#[derive(Debug)]
pub struct View {
    pub subject: Subject,

    /// The records, in the log's order. In place of a mark's that can't be read, there's one that
    /// says so. Some are only for supercompactor to go by, and are left out: that holding was
    /// switched on, and what's on a mark but doesn't have the state that the mark is in, such as
    /// a clear that missed a stop.
    pub records: Vec<Record>,

    /// How many more there are that can't be read.
    pub skipped: usize,
}

impl View {
    /// Takes in a line that may be shown, where these marks were cleared. The line before it is
    /// from `latest`.
    fn add(&mut self, line: &LogLine, cleared: &BTreeSet<&(Text, Slug)>, latest: Moment) {
        let record = match &line.record {
            Ok(record) => Some(record.clone()),

            Err(UnreadableRecord::Mark { legible, .. }) => {
                Some(stand_in(&self.subject, line, legible, latest))
            }

            Err(UnreadableRecord::Holding(_)) => None,

            Err(
                UnreadableRecord::Line | UnreadableRecord::Nameless(_) | UnreadableRecord::Other(_),
            ) => {
                self.skipped += 1;

                None
            }
        };

        self.records
            .extend(record.filter(|record| match &record.kind {
                Kind::Contaminated(mark) => {
                    let is_cleared = cleared.contains(&(mark.session.clone(), mark.reason.clone()));

                    is_cleared == (mark.state == State::Cleared)
                }

                Kind::Holding { .. } => false,
                _ => true,
            }));
    }

    /// What may be shown of `subject`'s `log`, on a machine with this setting and these sessions.
    pub fn new(
        subject: Subject,
        log: &Log,
        setting: &Setting,
        sessions: &Records,
    ) -> Result<Self, UnreadableView> {
        let lines = log.whole()?;
        let marks = Marks::new(log, setting);

        let origins: Vec<Origin> = lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| Origin::of(index, line))
            .collect();

        let mut hidden = BTreeSet::new();

        for session in marks.sessions() {
            hidden.extend(self::hidden(session, &origins, &marks, sessions)?);
        }

        let mut view = Self {
            subject,
            records: Vec::new(),
            skipped: 0,
        };

        let cleared = marks.cleared();
        let mut latest = Moment::EPOCH;

        for (index, line) in lines.iter().enumerate() {
            // A mark says nothing of what was read, and its session has to show as held.
            if is_mark(line) || !hidden.contains(&index) {
                view.add(line, &cleared, latest);
            }

            latest = written(line).unwrap_or(latest);
        }

        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::log::OfBranch;
    use crate::testing;

    /// A record's JSON at this time on the first day, with the rest of its fields.
    fn record(time: &str, kind: &str, topic: &str, more: &str) -> String {
        format!(
            r#"{{"time":"2026-12-01T{time}:00Z","subject":"alpha","type":"{kind}","topic":"{topic}","title":"Notes","text":"Took notes.","audience":"team"{more}}}"#
        )
    }

    /// The JSON of a summary that was read from a transcript, and names its session if it's given
    /// one.
    fn summary(time: &str, topic: &str, transcript: &str, session: Option<&str>) -> String {
        let session =
            session.map_or_else(String::new, |session| format!(r#","session":"{session}""#));
        let source = format!(r#","source":{{"transcript":"{transcript}"{session}}}"#);

        record(time, "summary", topic, &source)
    }

    /// The JSON of a mark on a session for replies that were stopped in `t-1`, each at a time.
    fn mark(time: &str, session: &str, state: &str, stops: &[&str]) -> String {
        let evidence: Vec<String> = stops
            .iter()
            .map(|stop| {
                format!(
                    r#"{{"message":"m-{stop}","time":"2026-12-01T{stop}:00Z","transcript":"t-1"}}"#
                )
            })
            .collect();

        let more = format!(
            r#","session":"{session}","reason":"refusal","state":"{state}","evidence":[{}]"#,
            evidence.join(",")
        );

        record(
            time,
            "contaminated",
            &format!("contaminated_refusal_{session}"),
            &more,
        )
    }

    /// The log that has these lines.
    fn log(lines: &[String]) -> Log {
        Log::new(vec![OfBranch {
            name: "the log".into(),
            contents: Ok(lines.join("\n").into_bytes()),
        }])
    }

    /// What may be shown of these lines on a machine with these sessions, with holding switched on
    /// before all of them.
    fn view(lines: &[String], sessions: &tempfile::TempDir) -> Result<View, UnreadableView> {
        let setting = Ok(Some(DateTime::UNIX_EPOCH));
        let sessions = Records::Directory(sessions.path().to_path_buf());

        View::new(
            Subject::parse("alpha").unwrap(),
            &log(lines),
            &setting,
            &sessions,
        )
    }

    /// The topics of the records that may be shown of these lines on a machine without sessions.
    fn shown(lines: &[String]) -> Vec<String> {
        topics(&view(lines, &tempfile::tempdir().unwrap()).unwrap())
    }

    fn topics(view: &View) -> Vec<String> {
        view.records
            .iter()
            .map(|record| record.topic.to_string())
            .collect()
    }

    /// Writes an app's record of `local_1`, in a directory for this account.
    fn write_session(sessions: &tempfile::TempDir, account: &str, json: &str) {
        testing::write(
            &sessions.path().join(account).join("workspace/local_1.json"),
            json,
        );
    }

    #[test]
    fn new_hides_what_was_read_from_a_session_while_it_was_held() {
        let of = |time, topic| summary(time, topic, "t-1", Some("local_1"));
        let marked = "contaminated_refusal_local_1";

        let lines = [
            of("10:59", "before"),
            of("11:00", "an_hour_before_the_stop"),
            mark("12:01", "local_1", "contaminated", &["12:00"]),
            of("13:00", "during"),
            summary("13:00", "elsewhere", "t-2", Some("local_2")),
            record("13:00", "decision", "not_read_from_any", ""),
            mark("14:00", "local_1", "cleared", &["12:00"]),
            of("14:00", "after"),
        ];

        assert_eq!(
            shown(&lines[..6]),
            ["before", marked, "elsewhere", "not_read_from_any"]
        );
        assert_eq!(
            shown(&lines),
            ["before", "elsewhere", "not_read_from_any", marked, "after"]
        );

        let setting = Ok(None);
        let sessions = Records::Directory("nowhere".into());
        let subject = Subject::parse("alpha").unwrap();
        let never_held = View::new(subject, &log(&lines), &setting, &sessions).unwrap();

        assert!(topics(&never_held).contains(&"during".to_owned()));
    }

    #[test]
    fn new_hides_what_any_transcript_of_a_held_session_gave() {
        let sessions = tempfile::tempdir().unwrap();

        // The app has two records of it, as when it was open in two copies of the app.
        write_session(
            &sessions,
            "one",
            r#"{"sessionId":"local_1","cliSessionId":"t-3","priorCliSessionIds":["t-4"]}"#,
        );
        write_session(
            &sessions,
            "two",
            r#"{"sessionId":"local_1","cliSessionId":"t-5","lastActivityAt":7}"#,
        );

        let lines = [
            mark("12:01", "local_1", "contaminated", &["12:00"]),
            summary("12:30", "of_the_stop", "t-1", None),
            summary("12:30", "of_a_fork", "t-1", Some("local_2")),
            summary("10:00", "named_earlier", "t-2", Some("local_1")),
            summary("12:30", "of_the_same", "t-2", None),
            summary("12:30", "current", "t-3", None),
            summary("12:30", "prior", "t-4", None),
            summary("12:30", "of_the_other_record", "t-5", None),
            summary("12:30", "elsewhere", "t-6", Some("local_2")),
        ];

        assert_eq!(
            topics(&view(&lines, &sessions).unwrap()),
            ["contaminated_refusal_local_1", "named_earlier", "elsewhere"]
        );
    }

    /// As when a clear, or a record from another machine, lacks a stop.
    #[test]
    fn new_hides_what_any_record_of_a_mark_names() {
        let sessions = tempfile::tempdir().unwrap();
        write_session(
            &sessions,
            "one",
            r#"{"sessionId":"local_1","cliSessionId":"t-9"}"#,
        );

        let lines = [
            mark("12:01", "local_1", "contaminated", &["12:00"]).replace("t-1", "t-2"),
            mark("14:00", "local_1", "cleared", &["12:10"]).replace("t-1", "t-3"),
            mark("14:10", "local_1", "contaminated", &["12:20"]),
            summary("12:30", "of_the_first", "t-2", None),
            summary("12:30", "of_the_clear", "t-3", None),
            summary("12:30", "of_the_last", "t-1", None),
            summary("12:30", "elsewhere", "t-4", None),
        ];

        let marked = "contaminated_refusal_local_1";

        assert_eq!(
            topics(&view(&lines, &sessions).unwrap()),
            [marked, marked, "elsewhere"]
        );
    }

    /// The app has no record of a session on a computer that it never ran on.
    #[test]
    fn new_hides_what_could_be_a_held_sessions_if_the_app_has_no_record_of_it() {
        let lines = [
            mark("12:01", "local_1", "contaminated", &["12:00"]),
            summary("10:59", "before", "t-2", None),
            summary("12:30", "of_any", "t-2", None),
            summary("10:00", "named_earlier", "t-3", Some("local_2")),
            summary("12:30", "of_another", "t-3", None),
            record("12:30", "decision", "not_read_from_any", ""),
        ];

        assert_eq!(
            shown(&lines),
            [
                "contaminated_refusal_local_1",
                "before",
                "named_earlier",
                "of_another",
                "not_read_from_any"
            ]
        );
    }

    #[test]
    fn new_shows_a_mark_whatever_its_source() {
        let source = r#""source":{"transcript":"t-1"},"reason""#;
        let marked = mark("12:01", "local_1", "contaminated", &["12:00"]);
        let marked = marked.replace(r#""reason""#, source);
        let newer = marked.replace(r#""state":"contaminated""#, r#""state":"newer""#);

        for line in [marked, newer] {
            assert_eq!(shown(&[line]), ["contaminated_refusal_local_1"]);
        }
    }

    #[test]
    fn new_keeps_a_sessions_reasons_apart() {
        let marked = mark("12:01", "local_1", "contaminated", &["12:00"]);

        let lines = [
            marked.clone(),
            marked.replace("refusal", "leak"),
            mark("14:00", "local_1", "cleared", &["12:00"]),
        ];

        assert_eq!(
            shown(&lines),
            ["contaminated_leak_local_1", "contaminated_refusal_local_1"]
        );
    }

    #[test]
    fn new_hides_what_was_read_from_every_held_session() {
        let sessions = ["local_1", "local_2"];
        let marks = sessions.map(|session| mark("12:01", session, "contaminated", &["12:00"]));
        let read = sessions.map(|session| {
            let transcript = format!("t-{session}");

            summary("12:30", session, &transcript, Some(session))
        });

        assert_eq!(shown(&[marks, read].concat()).len(), 2);
    }

    #[test]
    fn new_fails_if_the_apps_record_could_tell_more() {
        let sessions = tempfile::tempdir().unwrap();
        write_session(&sessions, "one", "{");

        let marked = mark("12:01", "local_1", "contaminated", &["12:00"]);
        let known = summary("12:30", "known", "t-1", None);
        let of_another = |time| summary(time, "of_another", "t-2", None);

        let is_error = |lines: &[String]| {
            matches!(
                view(lines, &sessions),
                Err(UnreadableView::Session(SessionError::BrokenRecord { .. }))
            )
        };

        assert!(is_error(&[marked.clone(), of_another("12:30")]));
        assert!(!is_error(&[marked, known, of_another("10:30")]));
        assert!(!is_error(&[of_another("12:30")]));
    }

    #[test]
    fn new_takes_a_session_whose_name_isnt_an_id_for_none_of_this_machines() {
        let lines = [
            mark("12:01", "../1", "contaminated", &["12:00"]),
            summary("12:30", "elsewhere", "t-2", Some("local_2")),
        ];

        assert_eq!(shown(&lines)[1..], ["elsewhere"]);
    }

    #[test]
    fn new_fails_on_a_log_that_may_have_more() {
        let lines = [record("12:00", "summary", "notes", ""), "{".to_owned()];
        let failed = view(&lines, &tempfile::tempdir().unwrap()).unwrap_err();

        assert_eq!(failed.to_string(), "line 2 of the log isn't a JSON object");
    }

    #[test]
    fn new_leaves_out_what_only_supercompactor_goes_by() {
        let switched_on = record(
            "12:00",
            "holding",
            "holding",
            r#","enforce_from":"2026-12-01T00:00:00Z""#,
        );

        let lines = [
            switched_on.replace("2026-12-01T00", "soon"),
            switched_on,
            mark("12:01", "local_1", "contaminated", &["12:00"]),
            mark("13:01", "local_1", "contaminated", &["13:00"]),
            // It had only seen the second stop.
            mark("14:00", "local_1", "cleared", &["13:00"]),
            // The machine that wrote the last one hadn't seen the clear.
            mark("12:01", "local_2", "contaminated", &["12:00"]),
            mark("14:00", "local_2", "cleared", &["12:00"]),
            mark("14:01", "local_2", "looks_clean", &["12:00"]),
            // A person holds it, whatever was cleared before.
            mark("14:00", "local_3", "cleared", &["12:00"]),
            mark("15:00", "local_3", "contaminated", &["12:00"])
                .replace(r#""reason""#, r#""by":"Ada","reason""#),
            mark("15:00", "local_4", "contaminated", &[]),
        ];

        let view = view(&lines, &tempfile::tempdir().unwrap()).unwrap();

        let states: Vec<(&str, State)> = view
            .records
            .iter()
            .filter_map(|record| match &record.kind {
                Kind::Contaminated(mark) => Some((mark.session.as_str(), mark.state)),
                _ => None,
            })
            .collect();

        assert_eq!(view.skipped, 0);
        assert_eq!(view.records.len(), states.len());
        assert_eq!(
            states,
            [
                ("local_1", State::Contaminated),
                ("local_1", State::Contaminated),
                ("local_2", State::Cleared),
                ("local_3", State::Contaminated),
                ("local_4", State::Contaminated),
            ]
        );
    }

    #[test]
    fn new_says_that_a_mark_cant_be_read() {
        let broken = mark("12:01", "local_1", "newer", &["12:00"]);
        let timeless = broken.replace("2026-12-01T12:01:00Z", "soon");
        let other = broken.replace("refusal", "leak").replace(r#""team""#, "7");

        let view = view(
            &[
                timeless.clone(),
                broken,
                timeless.clone(),
                record("12:02", "summary", "notes", ""),
                timeless,
                other,
            ],
            &tempfile::tempdir().unwrap(),
        )
        .unwrap();

        let shown: Vec<(String, &str, &str, String)> = view
            .records
            .iter()
            .filter(|record| record.topic.to_string() != "notes")
            .map(|record| {
                assert_eq!(
                    record.text.as_str(),
                    "This mark can't be read. It may be from a newer version of supercompactor. \
                     It stands until a person clears it."
                );

                (
                    record.topic.to_string(),
                    record.title.as_str(),
                    record.audience.as_str(),
                    record.time.to_string(),
                )
            })
            .collect();

        let refusal = |time: &str| {
            (
                "contaminated_refusal_local_1".to_owned(),
                "Stopped by the model's safeguards",
                "team",
                time.to_owned(),
            )
        };

        assert_eq!(
            shown,
            [
                refusal("1970-01-01T00:00:00Z"),
                refusal("2026-12-01T12:01:00Z"),
                refusal("2026-12-01T12:01:00Z"),
                refusal("2026-12-01T12:02:00Z"),
                (
                    "contaminated_leak_local_1".to_owned(),
                    "leak",
                    "unknown",
                    "2026-12-01T12:01:00Z".to_owned()
                ),
            ]
        );
        assert_eq!(view.skipped, 0);
    }

    #[test]
    fn new_counts_what_else_cant_be_read() {
        let newer = |time| {
            let source = r#","source":{"transcript":"t-1"}"#;

            record(time, "newer", "notes", source)
        };

        let lines = [
            mark("12:01", "local_1", "contaminated", &["12:00"]),
            newer("10:00"),
            newer("10:00").replace("2026", "soon"),
            newer("13:00"),
        ];

        let view = view(&lines, &tempfile::tempdir().unwrap()).unwrap();

        assert_eq!(view.skipped, 2);
        assert_eq!(view.records.len(), 1);
    }
}
