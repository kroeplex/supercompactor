//! `drive` tells more of what it does.

use supercompactor_conformance::drive;
use supercompactor_conformance::drive::Driven;
use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::session;

use crate::computer;

/// The script of a call that fails once there's a file `name` in the scratch directory.
fn fail_once(driven: &Driven<'_>, name: &str) -> String {
    format!("{} > /dev/null; exit 75", driven.answer_once(name))
}

/// The subject's state, and since when it has that.
fn look(driven: &Driven<'_>) -> (serde_json::Value, serde_json::Value) {
    let status = driven.states.status(&driven.store, &[]).remove(0);

    (status["state"].clone(), status["since"].clone())
}

/// When the last try failed.
fn failed_at(driven: &Driven<'_>) -> String {
    let error = driven.wait_for_file("driver-error");

    error.split(' ').next().unwrap_or_default().to_owned()
}

/// A subject that nobody has read for a day has to differ from one that has just failed, or that's
/// being restarted.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_has_status_say_since_when_it_failed_or_stopped() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &computer::entries(), None);
        driven.answer(1, "exit 75");
        driven.answer(2, &fail_once(&driven, "again"));
        driven.answer(3, &driven.answer_once("go"));

        let drive = driven.start(&[]);
        driven.wait_for_calls(2);
        let first = failed_at(&driven);

        assert_eq!(look(&driven), ("failing".into(), first.as_str().into()));

        harness.write("again", "");
        driven.wait_for_calls(3);
        let last = failed_at(&driven);

        assert_ne!(last, first);
        assert_eq!(look(&driven), ("failing".into(), first.as_str().into()));

        harness.write("go", "");
        driven.wait_for("driver-error", None);

        assert_eq!(look(&driven), ("ok".into(), serde_json::Value::Null));

        drive::stop(drive);
        let (state, since) = look(&driven);

        assert_eq!(state, "stopped");
        assert!(since.as_str() > Some(&last), "{since}");
    });
}

/// An account that runs out, comes back and runs out again fails twice, also for a subject that has
/// yet to catch up in between.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_ends_a_row_of_failures_while_it_catches_up() {
    Harness::test(|harness| {
        let turn = |number: usize| {
            [
                session::prompt(&format!("p{number}"), &format!("0{number}:30"), "Ask"),
                session::reply(&format!("a{number}"), &format!("0{number}:31"), "Answer"),
            ]
        };
        let turns: Vec<serde_json::Value> = (1..=4).flat_map(turn).collect();

        let driven = Driven::new(harness, &turns, Some("a1"));
        driven.answer(1, "exit 75");
        driven.answer(2, &driven.answer_once("go"));
        driven.answer(3, &fail_once(&driven, "again"));
        driven.answer(4, &driven.answer_once("end"));

        let drive = driven.start(&["--max-chars", "150"]);
        driven.wait_for_calls(2);
        let first = failed_at(&driven);

        assert_eq!(look(&driven), ("failing".into(), first.as_str().into()));

        harness.write("go", "");
        driven.wait_for_calls(3);

        // The third turn is the oldest now, and 15 minutes are the most that it may go unread.
        assert_eq!(
            look(&driven),
            ("behind".into(), "2026-12-01T03:46:00Z".into())
        );

        harness.write("again", "");
        driven.wait_for_calls(4);
        let second = failed_at(&driven);

        assert_ne!(second, first);
        assert_eq!(look(&driven), ("failing".into(), second.as_str().into()));

        harness.write("end", "");
        drive::stop(drive);
    });
}
