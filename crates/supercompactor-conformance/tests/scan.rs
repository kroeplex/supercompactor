//! `contamination scan`: which replies it takes for stopped ones, where it looks for them, and
//! whom it tells.

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::record;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;
use supercompactor_conformance::store::Store;

/// The mark names each stop's message, time and transcript, and never what was said. A scan
/// that finds nothing new appends nothing.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_marks_a_stopped_session() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let entries = [
            session::prompt("p1", "12:00", "Hi"),
            session::stopped("r1", "12:01"),
        ];
        let session = Session::new(harness, "local_1", &entries);
        let finished = store.scan(session.id(), &["--audience", "team"]);

        finished.assert_code(0);

        assert_eq!(
            finished.text().trim_end(),
            store.git(&["rev-parse", "main"])
        );
        assert_eq!(
            store.stored_marks(),
            [serde_json::json!({
                "subject": "alpha",
                "type": "contaminated",
                "topic": "contaminated_refusal_local_1",
                "audience": "team",
                "session": "local_1",
                "reason": "refusal",
                "state": "contaminated",
                "evidence": [{
                    "message": "r1",
                    "time": session::at("12:01"),
                    "transcript": session.transcript(),
                }],
            })]
        );
        assert!(!store.has_change(session.id()));
    });
}

/// What a message says doesn't make it a stopped reply.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_ignores_a_message_about_a_stop() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let text = r#"It said "stop_reason": "refusal", or model_refusal."#;
        let entries = [
            session::prompt("p1", "12:00", text),
            session::reply("a1", "12:01", text),
        ];
        let session = Session::new(harness, "local_1", &entries);

        assert!(!store.has_change(session.id()));

        session.write(&[entries.as_slice(), &[session::stopped("r1", "12:02")]].concat());

        assert!(store.has_change(session.id()));
        assert_eq!(store.marks()[0]["count"], 1);
    });
}

/// Each form that a stopped reply can have in a transcript, in the session's own, a subagent's,
/// or that of a workflow's subagent.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_finds_every_kind_of_stop() {
    let reply = serde_json::json!({"message": {"role": "assistant", "stop_reason": "refusal"}});
    let without_rerun = serde_json::json!({"subtype": "model_refusal_no_fallback"});
    let newer = serde_json::json!({"subtype": "model_refusal_newer"});
    let sidechain = serde_json::json!({"isSidechain": true});
    let escaped = session::stopped("s7", "12:07").to_string();

    let kinds = [
        session::stopped("s1", "12:01").to_string(),
        session::entry("assistant", "s2", "12:02", &reply).to_string(),
        record::with(session::stopped("s3", "12:03"), &sidechain).to_string(),
        session::rerun("s4", "12:04").to_string(),
        session::entry("system", "s5", "12:05", &without_rerun).to_string(),
        session::entry("system", "s6", "12:06", &newer).to_string(),
        escaped.replace("refusal", "\\u0072efusal"),
    ];

    for transcript in [
        "local_1-first",
        "local_1-first/subagents/agent-1",
        "local_1-first/subagents/workflows/w1/agent-1",
    ] {
        Harness::test(|harness| {
            let store = Store::new(harness);
            let session = Session::new(harness, "local_1", &[]);
            let path = harness.transcript_path(transcript);
            let directory = path.parent().expect("a transcript is in a directory");
            std::fs::create_dir_all(directory).expect("making a directory");

            for (i, kind) in kinds.iter().enumerate() {
                let (so_far, _) = kinds.split_at(i + 1);
                std::fs::write(&path, format!("{}\n", so_far.join("\n")))
                    .expect("writing a transcript");

                assert!(store.has_change(session.id()), "{transcript}: {kind}");
            }

            let marks = store.stored_marks();
            let evidence = marks.last().expect("there's a mark")["evidence"].clone();
            let messages: Vec<&serde_json::Value> = evidence
                .as_array()
                .into_iter()
                .flatten()
                .map(|stop| &stop["message"])
                .collect();

            assert_eq!(messages, ["s1", "s2", "s3", "s4", "s5", "s6", "s7"]);
            assert_eq!(
                evidence[0]["transcript"],
                transcript.rsplit('/').next().unwrap_or_default()
            );
        });
    }
}

