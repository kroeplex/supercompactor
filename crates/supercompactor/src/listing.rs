//! The marks in a subject's log, as they're listed for programs that leave a held session alone,
//! and for a person.

use std::collections::BTreeSet;

use chrono::DateTime;
use chrono::TimeDelta;
use chrono::Utc;

use crate::holding::Holding;
use crate::json::Builder;
use crate::json::Json;
use crate::log::Log;
use crate::marks::Hold;
use crate::marks::Marks;
use crate::marks::Overview;
use crate::marks::Step;
use crate::name::Subject;
use crate::origin::Origins;
use crate::record::Evidence;
use crate::record::Mark;
use crate::record::State;
use crate::record::Text;
use crate::session::Records;
use crate::session::SessionError;
use crate::time::Moment;

/// What a mark's fields and states are called.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Names {
    Current,

    /// As they were before marks had reasons, for programs from then.
    Early,
}

impl Names {
    fn state(self, state: State) -> &'static str {
        match (self, state) {
            (Self::Early, State::Contaminated) => "flagged",
            _ => state.name(),
        }
    }
}

/// This time, to the second.
fn second(time: DateTime<Utc>) -> Option<Json> {
    Moment::new(time).map(|moment| Json::text(&moment.to_string()))
}

/// A hold, whose end is the first second that's after it. A start before the year 1 is listed as
/// one that isn't known.
fn hold(hold: &Hold) -> Json {
    let end = hold
        .end
        .and_then(|end| second(end + TimeDelta::seconds(1) - TimeDelta::microseconds(1)));

    let start = Moment::new(hold.start).unwrap_or(Moment::EPOCH);

    let mut json = Builder::default();
    json.text("start", &start.to_string());
    json.add("end", &end.unwrap_or_else(Json::null));

    json.finish()
}

fn step(step: &Step, names: Names) -> Json {
    let Step { time, state, by } = step;
    let by = by.as_ref().map(|by| Json::text(by.as_str()));

    let mut json = Builder::default();
    json.add("time", &second(*time).unwrap_or_else(Json::null));
    json.text("state", names.state(*state));
    json.add("by", &by.unwrap_or_else(Json::null));

    json.finish()
}

/// A mark as it's listed.
#[derive(Clone, Debug)]
pub struct ListedMark {
    pub overview: Overview,

    /// The transcripts that are the session's, or could be. What was recorded from one over a hold
    /// is to stay out of view.
    pub transcripts: BTreeSet<Text>,

    /// The subject whose log has it, if that's another one than it's listed for.
    pub other: Option<Subject>,
}

impl ListedMark {
    /// Adds the mark's fields to `json`.
    pub fn add_to(&self, json: &mut Builder, names: Names) {
        let Overview {
            session,
            reason,
            state,
            is_held,
            is_unreadable,
            evidence,
            since,
            digest,
            holds,
            history,
        } = &self.overview;

        let times = self.overview.times();
        let time =
            |time: Option<&&Text>| time.map_or_else(Json::null, |time| Json::text(time.as_str()));
        let transcripts = self.transcripts.iter().map(|id| Json::text(id.as_str()));

        json.text("state", names.state(*state));
        json.text("session", session.as_str());
        json.add("first", &time(times.first()));
        json.add("last", &time(times.last()));
        json.add("count", &Json::number(self.overview.noticed().count()));
        json.add("since", &second(*since).unwrap_or_else(Json::null));
        json.add("held", &Json::boolean(*is_held));
        json.add("transcripts", &Json::array(transcripts));
        json.add("holds", &Json::array(holds.iter().map(hold)));
        json.add(
            "history",
            &Json::array(history.iter().map(|entry| step(entry, names))),
        );

        if names == Names::Current {
            json.text("reason", reason.as_str());
            json.text("label", Mark::label(reason));
            json.add(
                "evidence",
                &Json::array(evidence.iter().map(Evidence::to_json)),
            );
            json.add("unreadable", &Json::boolean(*is_unreadable));
            json.text("digest", digest);
        }
    }

