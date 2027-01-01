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

/// A computer without the setting goes by any log in the store that says since when. The subject's own
/// log says it once the stop is recorded, which is all that the Python goes by.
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

/// A session can move from one subject to another, and its mark stays in the earlier one's log.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_by_another_subjects_mark() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let mark = marks::mark("12:02", &serde_json::json!({}));

        computer.store.append(&[of_beta(mark)]);
        computer.assert_held("marked by beta");

        let status = computer.status("alpha");

        assert!(
            status["note"]
                .as_str()
                .is_some_and(|note| note.contains("beta")),
            "{status}"
        );
    });
}
