//! What `status` has of a subject's sessions, and what it and `turns` leave out after a clear.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::record;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;

use crate::computer;
use crate::computer::Computer;
use crate::computer::SECRET;

/// Any session that the subject ever had could be the one then, and so could be stopped.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_holds_every_session_if_the_current_one_is_unknown() {
    for (case, contents) in [
        ("empty", Some("")),
        ("not an ID", Some("../local_1")),
        ("unreadable", None),
    ] {
        Harness::test(|harness| {
            let computer = Computer::new(harness);

            match contents {
                Some(contents) => computer.states.write("alpha", "session", contents),
                None => computer::replace(&computer.states.path("alpha", "session")),
            }

            computer.states.add_driven("beta", "local_2");
            Session::new(harness, "local_2", &[session::prompt("p2", "12:00", "Hi")]);

            let cleared = serde_json::json!({
                "topic": "contaminated_refusal_local_0",
                "session": "local_0",
                "state": "cleared",
                "by": "Sam",
            });
            computer.store.append(&[marks::mark("12:02", &cleared)]);

            let states = harness.path("states");
            let states = states.to_str().expect("a scratch path is UTF-8");
            let finished = computer
                .store
                .run(&["status"], &["--states", states, "--json"]);

            // It prints the other subjects all the same.
            finished.assert_code(1);

            let statuses = finished.json();

            assert_eq!(statuses[0]["subject"], "alpha", "{case}");
            assert!(statuses[0]["note"].is_string(), "{case}: {statuses}");
            assert_eq!(statuses[0]["held"], true, "{case}");
            assert_eq!(
                computer::held(&statuses[0]),
                [("local_0", true), ("local_1", true)],
                "{case}"
            );
            assert_eq!(statuses[1]["subject"], "beta", "{case}");
            assert_eq!(computer::held(&statuses[1]), [], "{case}");
        });
    }
}

/// A subject that another computer drives has a session, only not one that's named here.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_says_whether_a_session_that_isnt_named_could_be_held() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let standing = serde_json::json!({
            "subject": "beta",
            "topic": "contaminated_refusal_local_9",
            "session": "local_9",
        });
        let summary = serde_json::json!({"subject": "beta"});
        computer
            .store
            .append(&[record::with(marks::summary("work", "12:30"), &summary)]);

        let status = computer.status("beta");

        assert!(status["session"].is_null(), "{status}");
        assert!(status["held"].is_null(), "{status}");

        computer.store.append(&[marks::mark("12:40", &standing)]);

        assert_eq!(computer.status("beta")["held"], true);
    });
}

/// The subject's directory names only the session it has now, but an earlier one may still be read.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_judges_an_earlier_session_by_its_transcript() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let earlier = serde_json::json!({
            "topic": "contaminated_refusal_local_0",
            "session": "local_0",
        });
        let cleared = serde_json::json!({
            "topic": "contaminated_refusal_local_0",
            "session": "local_0",
            "state": "cleared",
            "by": "Sam",
        });
        computer.store.append(&[
            marks::mark("12:01", &earlier),
            marks::mark("12:02", &cleared),
        ]);
        let is_held = || {
            let status = computer.status("alpha");

            assert_eq!(status["flags"][0]["session"], "local_0", "{status}");

            status["flags"][0]["held"] == true
        };
        let session = Session::new(harness, "local_0", &[session::stopped("r1", "12:01")]);

        assert!(!is_held());

        session.write(&[
            session::stopped("r1", "12:01"),
            session::stopped("r2", "12:10"),
        ]);

        assert!(is_held());

        computer::replace(&session.path());

        assert!(is_held());
    });
}

/// Marks the session, and clears it at 12:10.
fn mark_and_clear(computer: &Computer<'_>) {
    let cleared = serde_json::json!({"state": "cleared", "by": "Sam"});

    computer.store.append(&[
        marks::mark("12:02", &serde_json::json!({})),
        marks::mark("12:10", &cleared),
    ]);
}

/// A clear lets the session go on, and what came before it stays out of view.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_hides_words_from_before_a_clear() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        mark_and_clear(&computer);
        let status = computer.status("alpha");

        assert!(!computer.is_held());
        assert_eq!(status["open_step"], "(hidden)");
        assert_eq!(status["waits_on"], serde_json::json!(["Bash: (hidden)"]));

        for printed in [&status.to_string(), &computer.table()] {
            assert!(!printed.contains(SECRET), "{printed}");
        }
    });
}

