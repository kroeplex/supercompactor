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

/// What may be read of a session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Readable {
    /// What came from this time on, when a person last cleared it, or all of it without one.
    From(Option<DateTime<Utc>>),

    /// Nothing, as it's held. The time is that of its first stop, if it's known.
    Nothing(Option<DateTime<Utc>>),
}

/// A log that can't be read could have a mark on any session.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("there's no telling whether the session is held: {0}")]
pub struct Untold(String);

/// What may be read of a session, by the logs of a store, or without one, by its transcripts
/// alone. A stop in those counts also if nothing has recorded it.
pub fn readable(
    logs: Option<&Logs<'_>>,
    setting: &Setting,
    session: &Id,
    history: &History<'_>,
) -> Result<Readable, Untold> {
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
    let mut from = None;

    let logs = match logs {
        Some(logs) if !logs.judging.is_empty() => logs.judging.as_slice(),
        _ => &[&nothing_known],
    };

    for log in logs {
        let mut marks = Marks::new(log, &setting);

        // What's found is only judged here. A scan records it.
        let _ = scan::scan(&mut marks, session, history, Moment::now());

        match marks.judge(&name) {
            Verdict::Held {
                doubt: Some(Doubt::Log(error)),
            } => return Err(Untold(error.to_string())),
            Verdict::Held { .. } => {
                is_held = true;
                stopped = stopped.into_iter().chain(marks.first_stop(&name)).min();
            }
            Verdict::Free { from: cleared } => from = from.max(cleared),
        }
    }

    Ok(if is_held {
        Readable::Nothing(stopped)
    } else {
        Readable::From(from)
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
    ) -> Result<Readable, Untold> {
        let id = Id::parse("local_1").unwrap();
        let subject = subject.map(|name| Subject::parse(name).unwrap());
        let logs = store.map(|store| Logs::of(&id, store, subject.as_ref()));

        readable(logs.as_ref(), setting, &id, &session.history())
    }

    /// The same for the subject `alpha`.
    fn read(store: Option<&Store>, setting: &Setting, session: &Session) -> Readable {
        read_as(Some("alpha"), store, setting, session).unwrap()
    }

    #[test]
    fn readable_is_nothing_after_any_stop_without_a_store_if_holding_is_on() {
        let (stopped, other) = (stopped_on(&[2]), stopped_on(&[]));
        let nothing = Readable::Nothing(Some(day(2)));
        let all = Readable::From(None);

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

        assert_eq!(
            read(Some(&held), &Ok(None), &session),
            Readable::Nothing(Some(day(2)))
        );
        assert_eq!(
            read(Some(&cleared), &Ok(None), &session),
            Readable::From(Some(day(3)))
        );

        // A new stop, which nothing has recorded.
        assert_eq!(
            read(Some(&cleared), &Ok(None), &stopped_on(&[2, 4])),
            Readable::Nothing(Some(day(4)))
        );

        // A store that has nothing of it, with a switch-on here after the stop, and before it.
        for store in [store(&[Some(&[])]), store(&[])] {
            let read = |day_on| read(Some(&store), &Ok(Some(day(day_on))), &session);

            assert_eq!(read(9), Readable::From(None));
            assert_eq!(read(1), Readable::Nothing(Some(day(2))));
        }

        // If the setting can't be read, a stop could be from after it.
        let empty = store(&[Some(&[])]);

        assert_eq!(
            read(Some(&empty), &Err(NoHome.into()), &session),
            Readable::Nothing(Some(day(2)))
        );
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
                    Readable::Nothing(Some(day(2)))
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
                Readable::Nothing(Some(day(4)))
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
                Readable::From(Some(day(5)))
            );
        }
    }

    #[test]
    fn readable_goes_by_the_subjects_switch_on_though_another_has_the_mark() {
        let store = store(&[Some(&[switch_on(1)]), Some(&cleared_on(3)[1..])]);
        let read =
            |subject| read_as(subject, Some(&store), &Ok(None), &stopped_on(&[2, 4])).unwrap();

        for subject in [None, Some("alpha"), Some("gamma")] {
            assert_eq!(read(subject), Readable::Nothing(Some(day(4))));
        }

        // For this one, it was never switched on.
        assert_eq!(read(Some("beta")), Readable::From(None));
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
