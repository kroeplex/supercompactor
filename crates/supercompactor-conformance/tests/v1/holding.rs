//! Holding counts for the whole store, and so does a mark, whichever subject's log has it.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::record;
use supercompactor_conformance::session;

use crate::computer;
use crate::computer::Computer;
use crate::computer::SECRET;

/// This record as one of `beta`'s.
fn of_beta(record: serde_json::Value) -> serde_json::Value {
    record::with(record, &serde_json::json!({"subject": "beta"}))
}

/// A computer without the setting goes by any log in the store that says since when. The subject's
/// own log says it once the stop is recorded, which is all that the Python goes by.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_if_another_subjects_log_says_that_holding_is_on() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let stopped = session::stopped("r1", "12:04");
        computer
            .session
            .write(&[computer::entries(), vec![stopped]].concat());
        harness.set_env(marks::HOLDING, "");

        assert!(!computer.is_held());
        assert!(computer.turns().text().contains(SECRET));

        let switch_on = marks::switch_on("2026-12-01T00:00:00Z");
        computer.store.append(&[of_beta(switch_on)]);
        computer.assert_held("before a scan");

        assert!(computer.store.has_change("local_1"));
        assert!(computer.store.is_held());
        assert!(!computer.store.shows("work"));
        computer.assert_held("after a scan");

        let since = computer
            .store
            .read_field("enforce_from", &["--subject", "alpha"]);

        assert!(
            since.contains(&serde_json::json!("2026-12-01T00:00:00Z")),
            "{since:?}"
        );
    });
}

/// A log that says it, but not in a way that can be read, leaves open that it's since before any
/// stop.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn marked_session_is_held_if_another_subjects_log_is_unclear_about_since_when() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        harness.set_env(marks::HOLDING, "");
        let mark = marks::mark("12:02", &serde_json::json!({}));
        computer.store.append(&[mark]);

        assert!(!computer.is_held());

        let switch_on = of_beta(marks::switch_on("soon"));
        computer
            .store
            .commit_log("beta", &record::lines(&[switch_on]));
        computer.assert_held("unclear");

        assert!(computer.store.is_held());
        assert!(!computer.store.shows("work"));
    });
}

/// A session can move from one subject to another, and its mark stays in the earlier one's log.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_by_another_subjects_mark() {
    let standing = || marks::mark("12:02", &serde_json::json!({}));
    let cleared = marks::mark(
        "12:02",
        &serde_json::json!({"state": "cleared", "by": "Sam"}),
    );
    let of_another_reason = serde_json::json!({
        "state": "cleared",
        "by": "Sam",
        "reason": "leak",
        "topic": "contaminated_leak_local_1",
    });

    for (own, records) in [
        ("none", vec![]),
        ("a cleared one", vec![cleared]),
        (
            "a cleared one for another reason",
            vec![marks::mark("12:02", &of_another_reason)],
        ),
        ("one that holds it too", vec![standing()]),
    ] {
        Harness::test(|harness| {
            let computer = Computer::new(harness);
            computer
                .store
                .append(&[vec![of_beta(standing())], records].concat());

            computer.assert_held(own);

            let status = computer.status("alpha");
            let note = status["note"].as_str().unwrap_or_default();

            assert_eq!(computer::held(&status), [("local_1", true)], "{own}");
            assert!(note.contains("beta"), "{own}: {status}");
        });
    }
}

/// The next scan for this subject records the stop anew. Until then, only `status` has the session
/// held, and `turns` prints it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_over_a_stop_that_was_cleared_for_another_subject_alone() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let stopped = session::stopped("r1", "12:04");
        computer
            .session
            .write(&[computer::entries(), vec![stopped]].concat());
        let cleared = serde_json::json!({
            "state": "cleared",
            "by": "Sam",
            "evidence": [marks::stop("r1", "12:04", "t1")],
        });
        computer
            .store
            .append(&[of_beta(marks::mark("12:10", &cleared))]);

        assert!(computer.is_held());
        assert!(computer.store.has_change("local_1"));
        computer.assert_held("after a scan");
    });
}