/// A stop without a time may be from after the switch-on, whenever that was, so it holds its
/// session.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_holds_a_stop_without_a_time() {
    for time in [serde_json::Value::Null, "".into(), "soon".into()] {
        let stop = record::with(
            session::stopped("r1", "12:01"),
            &serde_json::json!({ "timestamp": time }),
        );

        for of_subagent in [false, true] {
            Harness::test(|harness| {
                harness.set_env(marks::HOLDING, "2026-12-02T00:00:00Z");

                let store = Store::new(harness);
                let entries = [session::prompt("p1", "12:00", "Hi"), stop.clone()];

                if of_subagent {
                    Session::new(harness, "local_1", &[]).write_subagent("agent-1", &entries);
                } else {
                    Session::new(harness, "local_1", &entries);
                }

                assert!(store.has_change("local_1"), "{time}");
                assert!(store.is_held(), "{time}");
                assert!(!store.has_change("local_1"), "{time}");
            });
        }
    }
}

/// The first scan of a session can come after it went on in another transcript, which copies
/// what came before the stop after a rewind, and nothing after a handoff.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_finds_a_stop_in_an_earlier_transcript() {
    let start = [session::prompt("p1", "12:00", "Hi")];
    let next = [session::prompt("p2", "12:04", "Carry on")];

    for (later, expected) in [(&start, "looks_clean"), (&next, "contaminated")] {
        Harness::test(|harness| {
            let store = Store::new(harness);
            let stop = [session::stopped("r1", "12:03")];
            let mut session = Session::new(harness, "local_1", &[start.clone(), stop].concat());
            session.start_transcript("second", later);

            assert!(store.has_change(session.id()));
            assert_eq!(store.state().0, expected);
        });
    }
}

/// A rewind doesn't undo what a subagent did, so its stop still counts.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_finds_a_stop_in_an_earlier_subagent() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let start = [session::prompt("p1", "12:00", "Hi")];
        let stop = [session::stopped("r1", "12:03")];
        let mut session = Session::new(harness, "local_1", &[start.clone(), stop].concat());
        session.write_subagent("agent-1", &[session::stopped("r2", "12:02")]);
        session.start_transcript("second", &start);

        assert!(store.has_change(session.id()));
        assert_eq!(store.state().0, "contaminated");
        assert_eq!(store.marks()[0]["count"], 2);
    });
}

/// A stop stays on the mark when its transcript is deleted, and isn't a new one when another
/// transcript has a copy of it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_keeps_a_stop_whose_transcript_is_gone() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let first = session::stopped("r1", "12:01");
        let second = session::stopped("r2", "12:02");
        let mut session = Session::new(harness, "local_1", std::slice::from_ref(&first));

        assert!(store.has_change(session.id()));

        store.decide("clear", &[]).assert_code(0);
        std::fs::remove_file(session.path()).expect("removing a transcript");
        session.start_transcript("second", &[first]);

        assert!(!store.has_change(session.id()));

        std::fs::remove_file(session.path()).expect("removing a transcript");
        session.start_transcript("third", &[second]);

        assert!(store.has_change(session.id()));
        assert_eq!(store.marks()[0]["count"], 2);
    });
}

/// A mark stands when its transcript is deleted and the session goes on in another one.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_keeps_a_mark_whose_transcript_is_gone() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let mut session = Session::new(harness, "local_1", &[session::stopped("r1", "12:01")]);

        assert!(store.has_change(session.id()));

        std::fs::remove_file(session.path()).expect("removing a transcript");
        session.start_transcript("second", &[session::prompt("p1", "12:04", "Carry on")]);

        assert!(!store.has_change(session.id()));
        assert_eq!(store.state(), ("contaminated".to_owned(), true));
    });
}

