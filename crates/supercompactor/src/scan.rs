//! Brings the marks on a session up to date with what its transcripts say, so that a stopped
//! reply holds the session before anything has recorded it.

pub mod recorder;

use chrono::DateTime;
use chrono::SecondsFormat;
use chrono::Utc;

use crate::history::History;
use crate::history::stops::StopIn;
use crate::id::Id;
use crate::index::stop::Stop;
use crate::marks::Change;
use crate::marks::Marks;
use crate::name::Slug;
use crate::record::Evidence;
use crate::record::Extra;
use crate::record::Text;
use crate::time;
use crate::time::Moment;

/// `text`, or what stands for one that there isn't.
fn known(text: &str) -> Text {
    Text::parse(text).unwrap_or_else(Text::unknown)
}

/// When a stop counts as from that's found at `now`, if marked sessions are held since
/// `switched_on`. One with no ID and no time can be from any time between two messages. If that can
/// be after the switch-on, it counts as from then on, so that it holds its session, and no more of
/// that than it has to.
fn time(stop: &Stop, switched_on: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Text {
    let parse = |text: &Option<String>| time::parse_as_utc(text.as_deref()?);
    let (after, before) = (parse(&stop.after), parse(&stop.before));

    let counts_from = switched_on
        .filter(|_| stop.id.is_none() && stop.time.is_none())
        .filter(|on| *on > DateTime::<Utc>::MIN_UTC)
        .filter(|on| after.is_none_or(|after| after < *on))
        .filter(|on| before.unwrap_or(now) >= *on);

    counts_from.map_or_else(
        || {
            known(
                stop.earliest()
                    .or(stop.before.as_deref())
                    .unwrap_or_default(),
            )
        },
        |on| known(&on.to_rfc3339_opts(SecondsFormat::AutoSi, true)),
    )
}

/// What a mark lists of a stop that's found at `now`, if marked sessions are held since
/// `switched_on`.
fn evidence(stop: &StopIn, switched_on: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Evidence {
    Evidence {
        message: known(&stop.name().to_string()),
        time: time(&stop.stop, switched_on, now),
        transcript: known(&stop.transcript),
        kind: match stop.stop.id {
            Some(_) => Slug::REPLY,
            None => Slug::LINE,
        },
        extra: Extra::default(),
    }
}

/// A session's ID, as its marks have it.
pub fn name(session: &Id) -> Text {
    known(session.as_str())
}

/// Each stop that's in a session's transcripts at `now`, as a mark lists it if marked sessions are
/// held since `switched_on`.
pub fn find(
    history: &History<'_>,
    switched_on: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Vec<Evidence> {
    let stops = history.stops().stops;

    stops
        .iter()
        .map(|stop| evidence(stop, switched_on, now))
        .collect()
}

/// Takes in the stops in a session's transcripts, and a call on it that was stopped, if one was.
/// Gives what changed, to record at `now`, or `None` if nothing did.
pub fn scan(
    marks: &mut Marks<'_>,
    session: &Id,
    history: &History<'_>,
    call: Option<&Evidence>,
    now: Moment,
) -> Option<Change> {
    // Whoever goes by the records knows nothing of a doubt, and holds a session by the known time.
    let mut found = find(history, marks.known(), now.time());
    found.extend(call.cloned());

    marks.update(&name(session), &found, history.stops().is_reply_live, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::holding;
    use crate::holding::Holding;
    use crate::log::Log;
    use crate::log::OfBranch;
    use crate::marks::Verdict;
    use crate::name::Subject;
    use crate::record;
    use crate::testing;
    use crate::testing::Session;

    /// A mark's state, and the IDs that it lists.
    type Listed = (record::State, Vec<String>);

    /// A log in which a person cleared the stop `m2` at midnight before the third.
    fn cleared() -> Log {
        let clear = concat!(
            r#"{"time":"2026-12-03T00:00:00Z","subject":"alpha","type":"contaminated""#,
            r#","topic":"stopped","title":"Cleared","text":"A reply.","audience":"team""#,
            r#","session":"local_1","reason":"refusal","state":"cleared","by":"Ada""#,
            r#","evidence":[{"message":"m2","time":"2026-12-02T12:00:00Z","transcript":"t1"}]}"#
        );

        Log::new(vec![OfBranch {
            name: "main".into(),
            contents: Ok(clear.into()),
        }])
    }

    /// Scans a session whose marks are in this log, if marked sessions are held since the
    /// first. Gives the mark to record, if there's one, as its state and the IDs that it lists,
    /// and the verdict: from when on the session may be read, or `None` if it's held.
    fn scanned(log: &Log, session: &Session) -> (Option<Listed>, Option<Option<u32>>) {
        let holding = testing::holding(time::parse("2026-12-01T00:00:00Z"));
        let id = Id::parse("local_1").unwrap();
        let mut marks = Marks::new(log, &holding);
        let change = scan(&mut marks, &id, &session.history(), None, Moment::now());

        let mark = change.map(|Change { mark, .. }| {
            let listed = mark.evidence.iter();

            (
                mark.state,
                listed
                    .map(|stop| stop.message.as_str().to_owned())
                    .collect(),
            )
        });
        let free = match marks.judge(&name(&id)) {
            Verdict::Free { from } => Some(from.map(|time| chrono::Datelike::day(&time))),
            Verdict::Held { .. } => None,
        };

        (mark, free)
    }

    /// This hour of the first.
    fn hour(hour: u32) -> Moment {
        Moment::parse(&format!("2026-12-01T{hour}:00:00Z")).unwrap()
    }

    /// The line of the record that a mark makes at this hour.
    fn line(mark: &record::Mark, at: u32) -> String {
        let alpha = Subject::parse("alpha").unwrap();
        let record = mark.to_record(&alpha, &Text::unknown(), hour(at));

        record.to_json().as_str().to_owned()
    }

    /// Scans a session at this hour, and adds what changed to the lines of its log. Gives that
    /// change too, and whether the session is held.
    fn scan_at(
        lines: &mut Vec<String>,
        session: &Session,
        holding: &Holding,
        at: u32,
    ) -> (Option<Change>, bool) {
        let log = Log::new(vec![OfBranch {
            name: "main".into(),
            contents: Ok(lines.join("\n").into()),
        }]);
        let id = Id::parse("local_1").unwrap();
        let mut marks = Marks::new(&log, holding);
        let change = scan(&mut marks, &id, &session.history(), None, hour(at));
        let is_held = matches!(marks.judge(&name(&id)), Verdict::Held { .. });

        lines.extend(change.iter().map(|change| line(&change.mark, at)));

        (change, is_held)
    }

    #[test]
    fn scan_holds_a_session_wherever_its_stop_is() {
        let (prompt, stop) = (testing::prompt("m1", 2), testing::stopped_reply("m2", 2));
        let next = testing::prompt("m3", 2);

        let live = Session::new(&[&[prompt.clone(), stop.clone()]]);
        let undone = Session::new(&[&[prompt.clone(), stop.clone()], &[prompt.clone(), next]]);
        let delegated = Session::with_subagents(&[(&[prompt], &[&[stop]])]);

        for (session, state) in [
            (live, record::State::Contaminated),
            (undone, record::State::LooksClean),
            (delegated, record::State::Contaminated),
        ] {
            assert_eq!(
                scanned(&Log::default(), &session),
                (Some((state, vec!["m2".to_owned()])), None)
            );
        }
    }

    #[test]
    fn scan_holds_a_cleared_session_again_only_for_a_new_stop() {
        let start = [testing::prompt("m1", 2), testing::stopped_reply("m2", 2)];
        let again = [&start[..], &[testing::stopped_reply("m3", 4)]].concat();

        assert_eq!(
            scanned(&cleared(), &Session::new(&[&start])),
            (None, Some(Some(3)))
        );
        assert_eq!(
            scanned(&cleared(), &Session::new(&[&again])),
            (
                Some((
                    record::State::Contaminated,
                    vec!["m2".to_owned(), "m3".to_owned()]
                )),
                None
            )
        );
    }

    #[test]
    fn scan_finds_no_news_without_a_stop() {
        assert_eq!(
            scanned(
                &Log::default(),
                &Session::new(&[&[testing::prompt("m1", 2)]])
            ),
            (None, Some(None))
        );
    }

    #[test]
    fn scan_holds_a_session_over_what_cant_be_read_until_its_cleared() {
        let prompt = testing::prompt("m1", 2);
        let place = prompt.len() + 1;
        let broken = r#"{"type": "assis"#.to_owned();
        let nameless = testing::stopped_reply("m2", 2).replace("uuid", "name");

        for line in [broken, nameless] {
            let session = Session::new(&[&[prompt.clone(), line, testing::prompt("m3", 4)]]);
            let name = format!("t1:{place}");

            assert_eq!(
                scanned(&Log::default(), &session),
                (
                    Some((record::State::Contaminated, vec![name.clone()])),
                    None
                )
            );

            let clear = format!(
                concat!(
                    r#"{{"time":"2026-12-03T00:00:00Z","subject":"alpha","type":"contaminated""#,
                    r#","topic":"stopped","title":"Cleared","text":"A line.","audience":"team""#,
                    r#","session":"local_1","reason":"refusal","state":"cleared","by":"Ada""#,
                    r#","evidence":[{{"message":"{}","time":"2026-12-02T12:00:00Z""#,
                    r#","transcript":"t1","kind":"line"}}]}}"#
                ),
                name
            );
            let cleared = Log::new(vec![OfBranch {
                name: "main".into(),
                contents: Ok(clear.into()),
            }]);

            assert_eq!(scanned(&cleared, &session), (None, Some(Some(3))));
        }
    }

    #[test]
    fn evidence_says_what_it_doesnt_know() {
        let timeless = testing::stopped_reply("m1", 2).replace("timestamp", "written");
        let session = Session::new(&[&[timeless]]);
        let stops = session.history().stops().stops;
        let switched_on = time::parse_as_utc("2026-12-01T12:00:00Z");
        let evidence = evidence(&stops[0], switched_on, Utc::now());

        assert_eq!(evidence.time, Text::unknown());
        assert_eq!(evidence.transcript.as_str(), "t1");
        assert_eq!(evidence.kind, Slug::REPLY);
    }

    #[test]
    fn evidence_names_a_line_by_its_place() {
        let broken = r#"{"type": "assis"#.to_owned();
        let session = Session::new(&[&[testing::prompt("m1", 2), broken]]);
        let stops = session.history().stops().stops;
        let evidence = evidence(&stops[0], None, Utc::now());

        assert_eq!(evidence.kind, Slug::LINE);
        assert_eq!(
            evidence.message.as_str(),
            format!("t1:{}", stops[0].stop.place)
        );
        assert_eq!(evidence.time.as_str(), "2026-12-02T12:00:00Z");
    }

    #[test]
    fn scan_holds_a_session_over_a_line_from_after_the_switch_on() {
        let at =
            |id: &str, hour: u32| testing::prompt(id, 1).replace("T12:00", &format!("T{hour}:00"));
        let broken = r#"{"type": "assis"#.to_owned();
        let nameless = testing::stopped_reply("m2", 1).replace("uuid", "name");
        let timeless = nameless.replace("timestamp", "written");

        // Holding is on since 12:00.
        for (lines, time, is_held) in [
            // It could be from before that, or from after it.
            (
                vec![at("m1", 11), broken.clone()],
                "2026-12-01T12:00:00Z",
                true,
            ),
            (vec![at("m1", 11), timeless], "2026-12-01T12:00:00Z", true),
            (
                vec![at("m1", 11), broken.clone(), at("m3", 13)],
                "2026-12-01T12:00:00Z",
                true,
            ),
            (vec![broken.clone()], "2026-12-01T12:00:00Z", true),
            // It's from after it.
            (
                vec![at("m1", 13), broken.clone()],
                "2026-12-01T13:00:00Z",
                true,
            ),
            (
                vec![at("m1", 11), nameless.clone()],
                "2026-12-01T12:00:00Z",
                true,
            ),
            // It's from before it.
            (
                vec![at("m1", 10), broken.clone(), at("m3", 11)],
                "2026-12-01T10:00:00Z",
                false,
            ),
            (
                vec![broken.clone(), at("m3", 11)],
                "2026-12-01T11:00:00Z",
                false,
            ),
            (
                vec![at("m1", 10), nameless.replace("T12:00", "T11:00")],
                "2026-12-01T11:00:00Z",
                false,
            ),
        ] {
            let session = Session::new(&[&lines]);
            let holding = testing::holding(time::parse("2026-12-01T12:00:00Z"));
            let id = Id::parse("local_1").unwrap();
            let log = Log::default();
            let mut marks = Marks::new(&log, &holding);
            let change = scan(&mut marks, &id, &session.history(), None, Moment::now()).unwrap();
            let verdict = marks.judge(&name(&id));

            assert_eq!(change.mark.evidence[0].time.as_str(), time, "{lines:?}");
            assert_eq!(
                matches!(verdict, Verdict::Held { .. }),
                is_held,
                "{lines:?}"
            );
        }
    }

    #[test]
    fn scan_holds_a_session_over_a_line_once_its_known_since_when_it_has_to() {
        let at =
            |id: &str, hour: u32| testing::prompt(id, 1).replace("T12:00", &format!("T{hour}:00"));
        let broken = r#"{"type": "assis"#.to_owned();
        let session = Session::new(&[&[at("m1", 11), broken, at("m3", 13)]]);

        let noon = testing::holding(time::parse("2026-12-01T12:00:00Z"));
        let later = testing::holding(time::parse("2026-12-01T13:30:00Z"));

        // The second of the switch-on is soon enough too.
        for (first, hour) in [
            (&Holding::NEVER, 14),
            (&Holding::NEVER, 12),
            (&testing::unsure(), 14),
            (&later, 14),
        ] {
            let mut lines = Vec::new();
            let _ = scan_at(&mut lines, &session, first, hour);

            // What's corrected isn't a new stop, and it's said only once.
            let (change, is_held) = scan_at(&mut lines, &session, &noon, 20);
            let change = change.unwrap();

            assert_eq!(
                change.mark.evidence[0].time.as_str(),
                "2026-12-01T12:00:00Z"
            );
            assert_eq!(change.mark.evidence.len(), 1);
            assert_eq!(change.new_stops, []);
            assert!(is_held, "{first:?}");
            assert_eq!(scan_at(&mut lines, &session, &noon, 21), (None, true));
        }

        // If it can't be read when it was first recorded, that's no reason to let it go.
        let mut lines = Vec::new();
        let _ = scan_at(&mut lines, &session, &Holding::NEVER, 14);
        lines[0] = lines[0].replace("2026-12-01T14:00:00Z", "once");

        assert!(scan_at(&mut lines, &session, &noon, 20).1);
        assert!(lines.len() > 1);

        // Nothing changes if it's known from the start, and a clear stands.
        let mut lines = Vec::new();
        let _ = scan_at(&mut lines, &session, &noon, 14);

        assert_eq!(scan_at(&mut lines, &session, &noon, 20), (None, true));

        let mut lines = Vec::new();
        let (change, _) = scan_at(&mut lines, &session, &Holding::NEVER, 14);
        let clear = record::Mark {
            state: record::State::Cleared,
            by: record::OneLine::new(Text::parse("Ada").unwrap()),
            ..change.unwrap().mark
        };
        lines.push(line(&clear, 15));

        assert_eq!(scan_at(&mut lines, &session, &noon, 20), (None, false));
    }

    #[test]
    fn scan_takes_no_line_for_later_than_when_it_was_found() {
        let broken = r#"{"type": "assis"#.to_owned();
        let session = Session::new(&[&[testing::prompt("m1", 1), broken]]);
        let id = Id::parse("local_1").unwrap();
        let day = |day: u32| {
            Moment::new(time::parse(&format!("2026-12-{day:02}T00:00:00Z")).unwrap()).unwrap()
        };

        // Holding is on from the third, and the first scan is before that.
        let holding = testing::holding(Some(day(3).time()));
        let log = Log::default();
        let mut marks = Marks::new(&log, &holding);
        let change = scan(&mut marks, &id, &session.history(), None, day(2)).unwrap();

        assert_eq!(
            change.mark.evidence[0].time.as_str(),
            "2026-12-01T12:00:00Z"
        );
        assert_eq!(
            scan(&mut marks, &id, &session.history(), None, day(4)),
            None
        );
        assert!(matches!(marks.judge(&name(&id)), Verdict::Free { .. }));
    }

    #[test]
    fn scan_makes_up_no_time_if_nobody_can_tell_since_when_it_holds() {
        let session = Session::new(&[&[r#"{"type": "assis"#.to_owned()]]);
        let holding = testing::unsure();
        let id = Id::parse("local_1").unwrap();
        let log = Log::default();
        let mut marks = Marks::new(&log, &holding);
        let change = scan(&mut marks, &id, &session.history(), None, Moment::now()).unwrap();

        assert_eq!(change.mark.evidence[0].time, Text::unknown());
        assert!(matches!(marks.judge(&name(&id)), Verdict::Held { .. }));
    }

    /// Programs that go by the records alone have to hold the session too.
    #[test]
    fn scan_goes_by_the_time_thats_known_if_it_could_be_earlier() {
        let at =
            |id: &str, hour: u32| testing::prompt(id, 1).replace("T12:00", &format!("T{hour}:00"));
        let broken = r#"{"type": "assis"#.to_owned();
        let session = Session::new(&[&[at("m1", 11), broken, at("m3", 13)]]);

        let alpha = Subject::parse("alpha").unwrap();
        let switch_on = holding::to_record(&alpha, hour(12), &Text::unknown(), hour(12));
        let mut lines = vec![switch_on.to_json().as_str().to_owned()];

        let (change, is_held) = scan_at(&mut lines, &session, &testing::unsure(), 14);

        assert_eq!(
            change.unwrap().mark.evidence[0].time.as_str(),
            "2026-12-01T12:00:00Z"
        );
        assert!(is_held);
    }

    #[test]
    fn scan_leaves_a_mark_as_an_older_version_has_it_that_knows_no_lines() {
        let start = testing::prompt("m1", 2);
        let broken = r#"{"type": "assis"#.to_owned();
        let undone = [start.clone(), testing::stopped_reply("m2", 2)];
        let rest = [start, broken, testing::prompt("m3", 3)];
        let session = Session::new(&[&undone, &rest]);

        let holding = Holding::NEVER;
        let id = Id::parse("local_1").unwrap();
        let log = Log::default();
        let mut marks = Marks::new(&log, &holding);
        let mut scan = || scan(&mut marks, &id, &session.history(), None, Moment::now());

        let first = scan().unwrap().mark;

        assert_eq!(first.state, record::State::Contaminated);
        assert_eq!(first.evidence.len(), 2);
        assert_eq!(scan(), None);

        let theirs = record::Mark {
            state: record::State::LooksClean,
            ..first
        };
        let theirs = theirs.to_record(
            &Subject::parse("alpha").unwrap(),
            &Text::unknown(),
            Moment::now(),
        );
        let log = Log::new(vec![OfBranch {
            name: "main".into(),
            contents: Ok(theirs.to_json().as_str().into()),
        }]);

        assert_eq!(
            super::scan(
                &mut Marks::new(&log, &holding),
                &id,
                &session.history(),
                None,
                Moment::now()
            ),
            None
        );
    }
}