    /// The mark as JSON, which says whose it is if it's listed for a subject.
    pub fn to_json(&self, subject: Option<&Subject>, names: Names) -> Json {
        let mut json = Builder::default();

        if let Some(subject) = self.other.as_ref().or(subject) {
            json.text("subject", subject.as_str());
        }

        self.add_to(&mut json, names);

        json.finish()
    }

    /// How the mark stands, in a few words.
    pub fn describe(&self, names: Names) -> String {
        let Overview {
            state,
            is_held,
            is_unreadable,
            ..
        } = &self.overview;

        let notes = [
            Some(names.state(*state)),
            is_held.then_some("held"),
            is_unreadable.then_some("can't be read"),
        ];

        notes.into_iter().flatten().collect::<Vec<_>>().join(", ")
    }

    /// How much was noticed, and when first, if that can be read.
    pub fn describe_evidence(&self) -> String {
        let first = self
            .overview
            .times()
            .first()
            .map(|first| format!(", the first at {}", first.as_str()));

        format!(
            "{} stopped{}",
            self.overview.noticed().count(),
            first.unwrap_or_default()
        )
    }
}

/// Each of `marks` on a computer with these sessions, the one with the latest record first, where
/// the store's logs say this of whose a transcript is. If there's a `session`, only those on it are
/// listed. Beside one of which not all transcripts may be known is why.
pub fn list_each(
    marks: &Marks<'_>,
    origins: &Origins,
    sessions: &Records,
    session: Option<&Text>,
) -> Vec<(ListedMark, Option<SessionError>)> {
    marks
        .overviews()
        .into_iter()
        .filter(|overview| session.is_none_or(|session| overview.session == *session))
        .map(|overview| {
            let holds = marks.holds(&overview.session);
            let (mut transcripts, error) = origins.possible(&overview.session, &holds, sessions);

            // What was only just found is in none of the logs yet.
            transcripts.extend(marks.transcripts(&overview.session).cloned());
            transcripts.retain(|id| !id.is_unknown());

            (
                ListedMark {
                    overview,
                    transcripts,
                    other: None,
                },
                error,
            )
        })
        .collect()
}

