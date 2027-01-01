//! What may be read of a session: nothing while a mark holds it, and once a person cleared
//! that, only what came since.

use std::collections::BTreeMap;

use chrono::DateTime;
use chrono::Utc;

use crate::history::History;
use crate::holding::Setting;
use crate::id::Id;
use crate::log::Log;
use crate::marks::Doubt;
use crate::marks::Marks;
use crate::marks::Verdict;
use crate::name::Subject;
use crate::scan;
use crate::time::Moment;

/// The logs of a store that tell whether a session is held.
#[derive(Debug)]
pub struct Logs<'a> {
    /// Those that it's judged by. It's held if it is by any of them.
    judging: Vec<&'a Log>,

    /// When holding was switched on, if one of the logs says so that count by their subject.
    switched_on: Option<DateTime<Utc>>,
}

impl<'a> Logs<'a> {
    /// What the logs of a store say of `session`. It goes by those with a mark on it, whatever
    /// their subject, and those that can't be read in full, as they could have one. If there are
    /// none, it goes by the subject's, or without one that's known, by all of them. Since when
    /// holding is on is always up to the latter.
    pub fn of(session: &Id, logs: &'a BTreeMap<&Subject, Log>, subject: Option<&Subject>) -> Self {
        let name = scan::name(session);

        let of_subject: Vec<&Log> = match subject.and_then(|subject| logs.get(subject)) {
            Some(log) => vec![log],
            None => logs.values().collect(),
        };

        let marked: Vec<&Log> = logs
            .values()
            .filter(|log| {
                let (_, unreadable) = log.legible();

                unreadable.is_some() || Marks::new(log, &Ok(None)).is_marked(&name)
            })
            .collect();

        Self {
            switched_on: of_subject
                .iter()
                .filter_map(|log| Marks::new(log, &Ok(None)).switched_on())
                .min(),
            judging: if marked.is_empty() {
                of_subject
            } else {
                marked
            },
        }
    }
}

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

/// What may be read of a session.
#[derive(Clone, Copy, Debug)]
pub enum Readable<'a> {
    /// All that came since a person last cleared it, if that was ever needed.
    Free(Permit<'a>),

    /// Nothing, as it's held. The time is that of its first stop, if it's known.
    Nothing(Option<DateTime<Utc>>),
}

/// A log that can't be read could have a mark on any session.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("there's no telling whether the session is held: {0}")]
pub struct Untold(String);