/// A model call for the driver that was stopped isn't in any transcript, so the mark keeps it
/// beside a stopped reply that a scan finds.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_keeps_a_stopped_call() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let kind = serde_json::json!({"kind": "call"});
        let call = record::with(marks::stop("c1", "12:00", "local_1-first"), &kind);
        store.append(&[marks::mark(
            "12:00",
            &serde_json::json!({"evidence": [call]}),
        )]);

        let start = [session::prompt("p1", "12:00", "Hi")];
        let stop = [session::stopped("r1", "12:03")];
        let mut session = Session::new(harness, "local_1", &start);

        assert!(!store.has_change(session.id()));
        assert_eq!(store.state().0, "contaminated");

        session.write(&[start.clone(), stop].concat());

        assert!(store.has_change(session.id()));
        assert_eq!(store.marks()[0]["count"], 2);

        // A rewind undoes the reply, but not the call.
        let other = [session::prompt("p2", "12:04", "Something else")];
        session.start_transcript("second", &[start, other].concat());
        store.scan(session.id(), &[]).assert_code(0);

        assert_eq!(store.state().0, "contaminated");
        assert_eq!(store.marks()[0]["count"], 2);
    });
}

/// Going back to before a stop leaves the mark standing, for a person to clear.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_of_a_rewound_stop_keeps_the_mark() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let start = [
            session::prompt("p1", "12:00", "Hi"),
            session::reply("a1", "12:01", "Hello"),
        ];
        let stop = [
            session::prompt("p2", "12:02", "Go on"),
            session::stopped("r1", "12:03"),
        ];
        let mut session = Session::new(harness, "local_1", &[start.clone(), stop].concat());

        assert!(store.has_change(session.id()));
        assert_eq!(store.state(), ("contaminated".to_owned(), true));

        let other = [session::prompt("p3", "12:04", "Something else")];
        session.start_transcript("second", &[start.as_slice(), &other].concat());

        assert!(store.has_change(session.id()));
        assert_eq!(store.state(), ("looks_clean".to_owned(), true));

        let topic = "contaminated_refusal_local_1".to_owned();

        assert_eq!(store.shown(), [(topic, "needs_user".to_owned())]);
    });
}

/// Once a person has cleared a stop, going back to before it changes nothing.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_of_a_cleared_stop_marks_nothing_after_a_rewind() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let start = session::prompt("p1", "12:00", "Hi");
        let entries = [start.clone(), session::stopped("r1", "12:01")];
        let mut session = Session::new(harness, "local_1", &entries);

        assert!(store.has_change(session.id()));

        store.decide("clear", &[]).assert_code(0);
        let other = session::prompt("p2", "12:04", "Something else");
        session.start_transcript("second", &[start, other]);

        assert!(!store.has_change(session.id()));
        assert_eq!(store.state().0, "cleared");
    });
}

/// A mark's topic is its reason and its session's ID, in the characters that a topic can have.
/// Both versions go by it while they share a store.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_names_the_topic_for_the_session() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let id = "local_0a1b2c3d-1111-4222-8333-444455556666";
        let session =
            Session::with_transcript(harness, id, "t1", &[session::stopped("r1", "12:01")]);

        assert!(store.has_change(session.id()));
        assert_eq!(
            store.read_field("topic", &[]),
            ["contaminated_refusal_local_0a1b2c3d_1111_4222_8333_444455556666"]
        );
    });
}

/// What a scan records is private, unless it's told who it's for.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_records_for_an_audience() {
    for (extra, audience) in [
        (&[] as &[&str], "private"),
        (&["--audience", "team"], "team"),
    ] {
        Harness::test(|harness| {
            harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

            let store = Store::new(harness);
            let session = Session::new(harness, "local_1", &[session::stopped("r1", "12:01")]);
            store.scan(session.id(), extra).assert_code(0);

            // The switch-on, and the mark.
            assert_eq!(store.read_field("audience", &[]), [audience; 2]);
        });
    }
}

