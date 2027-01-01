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

/// The logs in a store that tell whether a session is held: those with a mark on it, whatever
/// their subject. Without any, it's the given subject's, or else each of them, since a switch-on
/// in any could hold it.
pub fn relevant<'a>(
    logs: &'a BTreeMap<&Subject, Log>,
    subject: Option<&Subject>,
    session: &Id,
) -> Vec<&'a Log> {
    let name = scan::name(session);

    let marked: Vec<&Log> = logs
        .values()
        .filter(|log| Marks::new(log, &Ok(None)).is_marked(&name))
        .collect();

    match subject.and_then(|subject| logs.get(subject)) {
        _ if !marked.is_empty() => marked,
        Some(log) => vec![log],
        None => logs.values().collect(),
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

/// What may be read of a session, by the relevant logs of a store, or without one, by its
/// transcripts alone. A stop in those counts also if nothing has recorded it.
pub fn readable(
    logs: Option<&[&Log]>,
    setting: &Setting,
    session: &Id,
    history: &History<'_>,
) -> Result<Readable, Untold> {
    let nothing_known = Log::default();
    let name = scan::name(session);

    // Without a store, there's no telling what a person decided, so any stop holds.
    let any_stop: Setting = Ok(Some(DateTime::<Utc>::MIN_UTC));
    let setting = match (logs, setting) {
        (Some(_), _) | (None, Ok(None)) => setting,
        (None, _) => &any_stop,
    };

    let mut stopped = None;
    let mut is_held = false;
    let mut from = None;

    let logs = logs.filter(|logs| !logs.is_empty());

    for log in logs.unwrap_or(&[&nothing_known]) {
        let mut marks = Marks::new(log, setting);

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

    use crate::environment::NoHome;
    use crate::log::OfBranch;
    use crate::log::UnreadableLog;
    use crate::testing;
    use crate::testing::Session;
    use crate::time;

    /// The log that one branch has as these lines.
    fn log(lines: &[String]) -> Log {
        Log::new(vec![OfBranch {
            name: "main".into(),
            contents: Ok(lines.join("\n").into_bytes()),
        }])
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

    /// A record that marked sessions are held since the first.
    fn switch_on() -> String {
        concat!(
            r#"{"time":"2026-12-01T12:00:00Z","subject":"alpha","type":"holding","topic":"holding""#,
            r#","title":"On","text":"On.","audience":"team","enforce_from":"2026-12-01T12:00:00Z"}"#
        )
        .to_owned()
    }

    /// What may be read of `local_1`, by these logs, or without a store.
    fn read(logs: Option<&[&Log]>, setting: &Setting, session: &Session) -> Readable {
        let id = Id::parse("local_1").unwrap();

        readable(logs, setting, &id, &session.history()).unwrap()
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
    fn readable_goes_by_the_logs_of_a_store() {
        let session = stopped_on(&[2]);
        let held = log(&[switch_on(), mark(2, "contaminated")]);
        let cleared = log(&[switch_on(), mark(2, "contaminated"), mark(3, "cleared")]);
        let empty = log(&[]);

        assert_eq!(
            read(Some(&[&held]), &Ok(None), &session),
            Readable::Nothing(Some(day(2)))
        );
        assert_eq!(
            read(Some(&[&cleared]), &Ok(None), &session),
            Readable::From(Some(day(3)))
        );

        // A new stop, which nothing has recorded.
        assert_eq!(
            read(Some(&[&cleared]), &Ok(None), &stopped_on(&[2, 4])),
            Readable::Nothing(Some(day(4)))
        );

        // A store that has nothing of it, with a switch-on here after the stop, and before it.
        for logs in [&[&empty][..], &[]] {
            let read = |day_on| read(Some(logs), &Ok(Some(day(day_on))), &session);

            assert_eq!(read(9), Readable::From(None));
            assert_eq!(read(1), Readable::Nothing(Some(day(2))));
        }

        // Any log that holds it is enough.
        assert_eq!(
            read(Some(&[&cleared, &held, &empty]), &Ok(None), &session),
            Readable::Nothing(Some(day(2)))
        );
    }

    #[test]
    fn readable_fails_if_a_log_cant_be_read() {
        let broken = Log::new(vec![OfBranch {
            name: "main".into(),
            contents: Err(UnreadableLog::Branch("gone".to_owned())),
        }]);
        let id = Id::parse("local_1").unwrap();
        let session = stopped_on(&[]);

        assert!(readable(Some(&[&broken]), &Ok(None), &id, &session.history()).is_err());
    }

    #[test]
    fn relevant_finds_a_mark_whatever_the_subject_is_said_to_be() {
        let subjects = ["alpha", "beta"].map(|name| Subject::parse(name).unwrap());
        let logs = BTreeMap::from([
            (&subjects[0], log(&[mark(2, "contaminated")])),
            (&subjects[1], log(&[switch_on()])),
        ]);

        let found = |subject: Option<&str>, session: &str| {
            let subject = subject.map(|name| Subject::parse(name).unwrap());
            let session = Id::parse(session).unwrap();
            let relevant = relevant(&logs, subject.as_ref(), &session);

            logs.iter()
                .filter(|(_, log)| relevant.iter().any(|found| std::ptr::eq(*found, *log)))
                .map(|(subject, _)| subject.as_str())
                .collect::<Vec<&str>>()
        };

        for subject in [None, Some("alpha"), Some("beta"), Some("gamma")] {
            assert_eq!(found(subject, "local_1"), ["alpha"], "{subject:?}");
        }

        assert_eq!(found(Some("beta"), "local_2"), ["beta"]);
        assert_eq!(found(Some("gamma"), "local_2"), ["alpha", "beta"]);
        assert_eq!(found(None, "local_2"), ["alpha", "beta"]);
    }
}