/// The marks in `log` on a machine with these sessions, the one with the latest record first, where
/// the store's logs say this of whose a transcript is. If the log can't be read in full, each holds
/// its session.
pub fn list(
    log: &Log,
    holding: &Holding,
    origins: &Origins,
    sessions: &Records,
) -> Result<Vec<ListedMark>, SessionError> {
    list_each(&Marks::new(log, holding), origins, sessions, None)
        .into_iter()
        .map(|(mark, error)| error.map_or(Ok(mark), Err))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;
    use std::slice;

    use crate::json::Object;
    use crate::log::AllLogs;
    use crate::log::OfBranch;
    use crate::testing;

    /// A record's JSON at this time on the first day, with the rest of its fields.
    fn record(time: &str, kind: &str, more: &str) -> String {
        format!(
            r#"{{"time":"2026-12-01T{time}Z","subject":"alpha","type":"{kind}","topic":"notes","title":"Notes","text":"Took notes.","audience":"team"{more}}}"#
        )
    }

    /// The JSON of a stop at this time in this transcript.
    fn stop(time: &str, transcript: &str) -> String {
        format!(r#"{{"message":"m-{time}","time":"{time}","transcript":"{transcript}"}}"#)
    }

    /// The JSON of a mark on `session` for these stops, with the rest of its fields.
    fn mark(time: &str, session: &str, state: &str, stops: &[String], more: &str) -> String {
        let more = format!(
            r#","session":"{session}","reason":"refusal","state":"{state}","evidence":[{}]{more}"#,
            stops.join(",")
        );

        record(time, "contaminated", &more)
    }

    fn alpha() -> Subject {
        Subject::parse("alpha").unwrap()
    }

    /// The logs of a store in which `alpha` has these lines, and `beta` those.
    fn store(alpha_lines: &[String], beta_lines: &[String]) -> AllLogs {
        let log = |lines: &[String]| {
            Log::new(vec![OfBranch {
                name: "the log".into(),
                contents: Ok(lines.join("\n").into_bytes()),
            }])
        };

        AllLogs::new(BTreeMap::from([
            (alpha(), log(alpha_lines)),
            (Subject::parse("beta").unwrap(), log(beta_lines)),
        ]))
    }

    /// The marks of `alpha` on a machine with these sessions, with holding switched on before all
    /// of them.
    fn list_with(
        logs: &AllLogs,
        sessions: &tempfile::TempDir,
    ) -> Result<Vec<ListedMark>, SessionError> {
        let holding = testing::holding(Some(DateTime::UNIX_EPOCH));

        list(
            &logs.log(&alpha()),
            &holding,
            &Origins::of(logs),
            &Records::Directory(sessions.path().to_path_buf()),
        )
    }

    /// The marks in a log with these lines, on a machine without sessions.
    fn listed(lines: &[String]) -> Vec<ListedMark> {
        list_with(&store(lines, &[]), &tempfile::tempdir().unwrap()).unwrap()
    }

    /// The only mark in a log with these lines.
    fn only(lines: &[String]) -> ListedMark {
        let mut marks = listed(lines);
        assert_eq!(marks.len(), 1);

        marks.remove(0)
    }

    /// The JSON of a field of a listed mark.
    fn field(mark: &ListedMark, name: &str) -> String {
        let json = mark.to_json(None, Names::Current);
        let object = Object::parse(json.as_str().as_bytes()).unwrap();

        object.get(name).unwrap().to_json()
    }

    fn transcripts(mark: &ListedMark) -> Vec<&str> {
        mark.transcripts.iter().map(Text::as_str).collect()
    }

    #[test]
    fn to_json_says_how_the_mark_stands() {
        let (first, last) = (
            stop("2026-12-01T09:00:00.5Z", "t-2"),
            stop("2026-12-01T09:30:00Z", "t-1"),
        );
        let marks = [
            mark("10:00:00", "s-1", "contaminated", &[last, first], ""),
            mark("11:00:00", "s-1", "looks_clean", &[], r#","by":"Ada""#),
        ];
        let subject = Subject::parse("alpha").unwrap();
        let mark = only(&marks);

        assert_eq!(
            mark.to_json(Some(&subject), Names::Current).as_str(),
            concat!(
                r#"{"subject":"alpha","state":"looks_clean","session":"s-1""#,
                r#","first":"2026-12-01T09:00:00.5Z","last":"2026-12-01T09:30:00Z","count":2"#,
                r#","since":"2026-12-01T11:00:00Z","held":true,"transcripts":["t-1","t-2"]"#,
                r#","holds":[{"start":"2026-12-01T08:00:00Z","end":null}]"#,
                r#","history":[{"time":"2026-12-01T10:00:00Z","state":"contaminated","by":null}"#,
                r#",{"time":"2026-12-01T11:00:00Z","state":"looks_clean","by":"Ada"}]"#,
                r#","reason":"refusal","label":"Stopped by the model's safeguards""#,
                r#","evidence":[{"message":"m-2026-12-01T09:30:00Z","time":"2026-12-01T09:30:00Z""#,
                r#","transcript":"t-1","kind":"reply"},{"message":"m-2026-12-01T09:00:00.5Z""#,
                r#","time":"2026-12-01T09:00:00.5Z","transcript":"t-2","kind":"reply"}]"#,
                r#","unreadable":false,"digest":"?"}"#,
            )
            .replace('?', &mark.overview.digest)
        );
    }

    /// Neither a person's hold nor the record that a clear lists is something that was noticed.
    #[test]
    fn to_json_counts_only_stops() {
        let of_kind = |time: &str, kind: &str| {
            stop(time, "t-1").replace('}', &format!(r#","kind":"{kind}"}}"#))
        };

        let listed = [
            of_kind("2026-12-01T09:00:00Z", "reply"),
            of_kind("2026-12-01T08:00:00Z", "hold"),
            of_kind("2026-12-01T10:30:00Z", "mark"),
        ];
        let mark = only(&[mark("11:00:00", "s-1", "cleared", &listed, "")]);

        assert_eq!(field(&mark, "count"), "1");
        assert_eq!(field(&mark, "first"), r#""2026-12-01T09:00:00Z""#);
        assert_eq!(field(&mark, "last"), r#""2026-12-01T09:00:00Z""#);
        assert!(!field(&mark, "evidence").contains(r#""mark""#));
    }

    #[test]
    fn to_json_has_the_early_names_for_those_who_ask() {
        let stops = [stop("2026-12-01T09:00:00Z", "t-1")];
        let marks = [mark("10:00:00", "s-1", "contaminated", &stops, "")];

        assert_eq!(
            only(&marks).to_json(None, Names::Early).as_str(),
            concat!(
                r#"{"state":"flagged","session":"s-1","first":"2026-12-01T09:00:00Z""#,
                r#","last":"2026-12-01T09:00:00Z","count":1,"since":"2026-12-01T10:00:00Z""#,
                r#","held":true,"transcripts":["t-1"]"#,
                r#","holds":[{"start":"2026-12-01T08:00:00Z","end":null}]"#,
                r#","history":[{"time":"2026-12-01T10:00:00Z","state":"flagged","by":null}]}"#,
            )
        );
    }

    #[test]
    fn to_json_ends_a_hold_at_a_second_thats_after_it() {
        let late = [stop("2026-12-01T10:30:00.25Z", "t-1")];
        let marks = [
            mark("10:00:00", "s-1", "contaminated", &late, ""),
            mark("10:00:00", "s-1", "cleared", &late, r#","by":"Ada""#),
        ];

        assert_eq!(
            field(&only(&marks), "holds"),
            r#"[{"start": "2026-12-01T09:00:00Z", "end": "2026-12-01T10:30:01Z"}]"#
        );
    }

    /// Some programs write this time for none.
    #[test]
    fn to_json_has_a_start_for_every_hold() {
        let stops = [stop("0001-01-01T00:00:00Z", "t-1")];
        let holding = testing::holding(Some(DateTime::<Utc>::MIN_UTC));
        let logs = store(&[mark("10:00:00", "s-1", "contaminated", &stops, "")], &[]);
        let sessions = tempfile::tempdir().unwrap();
        let sessions = Records::Directory(sessions.path().to_path_buf());

        let marks = list(
            &logs.log(&alpha()),
            &holding,
            &Origins::of(&logs),
            &sessions,
        )
        .unwrap();

        assert_eq!(
            field(&marks[0], "holds"),
            r#"[{"start": "1970-01-01T00:00:00Z", "end": null}]"#
        );
    }

    #[test]
    fn to_json_orders_stops_by_the_time_each_names() {
        let stops = [
            stop("2026-12-01T09:00:00Z", "t-1"),
            stop("2026-12-01T12:00:00+05:00", "t-1"),
            stop("2026-12-01T05:30:00-05:00", "t-1"),
            stop("?", "t-1"),
        ];
        let some = only(&[mark("11:00:00", "s-1", "contaminated", &stops, "")]);
        let none = only(&[mark("11:00:00", "s-1", "contaminated", &stops[3..], "")]);

        assert_eq!(field(&some, "first"), r#""2026-12-01T12:00:00+05:00""#);
        assert_eq!(field(&some, "last"), r#""2026-12-01T05:30:00-05:00""#);
        assert_eq!(field(&some, "count"), "4");
        assert_eq!(field(&none, "first"), "null");
        assert_eq!(field(&none, "count"), "1");
    }

    #[test]
    fn to_json_has_the_time_that_each_record_gives() {
        let marks = [
            mark("10:00:00", "s-1", "contaminated", &[], ""),
            mark("09:00:00", "s-1", "looks_clean", &[], ""),
            mark("?", "s-1", "looks_clean", &[], ""),
        ];

        let mark = only(&marks);

        assert_eq!(
            field(&mark, "history"),
            concat!(
                r#"[{"time": "2026-12-01T10:00:00Z", "state": "contaminated", "by": null}"#,
                r#", {"time": "2026-12-01T09:00:00Z", "state": "looks_clean", "by": null}"#,
                r#", {"time": "2026-12-01T10:00:00Z", "state": "contaminated", "by": null}]"#,
            )
        );
        assert_eq!(field(&mark, "since"), r#""2026-12-01T10:00:00Z""#);
    }

    #[test]
    fn describe_says_it_in_a_few_words() {
        let stops = [
            stop("2026-12-01T09:00:00Z", "t-1"),
            stop("2026-12-01T09:30:00Z", "t-1"),
        ];
        let held = mark("10:00:00", "s-1", "contaminated", &stops, "");
        let cleared = mark("11:00:00", "s-1", "cleared", &stops, r#","by":"Ada""#);
        let unreadable = mark("10:00:00", "s-1", "?", &[], "");

        let describe = |lines: &[String], names| {
            let mark = only(lines);
            (mark.describe(names), mark.describe_evidence())
        };

        assert_eq!(
            describe(slice::from_ref(&held), Names::Current),
            (
                "contaminated, held".to_owned(),
                "2 stopped, the first at 2026-12-01T09:00:00Z".to_owned()
            )
        );
        assert_eq!(
            describe(slice::from_ref(&held), Names::Early).0,
            "flagged, held".to_owned()
        );
        assert_eq!(describe(&[held, cleared], Names::Current).0, "cleared");
        assert_eq!(
            describe(&[unreadable], Names::Current),
            (
                "contaminated, held, can't be read".to_owned(),
                "0 stopped".to_owned()
            )
        );
    }

    #[test]
    fn list_calls_a_mark_cleared_once_nothing_of_it_stands() {
        let (early, late) = (
            stop("2026-12-01T08:00:00Z", "t-1"),
            stop("2026-12-01T09:00:00Z", "t-1"),
        );
        let both = [early.clone(), late.clone()];
        let found = mark("10:00:00", "s-1", "looks_clean", &both, "");
        let clear = |stops| mark("11:00:00", "s-1", "cleared", stops, r#","by":"Ada""#);

        let some = only(&[found.clone(), clear(&both[..1])]);
        let all = only(&[found.clone(), clear(&both)]);
        let again = only(&[
            found,
            clear(&both),
            mark("12:00:00", "s-1", "contaminated", &[], ""),
        ]);

        assert_eq!(field(&some, "state"), r#""looks_clean""#);
        assert_eq!(field(&some, "held"), "true");
        assert_eq!(field(&all, "state"), r#""cleared""#);
        assert_eq!(field(&all, "held"), "false");
        assert_eq!(field(&again, "state"), r#""cleared""#);
    }

    #[test]
    fn list_says_that_a_mark_cant_be_read_until_its_cleared() {
        let unreadable = mark("10:00:00", "s-1", "?", &[], "");
        let clear = mark("11:00:00", "s-1", "cleared", &[], r#","by":"Ada""#);

        let before = only(slice::from_ref(&unreadable));
        let after = only(&[unreadable, clear]);

        assert_eq!(field(&before, "unreadable"), "true");
        assert_eq!(field(&after, "unreadable"), "false");
        assert_eq!(field(&after, "state"), r#""cleared""#);
    }

    #[test]
    fn list_has_a_mark_for_each_session_and_reason_the_latest_first() {
        let reason = |line: String| line.replace("refusal", "leaked_key");
        let marks = listed(&[
            mark("10:00:00", "s-1", "contaminated", &[], ""),
            mark("12:00:00", "s-2", "contaminated", &[], ""),
            reason(mark("11:00:00", "s-1", "contaminated", &[], "")),
        ]);

        let names: Vec<(&str, &str)> = marks
            .iter()
            .map(|mark| {
                (
                    mark.overview.session.as_str(),
                    mark.overview.reason.as_str(),
                )
            })
            .collect();

        assert_eq!(
            names,
            [
                ("s-2", "refusal"),
                ("s-1", "leaked_key"),
                ("s-1", "refusal")
            ]
        );
    }

    #[test]
    fn list_names_every_transcript_of_the_session() {
        let sessions = tempfile::tempdir().unwrap();
        testing::write(
            &sessions.path().join("account/workspace/s-1.json"),
            r#"{"sessionId":"s-1","cliSessionId":"t-4","priorCliSessionIds":["t-3"]}"#,
        );

        let stops = [
            stop("2026-12-01T09:00:00Z", "t-2"),
            stop("2026-12-01T09:00:00Z", "unknown"),
        ];
        let summary = |transcript: &str, session: &str| {
            let source = format!(r#"{{"transcript":"{transcript}","session":"{session}"}}"#);
            record("09:00:00", "summary", &format!(r#","source":{source}"#))
        };
        let lines = [
            summary("t-1", "s-1"),
            summary("t-5", "s-2"),
            mark("10:00:00", "s-1", "contaminated", &stops, ""),
        ];

        let marks = list_with(&store(&lines, &[]), &sessions).unwrap();

        assert_eq!(transcripts(&marks[0]), ["t-1", "t-2", "t-3", "t-4"]);
    }

    /// As on a second computer that shares the store. A record from there can't be told from one of
    /// the held session.
    #[test]
    fn list_names_what_could_be_the_sessions_without_a_record_of_it() {
        let sessions = tempfile::tempdir().unwrap();
        let read = |time: &str, source: &str| {
            record(time, "summary", &format!(r#","source":{{{source}}}"#))
        };
        let lines = [
            read("07:59:59", r#""transcript":"t-2""#),
            read("08:00:00", r#""transcript":"t-3""#),
            read("09:00:00", r#""transcript":"t-4","session":"s-2""#),
            read("09:00:00", r#""transcript":"t-4""#),
            mark(
                "10:00:00",
                "s-1",
                "contaminated",
                &[stop("2026-12-01T09:00:00Z", "t-1")],
                "",
            ),
        ];
        let logs = store(&lines, &[]);

        let without = list_with(&logs, &sessions).unwrap();
        testing::write(
            &sessions.path().join("account/workspace/s-1.json"),
            r#"{"sessionId":"s-1","cliSessionId":"t-1"}"#,
        );
        let with = list_with(&logs, &sessions).unwrap();

        assert_eq!(transcripts(&without[0]), ["t-1", "t-3"]);
        assert_eq!(transcripts(&with[0]), ["t-1"]);
    }

    /// Subjects can follow the same session, and a mark's reader has only this list to go by.
    #[test]
    fn list_goes_by_what_every_log_says_of_whose_a_transcript_is() {
        let read =
            |source: &str| record("09:00:00", "summary", &format!(r#","source":{{{source}}}"#));
        let marked = |transcript: &str| {
            let stops = [stop("2026-12-01T09:00:00Z", transcript)];

            mark("10:00:00", "s-1", "contaminated", &stops, "")
        };
        let own = [
            read(r#""transcript":"t-2""#),
            read(r#""transcript":"t-3""#),
            marked("t-1"),
        ];
        let other = [
            read(r#""transcript":"t-3","session":"s-2""#),
            read(r#""transcript":"t-4","session":"s-1""#),
            read(r#""transcript":"t-5""#),
            marked("t-6"),
        ];

        let marks = list_with(&store(&own, &other), &tempfile::tempdir().unwrap()).unwrap();

        assert_eq!(transcripts(&marks[0]), ["t-1", "t-2", "t-4", "t-5", "t-6"]);
    }

    #[test]
    fn list_fails_if_a_marked_sessions_record_cant_be_read() {
        let sessions = tempfile::tempdir().unwrap();
        let path = sessions.path().join("account/workspace/s-1.json");
        testing::write(&path, "{");

        let marked = store(&[mark("10:00:00", "s-1", "contaminated", &[], "")], &[]);
        let other = store(&[mark("10:00:00", "s-2", "contaminated", &[], "")], &[]);

        assert!(list_with(&marked, &sessions).is_err());
        assert_eq!(list_with(&other, &sessions).unwrap().len(), 1);
    }

    #[test]
    fn list_holds_for_all_time_if_the_log_may_have_more() {
        let stops = [stop("2026-12-01T09:00:00Z", "t-1")];
        let lines = [
            mark("10:00:00", "s-1", "contaminated", &stops, ""),
            mark("11:00:00", "s-1", "cleared", &stops, r#","by":"Ada""#),
            "{".to_owned(),
        ];
        let whole = only(&lines[..2]);
        let broken = only(&lines);

        assert_eq!(field(&whole, "state"), r#""cleared""#);
        assert_eq!(field(&broken, "state"), r#""contaminated""#);
        assert_eq!(field(&broken, "held"), "true");
        assert_eq!(field(&broken, "unreadable"), "true");
        assert_eq!(
            field(&broken, "holds"),
            r#"[{"start": "1970-01-01T00:00:00Z", "end": null}]"#
        );
    }
}