/// A session that isn't on this computer has nothing to scan, which isn't an error.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_of_a_session_elsewhere_marks_nothing() {
    Harness::test(|harness| {
        let store = Store::new(harness);

        assert!(!store.has_change("local_1"));
        assert_eq!(store.marks(), Vec::<serde_json::Value>::new());
    });
}

/// A session whose subagent's transcript can't be read may have been stopped, so a scan fails
/// rather than finding nothing.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_fails_on_a_subagent_it_cant_read() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let session = Session::new(harness, "local_1", &[session::prompt("p1", "12:00", "Hi")]);
        session.write_subagent("agent-1.jsonl/inner", &[]);

        // There's a directory where a transcript should be.
        store.scan(session.id(), &[]).assert_code(1);

        let directory = session.path().with_extension("");
        let subagents = directory.join("subagents");
        let set_mode = |mode| {
            std::fs::set_permissions(&subagents, Permissions::from_mode(mode))
                .expect("setting who can read a directory");
        };
        set_mode(0);

        // Root can read every directory.
        if std::fs::read_dir(&subagents).is_err() {
            store.scan(session.id(), &[]).assert_code(1);
        }

        set_mode(0o755);
        std::fs::remove_dir_all(&directory).expect("removing a directory");

        assert!(!store.has_change(session.id()));

        // They're on a disk that isn't there just now.
        std::os::unix::fs::symlink(harness.path("unmounted"), &directory).expect("making a link");

        store.scan(session.id(), &[]).assert_code(1);
    });
}

/// An earlier transcript's subagents may have been stopped, too.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_fails_on_an_earlier_subagent_it_cant_read() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let start = [session::prompt("p1", "12:00", "Hi")];
        let mut session = Session::new(harness, "local_1", &start);
        let directory = session.path().with_extension("");
        session.start_transcript("second", &start);

        assert!(!store.has_change(session.id()));

        std::os::unix::fs::symlink(harness.path("unmounted"), directory).expect("making a link");

        store.scan(session.id(), &[]).assert_code(1);
    });
}

/// A transcript that's deleted has nothing to find, but one that can't be read, or that could
/// be where nothing can be read, may hold a stop.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_fails_on_a_transcript_it_cant_read() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let mut session = Session::new(harness, "local_1", &[session::stopped("r1", "12:01")]);
        let first = session.path();
        session.start_transcript("second", &[session::prompt("p2", "12:04", "Carry on")]);
        std::fs::remove_file(&first).expect("removing a transcript");

        assert!(!store.has_change(session.id()));

        std::fs::create_dir(&first).expect("making a directory in its place");

        store.scan(session.id(), &[]).assert_code(1);

        // Now it could be in a project on a disk that isn't there.
        std::fs::remove_dir(&first).expect("removing a directory");
        let project = harness.path(".claude/projects/-home-sam-other");
        std::os::unix::fs::symlink(harness.path("unmounted"), &project).expect("making a link");

        store.scan(session.id(), &[]).assert_code(1);

        std::fs::remove_file(&project).expect("removing a link");
        std::fs::remove_file(session.path()).expect("removing the current transcript");

        store.scan(session.id(), &[]).assert_code(1);
    });
}

/// A new stop runs the command, once, with JSON that says nothing of what was in the session.
/// `--on-flag` is given it by the names from before marks had reasons.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_reports_a_new_stop() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let entries = [
            session::stopped("r1", "12:01"),
            session::stopped("r2", "12:02"),
        ];
        let session = Session::new(harness, "local_1", &entries);
        let log = |name: &str| format!("sh -c 'cat >> {name}; echo >> {name}'");
        let run = || {
            let hooks = [log("marks"), log("flags")];

            store
                .scan(
                    session.id(),
                    &["--on-contamination", &hooks[0], "--on-flag", &hooks[1]],
                )
                .assert_code(0);
        };
        run();
        run();

        let read = |name: &str| -> serde_json::Value {
            let text = std::fs::read_to_string(harness.path(name)).expect("the command ran");

            serde_json::from_str(&text).expect("it was given one JSON object")
        };
        let flag = serde_json::json!({
            "subject": "alpha",
            "session": "local_1",
            "state": "flagged",
            "count": 2,
            "first": session::at("12:01"),
            "last": session::at("12:02"),
            "held": true,
        });

        assert_eq!(read("flags"), flag);
        assert_eq!(
            read("marks"),
            record::with(
                flag,
                &serde_json::json!({"reason": "refusal", "state": "contaminated"})
            )
        );
    });
}

