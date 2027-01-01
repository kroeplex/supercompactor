//! Marks, and logs with them, that can't be read: whatever could be a mark holds its session, and
//! a command that can't tell which session that is fails.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::record;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;
use supercompactor_conformance::store::Store;

/// A mark that can't be read stands until a person clears it, with what can be read of it, even
/// if its stop was before the switch-on.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_holds_for_an_unreadable_mark() {
    let stop = |fields| record::with(marks::stop("r1", "12:00", "t1"), &fields);
    let evidence = |items: &[serde_json::Value]| serde_json::json!({ "evidence": items });

    let newer_kind = stop(serde_json::json!({"kind": "tool-result"}));
    let timeless = stop(serde_json::json!({"time": null}));
    let nameless = stop(serde_json::json!({"message": null}));
    let whole = stop(serde_json::json!({}));

    // As it was before marks had reasons.
    let earlier = serde_json::json!({
        "type": "flagged",
        "reason": null,
        "state": "quarantined",
        "evidence": null,
        "refusals": [whole],
    });

    let since_the_stop = "2026-12-01T11:00:00Z";
    let since_ever = "1970-01-01T00:00:00Z";

    let cases = [
        (serde_json::json!({"state": "quarantined"}), since_the_stop),
        (serde_json::json!({"title": null}), since_the_stop),
        (serde_json::json!({"time": "soon"}), since_the_stop),
        (evidence(&[newer_kind]), since_the_stop),
        (evidence(&[timeless]), since_ever),
        (evidence(&[nameless]), since_the_stop),
        (evidence(&[whole, "r2".into()]), since_ever),
        (serde_json::json!({"evidence": "r1"}), since_ever),
        (earlier, since_the_stop),
    ];

    for (fields, start) in cases {
        Harness::test(|harness| {
            let store = Store::new(harness);
            let mark = marks::mark("12:00", &fields);
            let log = record::lines(&[mark, marks::summary("during", "12:30")]);
            store.commit_log("alpha", &log);

            assert!(!store.is_held(), "{fields}");

            harness.set_env(marks::HOLDING, "2026-12-02T00:00:00Z");
            let marks = store.marks();

            assert_eq!(marks[0]["session"], "local_1", "{fields}");
            assert_eq!(marks[0]["held"], true, "{fields}");
            assert_eq!(marks[0]["unreadable"], true, "{fields}");
            assert_eq!(
                marks[0]["holds"],
                serde_json::json!([{"start": start, "end": null}]),
                "{fields}"
            );
            assert_eq!(
                store.shown(),
                [(
                    "contaminated_refusal_local_1".to_owned(),
                    "needs_user".to_owned()
                )],
                "{fields}"
            );

            store.decide("clear", &[]).assert_code(0);

            assert_eq!(store.state(), ("cleared".to_owned(), false), "{fields}");
        });
    }
}

/// A mark whose own time can't be read comes after the ones before it in the log, so it isn't
/// taken for one that was cleared.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_holds_for_a_mark_without_a_time_after_a_clear() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let clear =
            serde_json::json!({"state": "cleared", "time": session::at("13:00"), "by": "Sam"});
        let timeless = serde_json::json!({
            "time": "soon",
            "evidence": [marks::stop("r2", "15:00", "t1")],
        });
        store.commit_log(
            "alpha",
            &record::lines(&[
                marks::mark("12:00", &serde_json::json!({})),
                marks::mark("12:00", &clear),
                marks::mark("15:00", &timeless),
            ]),
        );

        assert_eq!(store.state(), ("contaminated".to_owned(), true));
    });
}

/// A scan that finds an older stop doesn't end what an unreadable mark holds.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_leaves_an_unreadable_mark_standing() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-02T00:00:00Z");

        let store = Store::new(harness);
        let newer = marks::mark("12:00", &serde_json::json!({"state": "quarantined"}));
        store.commit_log("alpha", &record::lines(&[newer]));
        let session = Session::new(harness, "local_1", &[session::stopped("r2", "12:02")]);

        assert!(store.has_change(session.id()));
        assert_eq!(store.state(), ("contaminated".to_owned(), true));
    });
}

