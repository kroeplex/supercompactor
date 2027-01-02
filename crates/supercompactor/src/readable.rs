//! What may be read of a session: nothing while a mark holds it, and once a person cleared
//! that, only what came since.

use std::collections::BTreeSet;

use chrono::DateTime;
use chrono::Utc;

use crate::history::History;
use crate::holding::Holding;
use crate::id::Id;
use crate::log::AllLogs;
use crate::log::Log;
use crate::marks::Doubt;
use crate::marks::Marks;
use crate::marks::Stopped;
use crate::marks::Verdict;
use crate::record::Text;
use crate::scan;
use crate::session::Session;
use crate::time::Moment;

/// That a session may be read, as it's in this history. Only [`readable`] gives one, so that
/// nothing is read of a session that wasn't judged, or that changed since.
#[derive(Clone, Copy, Debug)]
pub struct Permit<'a> {
    history: &'a History<'a>,
    cleared: Option<DateTime<Utc>>,
}

impl<'a> Permit<'a> {
    /// The history that was judged.
    pub fn history(self) -> &'a History<'a> {
        self.history
    }

    /// When a person last cleared the session, if it was ever held. Nothing from before may be
    /// read.
    pub fn cleared(self) -> Option<DateTime<Utc>> {
        self.cleared
    }

    #[cfg(test)]
    pub fn new(history: &'a History<'a>, cleared: Option<DateTime<Utc>>) -> Self {
        Self { history, cleared }
    }
}

/// That a session is held.
#[derive(Clone, Debug)]
pub struct Held {
    /// The ID that it's held by, which is the one to clear.
    pub id: Id,

    /// Since when it's stopped, if that's known.
    pub stopped: Option<Stopped>,
}

/// What may be read of a session.
#[derive(Clone, Debug)]
pub enum Readable<'a> {
    /// All that came since a person last cleared it, if that was ever needed.
    Free(Permit<'a>),

    /// Nothing, as it's held.
    Nothing(Held),
}

/// A log that can't be read could have a mark on any session.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("there's no telling whether the session is held: {0}")]
pub struct Untold(String);

/// Whether `log` has a mark on `session`, or could have one that can't be read.
fn concerns(log: &Log, session: &Text) -> bool {
    let (_, unreadable) = log.legible();

    unreadable.is_some() || Marks::new(log, &Holding::NEVER).is_marked(session)
}

/// What may be read of a session, by the logs of a store, if there's one. It goes by each log with a
/// mark on it, whatever the subject, and by each that can't be read in full. A stop in its
/// transcripts counts also if nothing has recorded it.
pub fn readable<'a>(
    logs: Option<&AllLogs>,
    holding: &Holding,
    session: &Id,
    history: &'a History<'a>,
) -> Result<Readable<'a>, Untold> {
    let name = scan::name(session);
    let nothing_known = Log::default();

    let mut judging: Vec<&Log> = logs
        .iter()
        .flat_map(|logs| logs.iter())
        .filter(|log| concerns(log, &name))
        .collect();

    if judging.is_empty() {
        judging.push(&nothing_known);
    }

    let mut stopped = None;
    let mut is_held = false;
    let mut cleared = None;

    for log in judging {
        let mut marks = Marks::new(log, holding);

        // What's found is only judged here. A scan records it.
        let _ = scan::scan(&mut marks, session, history, None, Moment::now());

        match marks.judge(&name) {
            Verdict::Held {
                doubt: Some(Doubt::Log(error)),
            } => return Err(Untold(error.to_string())),
            Verdict::Held { .. } => {
                is_held = true;
                let of_log = marks.stopped(&name);

                stopped = stopped
                    .into_iter()
                    .chain(of_log)
                    .reduce(Stopped::or_earlier);
            }
            Verdict::Free { from } => cleared = cleared.max(from),
        }
    }

    Ok(if is_held {
        Readable::Nothing(Held {
            id: session.clone(),
            stopped,
        })
    } else {
        Readable::Free(Permit { history, cleared })
    })
}

