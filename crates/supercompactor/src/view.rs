//! What may be shown of a subject's log. Nothing may be that was read from a session while it
//! was held, by whichever subject's mark, and that doesn't change once it's cleared.
//!
//! What can't be read counts as what hides more.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::Arc;

use crate::holding::Holding;
use crate::log::AllLogs;
use crate::log::Log;
use crate::log::LogLine;
use crate::log::UnreadableLog;
use crate::marks::Hold;
use crate::marks::Marks;
use crate::name::Slug;
use crate::name::Subject;
use crate::origin;
use crate::origin::Origin;
use crate::record::Kind;
use crate::record::LegibleMark;
use crate::record::Record;
use crate::record::State;
use crate::record::Text;
use crate::record::UnreadableRecord;
use crate::session::Records;
use crate::session::SessionError;
use crate::time::Moment;

/// The text of a mark whose record can't be read.
const UNREADABLE: &str = "This mark can't be read. It may be from a newer version of \
                          supercompactor. It stands until a person clears it.";

/// What's known of a session that was held.
#[derive(Debug)]
struct Held {
    /// Each time over which it was. They can overlap.
    holds: Vec<Hold>,

    /// The transcripts that its marks name.
    named: BTreeSet<Text>,

    /// The transcripts that the app's records of it on this computer have.
    recorded: Result<Vec<Text>, Arc<SessionError>>,
}

/// The sessions that were held, by any subject's marks.
#[derive(Debug)]
pub struct HeldSessions(BTreeMap<Text, Held>);

impl HeldSessions {
    /// Those that the marks in a store's `logs` held, on a machine with these `sessions`.
    pub fn of(
        logs: &AllLogs,
        holding: &Holding,
        sessions: &Records,
    ) -> Result<Self, Arc<UnreadableLog>> {
        let mut held: BTreeMap<Text, (Vec<Hold>, BTreeSet<Text>)> = BTreeMap::new();

        for log in logs.iter() {
            // What's missing could be a mark.
            log.whole()?;

            let marks = Marks::new(log, holding);

            for session in marks.sessions() {
                let (holds, named) = held.entry(session.clone()).or_default();

                holds.extend(marks.holds(session));
                named.extend(marks.transcripts(session).cloned());
            }
        }

        Ok(Self(
            held.into_iter()
                .filter(|(_, (holds, _))| !holds.is_empty())
                .map(|(session, (holds, named))| {
                    let recorded = origin::recorded(sessions, &session).map_err(Arc::new);

                    (
                        session,
                        Held {
                            holds,
                            named,
                            recorded,
                        },
                    )
                })
                .collect(),
        ))
    }
}