/// A clear that can't be read may not be one.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_holds_despite_an_unreadable_clear() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let clear = serde_json::json!({"state": "cleared", "by": "Sam", "title": null});
        store.commit_log(
            "alpha",
            &record::lines(&[
                marks::mark("12:00", &serde_json::json!({})),
                marks::mark("13:00", &clear),
            ]),
        );

        assert_eq!(store.state(), ("contaminated".to_owned(), true));
    });
}

/// Half an emoji, as a program that cuts text to a length leaves, doesn't keep a mark from
/// being read or cleared.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_ends_a_mark_with_half_a_character() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let stop = marks::stop("HALF", "12:00", "t1");
        let mark = marks::mark(
            "12:00",
            &serde_json::json!({"evidence": [stop], "note": "HALF"}),
        );
        store.commit_log(
            "alpha",
            &record::lines(&[mark]).replace("HALF", "cut \\ud83d"),
        );

        assert_eq!(store.marks()[0]["evidence"][0]["message"], "cut \u{fffd}");

        store.decide("clear", &[]).assert_code(0);

        assert_eq!(store.state().0, "cleared");
    });
}

/// When there's no telling which session a mark is on, or whether a line is one, every command
/// that reads marks fails, rather than leaving it out.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_and_others_fail_on_a_line_they_cant_place() {
    let with_session = |session: serde_json::Value| {
        let mark = marks::mark("12:00", &serde_json::json!({ "session": session }));

        format!("{mark}\n")
    };
    let faults = [
        with_session(serde_json::json!(null)),
        with_session(" ".into()),
        "{\"type\": \"contam\n".to_owned(),
        "[1]\n".to_owned(),
        // A write that was cut short.
        "{\"type\": \"contam".to_owned(),
    ];

    for fault in faults {
        Harness::test(|harness| {
            let store = Store::new(harness);
            let session = Session::new(harness, "local_1", &[session::stopped("r1", "12:01")]);
            let mark = marks::mark("12:00", &serde_json::json!({}));
            store.commit_log("alpha", &format!("{mark}\n{fault}"));

            let list = store.run(&["contamination", "list"], &["--json"]);

            list.assert_code(1);
            store.run(&["snapshot"], &[]).assert_code(1);
            store.scan(session.id(), &[]).assert_code(1);
            store.decide("clear", &[]).assert_code(1);
            store.decide("hold", &[]).assert_code(1);
        });
    }
}

/// A log whose contents git has lost isn't an empty one.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_and_snapshot_fail_on_a_lost_log() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[marks::mark("12:00", &serde_json::json!({}))]);
        let blob = store.git(&["rev-parse", "main:alpha/log.jsonl"]);
        let (directory, name) = blob.split_at(2);
        std::fs::remove_file(store.path().join(".git/objects").join(directory).join(name))
            .expect("removing a git object");

        store
            .run(&["contamination", "list"], &["--json"])
            .assert_code(1);
        store.run(&["snapshot"], &[]).assert_code(1);
    });
}

/// A branch that git can't read may have a mark.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_and_snapshot_fail_on_a_broken_branch() {
    Harness::test(|harness| {
        let laptop = Store::on_branch(harness, "laptop");
        let studio = Store::on_branch(harness, "studio");
        laptop.append(&[marks::summary("during", "12:30")]);
        studio.append(&[marks::mark("12:00", &serde_json::json!({}))]);
        laptop.fetch(&studio, "studio");

        assert_eq!(laptop.marks().len(), 1);

        std::fs::write(laptop.path().join(".git/refs/heads/studio"), "0123\n")
            .expect("breaking a branch");

        laptop
            .run(&["contamination", "list"], &["--json"])
            .assert_code(1);
        laptop.run(&["snapshot"], &[]).assert_code(1);
    });
}
