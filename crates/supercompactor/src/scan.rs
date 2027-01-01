//! Brings the marks on a session up to date with what its transcripts say, so that a stopped
//! reply holds the session before anything has recorded it.

use crate::history::History;
use crate::history::stops::State;
use crate::history::stops::StopIn;
use crate::id::Id;
use crate::marks::Marks;
use crate::name::Slug;
use crate::record::Evidence;
use crate::record::Extra;
use crate::record::Mark;
use crate::record::Text;
use crate::time::Moment;

/// `text`, or what stands for one that there isn't.
fn known(text: &str) -> Text {
    Text::parse(text).unwrap_or_else(Text::unknown)
}

/// What a mark lists of a stop. It's nothing for one without an ID, since a mark can't list
/// those yet, and nobody could clear it.
fn evidence(stop: &StopIn) -> Option<Evidence> {
    let id = stop.stop.id.as_ref()?;

    Some(Evidence {
        message: known(&id.to_string()),
        time: known(stop.stop.time.as_deref().unwrap_or_default()),
        transcript: known(&stop.transcript),
        kind: Slug::REPLY,
        extra: Extra::default(),
    })
}

/// A session's ID, as its marks have it.
pub fn name(session: &Id) -> Text {
    known(session.as_str())
}

/// Takes in the stops in a session's transcripts. Gives the mark to record at `now`, or `None`
/// if there's no news.
pub fn scan(
    marks: &mut Marks<'_>,
    session: &Id,
    history: &History<'_>,
    now: Moment,
) -> Option<Mark> {
    let stops = history.stops();
    let found: Vec<Evidence> = stops.stops.iter().filter_map(evidence).collect();
    let is_live = stops.state == Some(State::Contaminated);

    marks.update(&name(session), &found, is_live, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::holding::Setting;
    use crate::log::Log;
    use crate::log::OfBranch;
    use crate::marks::Verdict;
    use crate::record;
    use crate::testing;
    use crate::testing::Session;
    use crate::time;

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
        let setting: Setting = Ok(time::parse("2026-12-01T00:00:00Z"));
        let id = Id::parse("local_1").unwrap();
        let mut marks = Marks::new(log, &setting);
        let mark = scan(&mut marks, &id, &session.history(), Moment::now());

        let mark = mark.map(|mark| {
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
    fn scan_finds_no_news_without_a_stop_that_a_mark_can_list() {
        let broken = r#"{"type": "assis"#.to_owned();

        for lines in [vec![testing::prompt("m1", 2)], vec![broken]] {
            assert_eq!(
                scanned(&Log::default(), &Session::new(&[&lines])),
                (None, Some(None))
            );
        }
    }

    #[test]
    fn evidence_says_what_it_doesnt_know() {
        let timeless = testing::stopped_reply("m1", 2).replace("timestamp", "written");
        let session = Session::new(&[&[timeless]]);
        let stops = session.history().stops().stops;
        let evidence = evidence(&stops[0]).unwrap();

        assert_eq!(evidence.time, Text::unknown());
        assert_eq!(evidence.transcript.as_str(), "t1");
        assert_eq!(evidence.kind, Slug::REPLY);
    }
}