/// A compaction's summary may repeat what was stopped, though it's from after the clear.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_hides_a_compactions_summary_after_a_clear() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        mark_and_clear(&computer);
        let compacted = record::with(
            session::prompt("s1", "12:20", "Secret summary"),
            &serde_json::json!({"isCompactSummary": true}),
        );
        let later = vec![
            compacted,
            session::prompt("p2", "12:21", "Go on"),
            session::reply("m6", "12:22", "All done"),
        ];

        computer
            .session
            .write(&[computer::entries(), later].concat());

        let turns = computer.turns();

        turns.assert_code(0);
        assert!(turns.text().contains("All done"), "{}", turns.text());
        assert!(!turns.text().contains(SECRET), "{}", turns.text());
    });
}

/// Programs take a mark by the same names as from `contamination list`, with the digest that shows
/// what a person saw. Which subject to clear it for can be another one, or both.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_gives_marks_as_contamination_list_does() {
    for subjects in [&["alpha"][..], &["beta"], &["alpha", "beta"]] {
        Harness::test(|harness| {
            let computer = Computer::new(harness);
            let marks: Vec<serde_json::Value> = subjects
                .iter()
                .map(|subject| marks::mark("12:02", &serde_json::json!({"subject": subject})))
                .collect();
            computer.store.append(&marks);

            let listed = computer
                .store
                .succeed(&["contamination", "list"], &["--json"])
                .json();
            let status = computer.status("alpha");

            for (mark, subject) in listed.as_array().into_iter().flatten().zip(subjects) {
                assert_eq!(mark["subject"], **subject);
                assert!(mark["digest"].is_string(), "{listed}");
            }

            assert_eq!(status["marks"], listed);

            // A person gets one line for the session, which has all of that.
            assert_eq!(computer.table().matches("marked (").count(), 1);
        });
    }
}

/// What `status` showed of a mark is all that a clear by its digest may cover, also if nothing of
/// it was recorded then.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_has_a_digest_before_anything_is_recorded() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let first = [computer::entries(), vec![session::stopped("r1", "12:04")]].concat();
        computer.session.write(&first);

        let status = computer.status("alpha");
        let mark = &status["marks"][0];
        let digest = mark["digest"].as_str().expect("a digest is text");
        let clear = || computer.store.decide("clear", &["--seen", digest]);

        assert_eq!(mark["evidence"][0]["message"], "r1");

        clear().assert_code(1);

        let second = session::stopped("r2", "12:05");
        computer
            .session
            .write(&[first.clone(), vec![second]].concat());

        assert!(computer.store.has_change("local_1"));

        clear().assert_code(1);
        computer.assert_held("after both");
    });
}

/// A program tells people of the same state again if this has changed, but not if it's a time from
/// before the program last looked.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_says_since_when_a_subject_needs_a_person() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let states = &computer.states;
        let look = || {
            let status = computer.status("alpha");

            (status["state"].clone(), status["since"].clone())
        };
        let remove = |name| std::fs::remove_file(states.path("alpha", name)).expect("removing it");

        states.write("alpha", "driver", "2026-12-01T12:50:00Z");

        assert_eq!(look(), ("stopped".into(), "2026-12-01T12:50:00Z".into()));

        // A person's own note isn't news to them.
        states.write("alpha", "driver-stopped", "2026-12-01T12:55:00Z on holiday");

        assert_eq!(look(), ("stopped".into(), "2026-12-01T12:50:00Z".into()));

        let reason = "2026-12-01T12:40:00Z no answer";
        states.write("alpha", "driver-stopped", reason);

        assert_eq!(look(), ("stopped".into(), "2026-12-01T12:40:00Z".into()));

        remove("driver-stopped");
        let _lock = states.lock("alpha");

        assert_eq!(look(), ("ok".into(), serde_json::Value::Null));

        // The turn ended at 12:03, and 15 minutes are the most that it may go unread.
        states.write("alpha", "cursor", "m1");

        assert_eq!(look(), ("behind".into(), "2026-12-01T12:18:00Z".into()));

        states.write("alpha", "driver-error", "2026-12-01T12:59:00Z no answer");
        states.write("alpha", "driver-failing-since", "2026-12-01T12:55:00Z");

        assert_eq!(look(), ("failing".into(), "2026-12-01T12:55:00Z".into()));
        assert!(computer.table().contains("12-01 12:55Z"));
    });
}

/// `note` has them all in one text, for programs that know earlier versions.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_lists_what_there_is_to_note() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);

        assert_eq!(computer.status("alpha")["notes"], serde_json::json!([]));

        let mark = marks::mark("12:02", &serde_json::json!({"subject": "beta"}));
        computer.store.append(&[mark]);
        std::fs::remove_file(computer.states.path("alpha", "cursor")).expect("removing the cursor");

        let status = computer.status("alpha");
        let notes: Vec<&str> = status["notes"]
            .as_array()
            .expect("the notes are an array")
            .iter()
            .map(|note| note.as_str().expect("a note is text"))
            .collect();

        assert_eq!(notes.len(), 2, "{status}");
        assert_eq!(status["note"], notes.join("; "));
    });
}