/// A mark that changes without a new stop, as after a rewind, isn't reported again.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_reports_no_change_but_a_stop() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let start = [
            session::prompt("p1", "12:00", "Hi"),
            session::reply("a1", "12:01", "Hello"),
        ];
        let stop = [
            session::prompt("p2", "12:02", "Go on"),
            session::stopped("r1", "12:03"),
        ];
        let mut session = Session::new(harness, "local_1", &[start.clone(), stop].concat());
        let report = ["--on-contamination", "touch reported"];

        store.scan(session.id(), &report).assert_code(0);
        std::fs::remove_file(harness.path("reported")).expect("the command ran");

        let other = [session::prompt("p3", "12:04", "Something else")];
        session.start_transcript("second", &[start.as_slice(), &other].concat());
        store.scan(session.id(), &report).assert_code(0);

        assert_eq!(store.state().0, "looks_clean");
        assert!(!harness.path("reported").exists());
    });
}

/// Each new stop is reported, also after a person cleared the mark, with every stop so far and
/// whether the session is held.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_reports_a_later_stop() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let first = session::stopped("r1", "12:01");
        let session = Session::new(harness, "local_1", std::slice::from_ref(&first));
        let report = [
            "--on-contamination",
            "sh -c 'cat >> reported; echo >> reported'",
        ];
        store.scan(session.id(), &report).assert_code(0);
        store.decide("clear", &[]).assert_code(0);
        session.write(&[first, session::stopped("r2", "12:02")]);
        store.scan(session.id(), &report).assert_code(0);

        let text = std::fs::read_to_string(harness.path("reported")).expect("the command ran");
        let reports: Vec<(serde_json::Value, serde_json::Value)> = text
            .lines()
            .map(|line| serde_json::from_str(line).expect("each report is JSON"))
            .map(|report: serde_json::Value| (report["count"].clone(), report["held"].clone()))
            .collect();

        assert_eq!(
            reports,
            [(1.into(), false.into()), (2.into(), false.into())]
        );
    });
}

/// A stop from before the switch-on is reported too, as one that holds nothing.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_reports_a_stop_that_holds_nothing() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-02T00:00:00Z");

        let store = Store::new(harness);
        let session = Session::new(harness, "local_1", &[session::stopped("r1", "12:01")]);
        store
            .scan(session.id(), &["--on-contamination", "tee reported"])
            .assert_code(0);

        let text = std::fs::read_to_string(harness.path("reported")).expect("the command ran");
        let report: serde_json::Value = serde_json::from_str(&text).expect("the report is JSON");

        assert_eq!(report["held"], false);
    });
}

/// A command that fails, or that there isn't, is only logged: the mark is already saved.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_survives_a_failed_report() {
    for command in ["false", "no-such-command"] {
        Harness::test(|harness| {
            let store = Store::new(harness);
            let session = Session::new(harness, "local_1", &[session::stopped("r1", "12:01")]);

            store
                .scan(session.id(), &["--on-contamination", command])
                .assert_code(0);

            assert_eq!(store.stored_marks().len(), 1, "{command}");
        });
    }
}

/// A store can be shared by several machines, each with a branch of its own, so a mark that
/// was cleared on one is cleared on all.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_knows_another_machines_clear() {
    Harness::test(|harness| {
        let laptop = Store::on_branch(harness, "laptop");
        let studio = Store::on_branch(harness, "studio");
        let session = Session::new(harness, "local_1", &[session::stopped("r1", "12:01")]);

        assert!(studio.has_change(session.id()));

        studio.decide("clear", &[]).assert_code(0);
        laptop.fetch(&studio, "studio");

        assert!(!laptop.has_change(session.id()));
    });
}