/// What may be read of `session`, which was asked for by the ID `given`. Whoever added a mark may
/// have known only the ID of one of its transcripts, so a mark on any of those counts as well.
pub fn readable_as<'a>(
    logs: Option<&AllLogs>,
    holding: &Holding,
    given: &Id,
    session: &Session,
    history: &'a History<'a>,
) -> Result<Readable<'a>, Untold> {
    // The app can have several records of a session, and the one given may be in another.
    let others: BTreeSet<&Id> = session
        .transcript_ids()
        .into_iter()
        .chain([given])
        .filter(|id| **id != session.id)
        .collect();

    // What's in the transcripts is only judged by the session's own ID, whose clears count for it.
    let nothing = History::of(&[]);
    let mut judged = readable(logs, holding, &session.id, history)?;

    for id in others {
        judged = match (judged, readable(logs, holding, id, &nothing)?) {
            (Readable::Free(_), Readable::Nothing(held)) => Readable::Nothing(held),
            (Readable::Free(permit), Readable::Free(other)) => Readable::Free(Permit {
                cleared: permit.cleared.max(other.cleared),
                ..permit
            }),
            (by_earlier, _) => by_earlier,
        };
    }

    Ok(judged)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    use crate::environment::NoHome;
    use crate::holding::Setting;
    use crate::log::OfBranch;
    use crate::log::UnreadableLog;
    use crate::name::Subject;
    use crate::session::Records;
    use crate::testing;
    use crate::testing::Session;
    use crate::time;

    /// From when on a session may be read, or if it's held, when it was first stopped.
    type Read = Result<Option<DateTime<Utc>>, Option<DateTime<Utc>>>;

    /// A store with these logs, of `alpha`, `beta` and `gamma`. Each is its lines, or `None` if it
    /// can't be read.
    fn store(logs: &[Option<&[String]>]) -> AllLogs {
        let log = |lines: &Option<&[String]>| {
            Log::new(vec![OfBranch {
                name: "main".into(),
                contents: lines
                    .map(|lines| lines.join("\n").into_bytes())
                    .ok_or_else(|| UnreadableLog::Branch("gone".to_owned())),
            }])
        };

        let subjects = ["alpha", "beta", "gamma"].map(|name| Subject::parse(name).unwrap());

        AllLogs::new(subjects.into_iter().zip(logs.iter().map(log)).collect())
    }

    fn day(day: u32) -> DateTime<Utc> {
        time::parse(&format!("2026-12-{day:02}T12:00:00Z")).unwrap()
    }

    /// A record of the mark on `local_1` for the stop `m2`, which was at noon on the second.
    fn mark(day: u32, state: &str) -> String {
        format!(
            concat!(
                r#"{{"time":"2026-12-{:02}T12:00:00Z","subject":"alpha","type":"contaminated""#,
                r#","topic":"stopped","title":"Stopped","text":"A reply.","audience":"team""#,
                r#","session":"local_1","reason":"refusal","state":"{}""#,
                r#","evidence":[{{"message":"m2","time":"2026-12-02T12:00:00Z","transcript":"t1"}}]}}"#
            ),
            day, state
        )
    }

    /// A record that marked sessions are held since this day.
    fn switch_on(day: u32) -> String {
        format!(
            concat!(
                r#"{{"time":"2026-12-{0:02}T12:00:00Z","subject":"alpha","type":"holding""#,
                r#","topic":"holding","title":"On","text":"On.","audience":"team""#,
                r#","enforce_from":"2026-12-{0:02}T12:00:00Z"}}"#
            ),
            day
        )
    }

    /// The lines of a log that has the mark, which was cleared on this day.
    fn cleared_on(day: u32) -> [String; 3] {
        [switch_on(1), mark(2, "contaminated"), mark(day, "cleared")]
    }

    /// A session with a stop at noon on each of these days, `m2` on the second and so on.
    fn stopped_on(days: &[u32]) -> Session {
        let lines: Vec<String> = [testing::prompt("m1", 1)]
            .into_iter()
            .chain(
                days.iter()
                    .map(|day| testing::stopped_reply(&format!("m{day}"), *day)),
            )
            .collect();

        Session::new(&[&lines])
    }

    /// What may be read of `local_1`, by these logs of a store, on a machine with this setting.
    fn read(store: &AllLogs, setting: &Setting, session: &Session) -> Result<Read, Untold> {
        let id = Id::parse("local_1").unwrap();
        let holding = Holding::in_store(setting, store);

        Ok(
            match readable(Some(store), &holding, &id, &session.history())? {
                Readable::Free(permit) => Ok(permit.cleared()),
                Readable::Nothing(held) => Err(held.stopped.map(|stopped| stopped.first)),
            },
        )
    }

    /// What may be read of it without a store.
    fn read_alone(setting: &Setting, session: &Session) -> Read {
        let id = Id::parse("local_1").unwrap();
        let holding = Holding::without_store(setting);

        match readable(None, &holding, &id, &session.history()).unwrap() {
            Readable::Free(permit) => Ok(permit.cleared()),
            Readable::Nothing(held) => Err(held.stopped.map(|stopped| stopped.first)),
        }
    }

    #[test]
    fn readable_is_nothing_after_any_stop_without_a_store_if_holding_is_on() {
        let (stopped, other) = (stopped_on(&[2]), stopped_on(&[]));

        // Also if it's on only since after the stop, or if there's no telling.
        for setting in [
            Ok(Some(day(1))),
            Ok(Some(day(9))),
            Err(Arc::new(NoHome.into())),
        ] {
            assert_eq!(read_alone(&setting, &stopped), Err(Some(day(2))));
            assert_eq!(read_alone(&setting, &other), Ok(None));
        }

        assert_eq!(read_alone(&Ok(None), &stopped), Ok(None));
    }

    #[test]
    fn readable_goes_by_the_log_of_a_store() {
        let read = |store: &AllLogs, setting, days: &[u32]| {
            read(store, &setting, &stopped_on(days)).unwrap()
        };
        let held = store(&[Some(&[switch_on(1), mark(2, "contaminated")])]);
        let cleared = store(&[Some(&cleared_on(3))]);

        assert_eq!(read(&held, Ok(None), &[2]), Err(Some(day(2))));
        assert_eq!(read(&cleared, Ok(None), &[2]), Ok(Some(day(3))));

        // A new stop, which nothing has recorded.
        assert_eq!(read(&cleared, Ok(None), &[2, 4]), Err(Some(day(4))));

        // A store that has nothing of it, with a switch-on here after the stop, and before it. If
        // the setting can't be read, the stop could be from after it.
        for store in [store(&[Some(&[])]), store(&[])] {
            assert_eq!(read(&store, Ok(Some(day(9))), &[2]), Ok(None));
            assert_eq!(read(&store, Ok(Some(day(1))), &[2]), Err(Some(day(2))));
            assert_eq!(
                read(&store, Err(Arc::new(NoHome.into())), &[2]),
                Err(Some(day(2)))
            );
        }
    }

    #[test]
    fn readable_is_nothing_over_a_line_that_cant_be_read() {
        let lines = [
            testing::prompt("m1", 2),
            r#"{"type": "assis"#.to_owned(),
            testing::prompt("m3", 3),
        ];
        let session = Session::new(&[&lines]);
        let empty = store(&[Some(&[])]);
        let (on, off) = (Ok(Some(day(1))), Ok(None));

        assert_eq!(read(&empty, &on, &session).unwrap(), Err(Some(day(2))));
        assert_eq!(read_alone(&on, &session), Err(Some(day(2))));
        assert_eq!(read(&empty, &off, &session).unwrap(), Ok(None));
        assert_eq!(read_alone(&off, &session), Ok(None));
    }

    /// It can have gone on in another transcript since somebody marked it by the first one's ID.
    #[test]
    fn readable_as_goes_by_marks_on_any_of_its_ids() {
        let sessions = tempfile::tempdir().unwrap();
        testing::write(
            &sessions.path().join("account/workspace/local_1.json"),
            r#"{"sessionId":"local_1","cliSessionId":"t2","priorCliSessionIds":["t1"]}"#,
        );
        let id = |text: &str| Id::parse(text).unwrap();
        let session = Records::Directory(sessions.path().to_path_buf())
            .find(&id("local_1"))
            .unwrap();

        let read = |given: &str, lines: &[String]| {
            let store = store(&[Some(lines)]);
            let holding = Holding::in_store(&Ok(None), &store);
            let stopped = stopped_on(&[2]);
            let history = stopped.history();

            match readable_as(Some(&store), &holding, &id(given), &session, &history).unwrap() {
                Readable::Free(permit) => Ok(permit.cleared()),
                Readable::Nothing(held) => Err((
                    held.id.to_string(),
                    held.stopped.map(|stopped| stopped.first),
                )),
            }
        };
        let [earlier, later] = [cleared_on(3), cleared_on(5)];
        let held = [switch_on(1), mark(2, "contaminated")];
        let held_by = |id: &str| Err((id.to_owned(), Some(day(2))));

        // The first is on the session's own ID.
        for (marks, expected) in [
            ([&earlier[..], &later[..], &[]], Ok(Some(day(5)))),
            ([&earlier, &[], &later], Ok(Some(day(5)))),
            ([&later, &earlier, &earlier], Ok(Some(day(5)))),
            ([&earlier, &held, &later], held_by("t1")),
            ([&earlier, &later, &held], held_by("t2")),
            ([&held, &earlier, &held], held_by("local_1")),
            // The stop that was cleared is in the transcripts, too.
            ([&earlier, &[], &[]], Ok(Some(day(3)))),
        ] {
            let lines: Vec<String> = ["local_1", "t1", "t2"]
                .iter()
                .zip(marks)
                .flat_map(|(id, lines)| lines.iter().map(|line| line.replace("local_1", id)))
                .collect();

            for given in ["local_1", "t1", "t2"] {
                assert_eq!(read(given, &lines), expected, "{given}");
            }
        }

        // Another record of the session has that one.
        let of_other = held.map(|line| line.replace("local_1", "t3"));
        let lines = [&earlier[..], &of_other].concat();

        assert_eq!(read("t3", &lines), held_by("t3"));
    }

    #[test]
    fn readable_goes_by_every_log_with_a_mark() {
        let held = [switch_on(1), mark(2, "contaminated")];
        let cleared = cleared_on(3);

        for store in [
            store(&[Some(&cleared), Some(&held), Some(&[])]),
            store(&[Some(&held), Some(&cleared), Some(&[])]),
        ] {
            assert_eq!(
                read(&store, &Ok(None), &stopped_on(&[2])).unwrap(),
                Err(Some(day(2)))
            );
        }
    }

    #[test]
    fn readable_gives_the_earliest_stop_of_any_log() {
        // Each log has the reply of the fourth, and only one still has that of the second.
        let (cleared, held) = (cleared_on(3), [switch_on(1), mark(2, "contaminated")]);

        for logs in [
            [Some(&cleared[..]), Some(&held[..])],
            [Some(&held[..]), Some(&cleared[..])],
        ] {
            assert_eq!(
                read(&store(&logs), &Ok(None), &stopped_on(&[2, 4])).unwrap(),
                Err(Some(day(2)))
            );
        }
    }

    #[test]
    fn readable_goes_by_the_earliest_switch_on() {
        let marked = &cleared_on(3)[1..];
        let (early, late) = ([switch_on(1)], [switch_on(9)]);

        for (store, setting) in [
            (store(&[Some(&early), Some(marked), Some(&late)]), Ok(None)),
            (store(&[Some(&late), Some(marked), Some(&early)]), Ok(None)),
            (store(&[Some(&early), Some(marked)]), Ok(Some(day(9)))),
            (store(&[Some(&late), Some(marked)]), Ok(Some(day(1)))),
        ] {
            assert_eq!(
                read(&store, &setting, &stopped_on(&[2, 4])).unwrap(),
                Err(Some(day(4)))
            );
        }
    }

    #[test]
    fn readable_goes_by_the_latest_clear() {
        for days in [[3, 5], [5, 3]] {
            let logs = days.map(cleared_on);
            let store = store(&[Some(&logs[0]), Some(&logs[1])]);

            assert_eq!(
                read(&store, &Ok(None), &stopped_on(&[2])).unwrap(),
                Ok(Some(day(5)))
            );
        }
    }

    #[test]
    fn readable_fails_if_any_log_cant_be_read() {
        let cleared = cleared_on(3);

        for store in [
            store(&[None]),
            store(&[Some(&[]), None]),
            store(&[Some(&cleared), None]),
        ] {
            assert!(read(&store, &Ok(None), &stopped_on(&[])).is_err());
        }
    }
}
