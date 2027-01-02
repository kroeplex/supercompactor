//! Holding counts for the whole store, and so does a mark, whichever subject's log has it.

use supercompactor_conformance::drive;
use supercompactor_conformance::drive::Driven;
use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::record;
use supercompactor_conformance::session;
use supercompactor_conformance::state::States;
use supercompactor_conformance::store::Store;

use crate::computer;
use crate::computer::Computer;
use crate::computer::SECRET;

/// This record as one of `beta`'s.
fn of_beta(record: serde_json::Value) -> serde_json::Value {
    record::with(record, &serde_json::json!({"subject": "beta"}))
}

/// What `alpha`'s log has after `hold_for_beta`, and whether each may be shown.
const AROUND_A_HOLD: [(&str, bool); 7] = [
    ("before_it", true),
    ("during_it", false),
    ("during_it_in_common", false),
    ("during_it_elsewhere", true),
    ("as_it_ended", true),
    ("after_it", true),
    ("during_it_somewhere", false),
];

/// Adds what was recorded before, during and after a hold of `local_1` by a mark of `beta`. Only
/// `beta`'s records say that one of `alpha`'s is of a transcript that `local_1` had too, and that
/// another is of a session that never was held. One doesn't say what transcript it's of.
fn hold_for_beta(store: &Store<'_>) {
    let cleared = serde_json::json!({"state": "cleared", "time": session::at("14:00")});
    let mark = marks::mark("12:00", &serde_json::json!({}));

    let summary = |topic: &str, clock: &str, source: serde_json::Value| {
        let fields = serde_json::json!({"source": source});

        record::with(marks::summary(topic, clock), &fields)
    };
    let of = |transcript: &str, session: &str| {
        serde_json::json!({
            "transcript": transcript,
            "session": session,
        })
    };

    store.append(&[
        marks::summary("before_it", "10:00"),
        marks::summary("during_it", "13:00"),
        summary("during_it_in_common", "13:01", of("t9", "local_2")),
        summary(
            "during_it_elsewhere",
            "13:02",
            serde_json::json!({"transcript": "t5"}),
        ),
        marks::summary("as_it_ended", "14:00"),
        marks::summary("after_it", "15:00"),
        of_beta(summary("of_the_held_one", "10:00", of("t9", "local_1"))),
        of_beta(summary("of_another", "10:00", of("t5", "local_5"))),
        of_beta(mark.clone()),
        of_beta(record::with(mark, &cleared)),
    ]);

    // `append` refuses such a record.
    let nowhere = summary(
        "during_it_somewhere",
        "13:03",
        serde_json::json!({"session": "local_5"}),
    );
    let log = std::fs::read_to_string(store.log("alpha")).expect("the subject has a log");

    store.commit_log("alpha", &(log + &record::lines(&[nowhere])));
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

/// The record could be on what the model was stopped for, whoever noticed that.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn record_stays_hidden_that_was_made_while_another_subjects_mark_held_its_session() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        hold_for_beta(&store);

        assert_eq!(
            AROUND_A_HOLD.map(|(topic, _)| (topic, store.shows(topic))),
            AROUND_A_HOLD
        );

        let hidden: Vec<bool> = store
            .succeed(&["log"], &["--subject", "alpha"])
            .json_lines()
            .iter()
            .map(|line| line["hidden"] == true)
            .collect();

        assert_eq!(hidden, AROUND_A_HOLD.map(|(_, is_shown)| !is_shown));
    });
}

/// Whether one of these marks, as `contamination list` and `status` have them, tells a program to
/// leave out a record that `read` printed: it's from a hold, and from one of the mark's transcripts
/// or an unknown one.
fn is_dropped(record: &serde_json::Value, marks: &[serde_json::Value]) -> bool {
    // These are all in UTC and to the second, so their text has the same order.
    let written = record["time"].as_str();
    let transcript = &record["source"]["transcript"];

    marks.iter().any(|mark| {
        let transcripts = mark["transcripts"].as_array().expect("it has transcripts");
        let mut holds = mark["holds"].as_array().expect("it has holds").iter();

        (transcript.is_null() || transcripts.contains(transcript))
            && holds.any(|hold| {
                written >= hold["start"].as_str()
                    && (hold["end"].is_null() || written < hold["end"].as_str())
            })
    })
}

/// A program that reads the records as they're stored has only the marks to go by.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn marks_have_a_program_drop_the_same_records_that_log_hides() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        hold_for_beta(&store);

        // The mark is one of `beta`'s.
        let states = States::new(harness);
        states.add_driven("beta", "local_9");
        let status = states.status(&store, &["--subject", "beta"]).remove(0);
        let in_status = status["marks"].as_array().expect("the marks are an array");

        for marks in [&store.marks(), in_status] {
            let kept = store
                .read(&["--subject", "alpha"])
                .iter()
                .map(|entry| !is_dropped(&entry["record"], marks))
                .collect::<Vec<bool>>();

            assert_eq!(kept, AROUND_A_HOLD.map(|(_, is_shown)| is_shown));
        }
    });
}

/// What's missing could say that another transcript is a held session's.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_fails_if_another_subjects_log_cant_be_read() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        hold_for_beta(&store);
        let arguments = ["--subject", "beta"];

        store
            .run(&["contamination", "list"], &arguments)
            .assert_code(0);
        store.commit_log("alpha", r#"{"type": "contam"#);

        store
            .run(&["contamination", "list"], &arguments)
            .assert_code(1);
    });
}

#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_sends_no_record_that_was_made_while_another_subjects_mark_held_its_session() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        // Its turn came after the clear, so it may be read.
        let entries = [
            session::prompt("p1", "14:30", "Ask"),
            session::reply("m1", "14:31", "Answer"),
        ];
        let driven = Driven::new(harness, &entries, None);
        hold_for_beta(&driven.store);

        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("m1"));
        drive::stop(drive);

        let prompts = driven.prompts();

        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("Answer"), "{}", prompts[0]);
        assert_eq!(
            AROUND_A_HOLD.map(|(topic, _)| {
                let field = format!(r#""topic":"{topic}""#);

                (topic, prompts[0].contains(&field))
            }),
            AROUND_A_HOLD,
            "{}",
            prompts[0]
        );
    });
}

/// One broken file about a session that was held long ago doesn't keep every subject from being
/// summarized. What could be from that hold is left out, and a person who asks for it is told.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_goes_on_without_what_could_be_from_another_subjects_hold() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");
        harness.write_session_text("Claude", "account", "local_7", "{");

        let entries = [
            session::prompt("p1", "14:30", "Ask"),
            session::reply("m1", "14:31", "Answer"),
        ];
        let driven = Driven::new(harness, &entries, None);

        let mark = of_beta(marks::mark(
            "12:00",
            &serde_json::json!({
                "session": "local_7",
                "evidence": [marks::stop("r1", "12:00", "t7")],
            }),
        ));
        let cleared = serde_json::json!({"state": "cleared", "time": session::at("14:00")});

        driven.store.append(&[
            marks::summary("surely_not", "10:00"),
            marks::summary("possibly", "13:00"),
            mark.clone(),
            record::with(mark, &cleared),
        ]);

        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("m1"));
        drive::stop(drive);

        let prompts = driven.prompts();

        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("surely_not"), "{}", prompts[0]);
        assert!(!prompts[0].contains("possibly"), "{}", prompts[0]);

        for command in ["snapshot", "log"] {
            let finished = driven.store.run(&[command], &["--subject", "alpha"]);

            finished.assert_code(1);
            assert_eq!(finished.text(), "", "{command}");
            assert!(finished.stderr.contains("local_7.json"), "{command}");
        }
    });
}