/// What may be read of a session, by the logs of a store, or without one, by its transcripts
/// alone. A stop in those counts also if nothing has recorded it.
pub fn readable<'a>(
    logs: Option<&Logs<'_>>,
    setting: &Setting,
    session: &Id,
    history: &'a History<'a>,
) -> Result<Readable<'a>, Untold> {
    let nothing_known = Log::default();
    let name = scan::name(session);

    // Any stop holds if there's no telling since when it would, or without a store, what a person
    // decided.
    let since = match (logs, setting) {
        (Some(logs), Ok(set)) => logs.switched_on.into_iter().chain(*set).min(),
        (None, Ok(None)) => None,
        (None, Ok(Some(_))) | (_, Err(_)) => Some(DateTime::<Utc>::MIN_UTC),
    };
    let setting = Ok(since);

    let mut stopped = None;
    let mut is_held = false;
    let mut cleared = None;

    let logs = match logs {
        Some(logs) if !logs.judging.is_empty() => logs.judging.as_slice(),
        _ => &[&nothing_known],
    };

    for log in logs {
        let mut marks = Marks::new(log, &setting);

        // What's found is only judged here. A scan records it.
        let _ = scan::scan(&mut marks, session, history, None, Moment::now());

        match marks.judge(&name) {
            Verdict::Held {
                doubt: Some(Doubt::Log(error)),
            } => return Err(Untold(error.to_string())),
            Verdict::Held { .. } => {
                is_held = true;
                stopped = stopped.into_iter().chain(marks.first_stop(&name)).min();
            }
            Verdict::Free { from } => cleared = cleared.max(from),
        }
    }

    Ok(if is_held {
        Readable::Nothing(stopped)
    } else {
        Readable::Free(Permit { history, cleared })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::LazyLock;

    use crate::environment::NoHome;
    use crate::log::OfBranch;
    use crate::log::UnreadableLog;
    use crate::testing;
    use crate::testing::Session;
    use crate::time;

    /// The subjects that a store has logs of.
    static SUBJECTS: LazyLock<[Subject; 3]> =
        LazyLock::new(|| ["alpha", "beta", "gamma"].map(|name| Subject::parse(name).unwrap()));

    type Store = BTreeMap<&'static Subject, Log>;

    /// From when on a session may be read, or if it's held, when it was first stopped.
    type Read = Result<Option<DateTime<Utc>>, Option<DateTime<Utc>>>;

    /// A store with these logs, of `alpha`, `beta` and `gamma`. Each is its lines, or `None` if it
    /// can't be read.
    fn store(logs: &[Option<&[String]>]) -> Store {
        let log = |lines: &Option<&[String]>| {
            Log::new(vec![OfBranch {
                name: "main".into(),
                contents: lines
                    .map(|lines| lines.join("\n").into_bytes())
                    .ok_or_else(|| UnreadableLog::Branch("gone".to_owned())),
            }])
        };

        SUBJECTS.iter().zip(logs.iter().map(log)).collect()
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

    /// What may be read of `local_1`, by this store or without one, where the subject is said to
    /// be this.
    fn read_as(
        subject: Option<&str>,
        store: Option<&Store>,
        setting: &Setting,
        session: &Session,
    ) -> Result<Read, Untold> {
        let id = Id::parse("local_1").unwrap();
        let subject = subject.map(|name| Subject::parse(name).unwrap());
        let logs = store.map(|store| Logs::of(&id, store, subject.as_ref()));

        match readable(logs.as_ref(), setting, &id, &session.history())? {
            Readable::Free(permit) => Ok(Ok(permit.cleared())),
            Readable::Nothing(stopped) => Ok(Err(stopped)),
        }
    }

    /// The same for the subject `alpha`.
    fn read(store: Option<&Store>, setting: &Setting, session: &Session) -> Read {
        read_as(Some("alpha"), store, setting, session).unwrap()
    }

    #[test]
    fn readable_is_nothing_after_any_stop_without_a_store_if_holding_is_on() {
        let (stopped, other) = (stopped_on(&[2]), stopped_on(&[]));
        let nothing = Err(Some(day(2)));
        let all = Ok(None);

        // Also if it's on only since after the stop, or if there's no telling.
        for setting in [Ok(Some(day(1))), Ok(Some(day(9))), Err(NoHome.into())] {
            assert_eq!(read(None, &setting, &stopped), nothing);
            assert_eq!(read(None, &setting, &other), all);
        }

        assert_eq!(read(None, &Ok(None), &stopped), all);
    }

    #[test]
    fn readable_goes_by_the_log_of_a_store() {
        let session = stopped_on(&[2]);
        let held = store(&[Some(&[switch_on(1), mark(2, "contaminated")])]);
        let cleared = store(&[Some(&cleared_on(3))]);

        assert_eq!(read(Some(&held), &Ok(None), &session), Err(Some(day(2))));
        assert_eq!(read(Some(&cleared), &Ok(None), &session), Ok(Some(day(3))));

        // A new stop, which nothing has recorded.
        assert_eq!(
            read(Some(&cleared), &Ok(None), &stopped_on(&[2, 4])),
            Err(Some(day(4)))
        );

        // A store that has nothing of it, with a switch-on here after the stop, and before it.
        for store in [store(&[Some(&[])]), store(&[])] {
            let read = |day_on| read(Some(&store), &Ok(Some(day(day_on))), &session);

            assert_eq!(read(9), Ok(None));
            assert_eq!(read(1), Err(Some(day(2))));
        }

        // If the setting can't be read, a stop could be from after it.
        let empty = store(&[Some(&[])]);

        assert_eq!(
            read(Some(&empty), &Err(NoHome.into()), &session),
            Err(Some(day(2)))
        );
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

        for store in [Some(&empty), None] {
            let read = |setting| read(store, &setting, &session);

            assert_eq!(read(Ok(Some(day(1)))), Err(Some(day(2))));
            assert_eq!(read(Ok(None)), Ok(None));
        }
    }

    #[test]
    fn readable_goes_by_every_log_with_a_mark_whatever_the_subject_is_said_to_be() {
        let held = [switch_on(1), mark(2, "contaminated")];
        let cleared = cleared_on(3);

        for store in [
            store(&[Some(&cleared), Some(&held), Some(&[])]),
            store(&[Some(&held), Some(&cleared), Some(&[])]),
        ] {
            for subject in [
                None,
                Some("alpha"),
                Some("beta"),
                Some("gamma"),
                Some("delta"),
            ] {
                assert_eq!(
                    read_as(subject, Some(&store), &Ok(None), &stopped_on(&[2])).unwrap(),
                    Err(Some(day(2)))
                );
            }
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
                read_as(None, Some(&store), &setting, &stopped_on(&[2, 4])).unwrap(),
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
                read(Some(&store), &Ok(None), &stopped_on(&[2])),
                Ok(Some(day(5)))
            );
        }
    }

    #[test]
    fn readable_goes_by_the_subjects_switch_on_though_another_has_the_mark() {
        let store = store(&[Some(&[switch_on(1)]), Some(&cleared_on(3)[1..])]);
        let read =
            |subject| read_as(subject, Some(&store), &Ok(None), &stopped_on(&[2, 4])).unwrap();

        for subject in [None, Some("alpha"), Some("gamma")] {
            assert_eq!(read(subject), Err(Some(day(4))));
        }

        // For this one, it was never switched on.
        assert_eq!(read(Some("beta")), Ok(None));
    }

    #[test]
    fn readable_fails_if_any_log_cant_be_read() {
        let cleared = cleared_on(3);

        for store in [
            store(&[None]),
            store(&[Some(&[]), None]),
            store(&[Some(&cleared), None]),
        ] {
            for subject in [None, Some("alpha"), Some("beta")] {
                assert!(read_as(subject, Some(&store), &Ok(None), &stopped_on(&[])).is_err());
            }
        }
    }
}