/// Which of `origins`' lines were read from `session` while it was held. That goes by the
/// transcript, as two sessions can have one in common.
fn hidden(
    session: &Text,
    held: &Held,
    origins: &[Origin],
) -> Result<Vec<usize>, Arc<SessionError>> {
    let over_a_hold: Vec<&Origin> = origins
        .iter()
        .filter(|origin| origin.is_during(&held.holds))
        .collect();

    let mut transcripts = origin::named(session, origins, held.named.iter());
    let is_known = |origin: &&Origin| transcripts.contains(&origin.transcript);

    // If the app's records can't be read, that only matters where they could tell something.
    if !over_a_hold.iter().all(is_known) {
        let recorded = held.recorded.as_ref().map_err(Arc::clone)?;

        transcripts = origin::possible(session, &held.holds, origins, held.named.iter(), recorded);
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

/// The record that's shown in place of the mark's on `line`, which can't be read. If that goes
/// for its time too, it's from `latest`.
fn stand_in(subject: &Subject, legible: &LegibleMark, latest: Moment) -> Record {
    let LegibleMark {
        time,
        mark,
        audience,
    } = legible;
    let time = time.and_then(Moment::new).unwrap_or(latest);

    Record {
        text: Text::parse(UNREADABLE).unwrap_or_else(Text::unknown),
        ..mark.to_record(subject, audience, time)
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
    Session(#[from] Arc<SessionError>),
}

/// What may be shown of a line's record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Showing {
    /// All of it.
    Stored,

    /// This one in its place, as it's a mark's that can't be read.
    Instead(Box<Record>),

    /// Nothing, as it was read from a session while that was held.
    Hidden,

    /// There's no telling, as where or when it was read can't be read, and some session was held.
    Untold,
}

/// Each line of `subject`'s `log`, and what may be shown of it if these sessions were held.
pub fn lines<'a>(
    subject: &Subject,
    log: &'a Log,
    held: &HeldSessions,
) -> Result<Vec<(&'a LogLine, Showing)>, UnreadableView> {
    let lines = log.whole()?;
    let origins = Origin::of(lines);
    let mut hidden = BTreeSet::new();

    for (session, held) in &held.0 {
        hidden.extend(self::hidden(session, held, &origins)?);
    }

    let mut latest = Moment::EPOCH;
    let mut showings = Vec::new();

    for (index, line) in lines.iter().enumerate() {
        // A mark says nothing of what was read, and its session has to show as held.
        let showing = if let Err(UnreadableRecord::Mark { legible, .. }) = &line.record {
            Showing::Instead(Box::new(stand_in(subject, legible, latest)))
        } else if is_mark(line) {
            Showing::Stored
        } else if hidden.contains(&index) {
            Showing::Hidden
        } else if !held.0.is_empty() && origin::is_unclear(line) {
            Showing::Untold
        } else {
            Showing::Stored
        };

        showings.push((line, showing));
        latest = written(line).unwrap_or(latest);
    }

    Ok(showings)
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
    /// Takes in what may be shown of a line, where these marks were cleared.
    fn add(&mut self, line: &LogLine, showing: Showing, cleared: &BTreeSet<&(Text, Slug)>) {
        let record = match (showing, &line.record) {
            (Showing::Instead(record), _) => Some(*record),
            (Showing::Stored | Showing::Untold, Ok(record)) => Some(record.clone()),

            (
                Showing::Stored | Showing::Untold,
                Err(
                    UnreadableRecord::Line
                    | UnreadableRecord::Nameless(_)
                    | UnreadableRecord::Other(_),
                ),
            ) => {
                self.skipped += 1;

                None
            }

            (
                Showing::Stored | Showing::Untold,
                Err(UnreadableRecord::Mark { .. } | UnreadableRecord::Holding(_)),
            )
            | (Showing::Hidden, _) => None,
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

    /// What may be shown of `subject`'s `log` if these sessions were held.
    pub fn new(subject: Subject, log: &Log, held: &HeldSessions) -> Result<Self, UnreadableView> {
        let lines = lines(&subject, log, held)?;

        // Whether a mark was cleared is the same since whenever sessions are held.
        let marks = Marks::new(log, &Holding::NEVER);
        let cleared = marks.cleared();

        let mut view = Self {
            subject,
            records: Vec::new(),
            skipped: 0,
        };

        for (line, showing) in lines {
            view.add(line, showing, &cleared);
        }

        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;

    use chrono::DateTime;
    use chrono::Utc;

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

    fn alpha() -> Subject {
        Subject::parse("alpha").unwrap()
    }

    /// The logs of a store in which `alpha`'s has the first of these lines, and `beta`'s the
    /// others.
    fn logs(of_alpha: &[String], of_beta: &[String]) -> AllLogs {
        let log = |lines: &[String]| {
            Log::new(vec![OfBranch {
                name: "the log".into(),
                contents: Ok(lines.join("\n").into_bytes()),
            }])
        };
        let beta = Subject::parse("beta").unwrap();

        AllLogs::new(BTreeMap::from([
            (alpha(), log(of_alpha)),
            (beta, log(of_beta)),
        ]))
    }

    /// What may be shown of `alpha`'s log on a machine with these sessions, with holding switched
    /// on before all of its lines.
    fn view_among(logs: &AllLogs, sessions: &tempfile::TempDir) -> Result<View, UnreadableView> {
        let holding = testing::holding(Some(DateTime::UNIX_EPOCH));
        let sessions = Records::Directory(sessions.path().to_path_buf());
        let held = HeldSessions::of(logs, &holding, &sessions)?;

        View::new(alpha(), &logs.log(&alpha()), &held)
    }

    /// The same if its log has these lines, and no other has any.
    fn view(lines: &[String], sessions: &tempfile::TempDir) -> Result<View, UnreadableView> {
        view_among(&logs(lines, &[]), sessions)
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

        let sessions = Records::Directory("nowhere".into());
        let logs = logs(&lines, &[]);
        let held = HeldSessions::of(&logs, &Holding::NEVER, &sessions).unwrap();
        let view = View::new(alpha(), &logs.log(&alpha()), &held).unwrap();

        assert!(topics(&view).contains(&"during".to_owned()));
    }

    /// As when a session was another subject's before, or is followed by two.
    #[test]
    fn new_hides_what_was_read_while_another_subjects_mark_held_the_session() {
        let of = |time, topic| summary(time, topic, "t-9", Some("local_1"));

        let of_alpha = [
            of("10:59", "before"),
            of("13:00", "during"),
            summary("13:00", "of_a_transcript_that_it_names", "t-1", None),
            summary("13:00", "elsewhere", "t-2", Some("local_2")),
            of("15:00", "after"),
        ];
        let of_beta = [
            mark("12:01", "local_1", "contaminated", &["12:00"]),
            mark("14:00", "local_1", "cleared", &["12:00"]),
        ];

        let sessions = tempfile::tempdir().unwrap();
        let view = view_among(&logs(&of_alpha, &of_beta), &sessions).unwrap();

        assert_eq!(topics(&view), ["before", "elsewhere", "after"]);
    }

    #[test]
    fn new_hides_what_was_read_until_every_subjects_mark_was_cleared() {
        let marked = || mark("12:01", "local_1", "contaminated", &["12:00"]);
        let cleared_at = |time| mark(time, "local_1", "cleared", &["12:00"]);
        let of = |time, topic| summary(time, topic, "t-1", Some("local_1"));

        for (own, other) in [("14:00", "15:00"), ("15:00", "14:00")] {
            let of_alpha = [
                marked(),
                cleared_at(own),
                of("14:30", "between_the_clears"),
                of("15:30", "after"),
            ];
            let of_beta = [marked(), cleared_at(other)];

            let sessions = tempfile::tempdir().unwrap();
            let view = view_among(&logs(&of_alpha, &of_beta), &sessions).unwrap();

            assert_eq!(
                topics(&view),
                ["contaminated_refusal_local_1", "after"],
                "{own}"
            );
        }
    }

    #[test]
    fn new_hides_what_was_read_from_a_transcript_that_any_subjects_mark_names() {
        let marked = mark("12:01", "local_1", "contaminated", &["12:00"]);
        let of_alpha = [
            marked.clone(),
            summary("12:30", "of_its_own", "t-1", None),
            summary("12:30", "of_the_other", "t-2", None),
            summary("12:30", "of_neither", "t-3", None),
        ];
        let of_beta = [marked.replace("t-1", "t-2")];

        // As the app knows the session, one that nothing names isn't of it.
        let sessions = tempfile::tempdir().unwrap();
        write_session(
            &sessions,
            "one",
            r#"{"sessionId":"local_1","cliSessionId":"t-4"}"#,
        );

        let view = view_among(&logs(&of_alpha, &of_beta), &sessions).unwrap();

        assert_eq!(
            topics(&view),
            ["contaminated_refusal_local_1", "of_neither"]
        );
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

        let is_error = |lines: &[String]| match view(lines, &sessions) {
            Err(UnreadableView::Session(error)) => {
                matches!(*error, SessionError::BrokenRecord { .. })
            }
            _ => false,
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

        assert_eq!(
            failed.to_string(),
            "line 2 of the log on main isn't a JSON object"
        );
    }

    /// What's missing could be a mark on a session that this subject's records were read from.
    #[test]
    fn of_fails_on_any_log_that_may_have_more() {
        let logs = logs(&[], &["{".to_owned()]);
        let sessions = Records::Directory("nowhere".into());
        let failed = HeldSessions::of(&logs, &Holding::NEVER, &sessions).unwrap_err();

        assert_eq!(
            failed.to_string(),
            "line 1 of the log on main isn't a JSON object"
        );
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

    /// What may be shown of the last of these lines on a machine with these sessions, with holding
    /// switched on then.
    fn showing_on(
        sessions: &Path,
        switched_on: Option<DateTime<Utc>>,
        lines: &[String],
    ) -> Showing {
        let logs = logs(lines, &[]);
        let holding = testing::holding(switched_on);
        let sessions = Records::Directory(sessions.to_path_buf());
        let held = HeldSessions::of(&logs, &holding, &sessions).unwrap();
        let log = logs.log(&alpha());
        let mut lines = self::lines(&alpha(), &log, &held).unwrap();

        lines.pop().unwrap().1
    }

    /// The same on a machine without sessions, with holding switched on before all of them.
    fn showing(lines: &[String]) -> Showing {
        showing_on(Path::new("nowhere"), Some(DateTime::UNIX_EPOCH), lines)
    }

    #[test]
    fn lines_cant_tell_of_a_record_that_isnt_clear_on_where_it_was_read() {
        let held = mark("12:01", "local_1", "contaminated", &["12:00"]);
        let good = summary("13:00", "notes", "t-1", Some("local_1"));

        assert_eq!(showing(&[held.clone(), good.clone()]), Showing::Hidden);

        for (part, other) in [
            (r#""time":"2026-12-01T13:00:00Z""#, r#""time":"at 13:00""#),
            (r#""time":"2026-12-01T13:00:00Z","#, ""),
            (
                r#"{"transcript":"t-1","session":"local_1"}"#,
                r#"[{"transcript":"t-1","session":"local_1"}]"#,
            ),
            (r#""transcript":"t-1","#, ""),
        ] {
            let unclear = good.replace(part, other);

            assert_ne!(unclear, good);
            assert_eq!(
                showing(&[held.clone(), unclear.clone()]),
                Showing::Untold,
                "{unclear}"
            );

            // Nothing that was held, nothing to hide.
            let marked = [held.clone(), unclear.clone()];

            assert_eq!(showing(&marked[1..]), Showing::Stored, "{unclear}");
            assert_eq!(
                showing_on(Path::new("nowhere"), None, &marked),
                Showing::Stored,
                "{unclear}"
            );
        }

        for clear in [
            record("13:00", "summary", "notes", r#","source":null"#),
            record("13:00", "newer", "notes", "").replace("2026", "soon"),
            summary("10:00", "notes", "t-1", None).replace("\"}}", "\",\"session\":null}}"),
        ] {
            assert_eq!(
                showing(&[held.clone(), clear.clone()]),
                Showing::Stored,
                "{clear}"
            );
        }
    }

    #[test]
    fn lines_cant_tell_of_a_record_whose_session_cant_be_read() {
        let sessions = tempfile::tempdir().unwrap();
        write_session(
            &sessions,
            "account",
            r#"{"sessionId":"local_1","cliSessionId":"t-1"}"#,
        );

        let held = mark("12:01", "local_1", "contaminated", &["12:00"]);
        let last = |session: &str| {
            let source = format!(r#","source":{{"transcript":"t-2","session":{session}}}"#);
            let lines = [held.clone(), record("13:00", "summary", "notes", &source)];

            showing_on(sessions.path(), Some(DateTime::UNIX_EPOCH), &lines)
        };

        // It's from a transcript that isn't one of the held session's.
        assert_eq!(last("null"), Showing::Stored);
        assert_eq!(last(r#""local_2""#), Showing::Stored);
        assert_eq!(last(r#"["local_1"]"#), Showing::Untold);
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
