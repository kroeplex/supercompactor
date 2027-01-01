//! The marks that a stopped reply leaves on a session: how `contamination scan` finds one, who
//! ends it, and what's held back while it stands.

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::fs::symlink;

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::process::Finished;
use supercompactor_conformance::record;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;
use supercompactor_conformance::store::Store;

/// The setting that switches holding on, at a time.
const HOLDING: &str = "SUPERCOMPACTOR_ENFORCE_FLAGS_FROM";

/// Runs `contamination scan` on `session` as `alpha`'s, with `extra` arguments.
fn scan(store: &Store, session: &str, extra: &[&str]) -> Finished {
    let arguments = ["--subject", "alpha", "--session", session];

    store.run(&["contamination", "scan"], &[&arguments, extra].concat())
}

/// Scans `session` and returns whether that appended anything, which it prints a cursor for.
#[track_caller]
fn has_change(store: &Store, session: &str) -> bool {
    let finished = scan(store, session, &[]);

    finished.assert_code(0);

    !finished.text().is_empty()
}

/// Has Sam decide on `local_1`'s mark: `clear` or `hold`.
fn decide(store: &Store, decision: &str, extra: &[&str]) -> Finished {
    let arguments = ["--subject", "alpha", "--session", "local_1", "--by", "Sam"];

    store.run(&["contamination", decision], &[&arguments, extra].concat())
}

/// Each mark that `contamination list` shows.
#[track_caller]
fn list(store: &Store) -> Vec<serde_json::Value> {
    store
        .succeed(&["contamination", "list"], &["--json"])
        .json()
        .as_array()
        .expect("the list is an array")
        .clone()
}

/// The state of `local_1`'s mark, and whether it holds the session.
#[track_caller]
fn state(store: &Store) -> (String, bool) {
    let marks = list(store);
    let mark = marks
        .iter()
        .find(|mark| mark["session"] == "local_1")
        .expect("local_1 has a mark");

    (
        mark["state"].as_str().expect("a state is text").to_owned(),
        mark["held"].as_bool().expect("held is true or false"),
    )
}

/// The marks' records that `store` holds, without what varies or is only for a person to
/// read.
fn stored_marks(store: &Store) -> Vec<serde_json::Value> {
    store
        .read(&[])
        .iter()
        .map(|entry| entry["record"].clone())
        .filter(|record| record["type"] == "contaminated")
        .map(|record| {
            record::with(
                record,
                &serde_json::json!({"time": null, "title": null, "text": null}),
            )
        })
        .collect()
}

/// A mark on `local_1` for a reply stopped at `clock`, as it's stored, with each of `fields`
/// set, a null one being left out.
fn mark(clock: &str, fields: &serde_json::Value) -> serde_json::Value {
    let mark = serde_json::json!({
        "type": "contaminated",
        "topic": "contaminated_refusal_local_1",
        "time": session::at(clock),
        "session": "local_1",
        "reason": "refusal",
        "state": "contaminated",
        "evidence": [{"message": "r1", "time": session::at(clock), "transcript": "t1"}],
    });

    record::with(record::record(&mark), fields)
}

/// A summary on `topic` that was read from the transcript `t1` and written at `clock`.
fn summary(topic: &str, clock: &str) -> serde_json::Value {
    record::record(&serde_json::json!({
        "topic": topic,
        "time": session::at(clock),
        "source": {"transcript": "t1", "session": "local_1"},
    }))
}

/// The topics that `snapshot` shows of `alpha`, each with its state.
#[track_caller]
fn shown(store: &Store) -> Vec<(String, String)> {
    let snapshots = store.succeed(&["snapshot"], &["--json"]).json();
    let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_owned();

    snapshots[0]["topics"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|topic| (text(&topic["topic"]), text(&topic["state"])))
        .collect()
}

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
        let finished = scan(&store, session.id(), &["--audience", "team"]);

        finished.assert_code(0);

        assert_eq!(
            finished.text().trim_end(),
            store.git(&["rev-parse", "main"])
        );
        assert_eq!(
            stored_marks(&store),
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
        assert!(!has_change(&store, session.id()));
    });
}

/// A stop is known by its fields, in the session's transcripts or its subagents', and never
/// by what a message says.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_finds_every_kind_of_stop() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let text = r#"It said "stop_reason": "refusal", or model_refusal."#;
        let entries = [
            session::prompt("p1", "12:00", text),
            session::reply("a1", "12:01", text),
        ];
        let session = Session::new(harness, "local_1", &entries);

        assert!(!has_change(&store, session.id()));

        session.write(&[entries.as_slice(), &[session::rerun("r1", "12:02")]].concat());

        assert!(has_change(&store, session.id()));

        session.write_subagent("agent-1", &[session::stopped("r2", "12:03")]);

        assert!(has_change(&store, session.id()));

        let marks = stored_marks(&store);
        let stops: Vec<(&serde_json::Value, &serde_json::Value)> = marks
            .last()
            .and_then(|mark| mark["evidence"].as_array())
            .into_iter()
            .flatten()
            .map(|stop| (&stop["message"], &stop["transcript"]))
            .collect();

        assert_eq!(
            stops,
            [
                (
                    &serde_json::json!("r1"),
                    &serde_json::json!(session.transcript())
                ),
                (&serde_json::json!("r2"), &serde_json::json!("agent-1")),
            ]
        );
    });
}

/// Going back to before a stop leaves the mark standing, for a person to clear.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_of_a_rewound_stop_keeps_the_mark() {
    Harness::test(|harness| {
        harness.set_env(HOLDING, "2026-12-01T00:00:00Z");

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

        assert!(has_change(&store, session.id()));
        assert_eq!(state(&store), ("contaminated".to_owned(), true));

        let other = [session::prompt("p3", "12:04", "Something else")];
        session.start_transcript("second", &[start.as_slice(), &other].concat());

        assert!(has_change(&store, session.id()));
        assert_eq!(state(&store), ("looks_clean".to_owned(), true));
    });
}

/// A session that isn't on this computer has nothing to scan, which isn't an error.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_of_a_session_elsewhere_marks_nothing() {
    Harness::test(|harness| {
        let store = Store::new(harness);

        assert!(!has_change(&store, "local_1"));
        assert_eq!(list(&store), Vec::<serde_json::Value>::new());
    });
}

/// A session whose transcript, or a subagent's, can't be read may have been stopped, so a scan
/// fails rather than finding nothing.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_fails_on_a_transcript_it_cant_read() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let session = Session::new(harness, "local_1", &[session::prompt("p1", "12:00", "Hi")]);
        session.write_subagent("agent-1/inner", &[]);
        let directory = session.path().with_extension("").join("subagents/agent-1");
        std::fs::rename(&directory, directory.with_extension("jsonl"))
            .expect("renaming a directory");

        scan(&store, session.id(), &[]).assert_code(1);

        let directory = session.path().with_extension("");
        let subagents = directory.join("subagents");
        let set_mode = |mode| {
            std::fs::set_permissions(&subagents, Permissions::from_mode(mode))
                .expect("setting who can read a directory");
        };
        set_mode(0);

        // Root can read every directory.
        if std::fs::read_dir(&subagents).is_err() {
            scan(&store, session.id(), &[]).assert_code(1);
        }

        set_mode(0o755);
        std::fs::remove_dir_all(&directory).expect("removing a directory");

        assert!(!has_change(&store, session.id()));

        // It's on a disk that isn't there just now.
        symlink(harness.path("unmounted"), &directory).expect("making a link");

        scan(&store, session.id(), &[]).assert_code(1);

        std::fs::remove_file(&directory).expect("removing a link");

        std::fs::remove_file(session.path()).expect("removing a transcript");
        std::fs::create_dir(session.path()).expect("making a directory in its place");

        scan(&store, session.id(), &[]).assert_code(1);
    });
}

/// A new stop runs the command, once, with JSON that says nothing of what was in the session.
/// `--on-flag` is given it by the names from before marks had reasons.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_reports_a_new_stop() {
    Harness::test(|harness| {
        harness.set_env(HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let entries = [
            session::stopped("r1", "12:01"),
            session::stopped("r2", "12:02"),
        ];
        let session = Session::new(harness, "local_1", &entries);
        let log = |name: &str| format!("sh -c 'cat >> {name}; echo >> {name}'");
        let run = || {
            let hooks = [log("marks"), log("flags")];

            scan(
                &store,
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

        scan(&store, session.id(), &report).assert_code(0);
        std::fs::remove_file(harness.path("reported")).expect("the command ran");

        let other = [session::prompt("p3", "12:04", "Something else")];
        session.start_transcript("second", &[start.as_slice(), &other].concat());
        scan(&store, session.id(), &report).assert_code(0);

        assert_eq!(state(&store).0, "looks_clean");
        assert!(!harness.path("reported").exists());
    });
}

/// A command that fails is only logged: the mark is already saved.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_survives_a_failed_report() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let session = Session::new(harness, "local_1", &[session::stopped("r1", "12:01")]);

        for command in ["false", "no-such-command"] {
            scan(&store, session.id(), &["--on-contamination", command]).assert_code(0);
        }

        assert_eq!(stored_marks(&store).len(), 1);
    });
}

/// What a program reads to know which sessions to leave alone.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_describes_a_mark() {
    Harness::test(|harness| {
        harness.set_env(HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let evidence = serde_json::json!([
            {"message": "r2", "time": session::at("12:30"), "transcript": "t2"},
            {"message": "r1", "time": session::at("12:00"), "transcript": "t1"},
        ]);
        store.append(&[mark("12:30", &serde_json::json!({"evidence": evidence}))]);
        let legacy = serde_json::json!({
            "subject": "alpha",
            "state": "flagged",
            "session": "local_1",
            "first": session::at("12:00"),
            "last": session::at("12:30"),
            "count": 2,
            "since": "2026-12-01T12:30:00Z",
            "held": true,
            "transcripts": ["t1", "t2"],
            "holds": [{"start": "2026-12-01T11:00:00Z", "end": null}],
            "history": [{"time": "2026-12-01T12:30:00Z", "state": "flagged", "by": null}],
        });
        let flags = store.succeed(&["flag", "list"], &["--json"]).json();
        let marks = list(&store);

        assert_eq!(flags, serde_json::json!([legacy]));
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0]["state"], "contaminated");
        assert_eq!(marks[0]["history"][0]["state"], "contaminated");
        assert_eq!(marks[0]["reason"], "refusal");
        assert_eq!(marks[0]["unreadable"], false);
        assert_eq!(
            marks[0]["evidence"],
            serde_json::json!([
                {"message": "r2", "time": session::at("12:30"), "transcript": "t2", "kind": "reply"},
                {"message": "r1", "time": session::at("12:00"), "transcript": "t1", "kind": "reply"},
            ])
        );

        for name in [
            "session", "first", "last", "count", "since", "held", "holds",
        ] {
            assert_eq!(marks[0][name], legacy[name], "{name}");
        }
    });
}

/// Holding is off until a time is set for it, and a stop before then holds nothing.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn a_mark_holds_from_the_switch_on() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[mark("12:00", &serde_json::json!({}))]);

        assert!(!state(&store).1);

        for (time, held) in [
            ("2026-12-01T11:59:00Z", true),
            ("2026-12-01T12:00:00Z", true),
            ("2026-12-01T12:01:00Z", false),
            ("2026-12-01T14:30:00+02:30", true),
            ("2026-12-01T12:00", true),
            ("when it's ready", true),
        ] {
            harness.set_env(HOLDING, time);

            assert_eq!(state(&store).1, held, "switched on at {time:?}");
        }
    });
}

/// The setting can also be a file, which the variable wins over.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn the_switch_on_can_be_a_file() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let name = "supercompactor/enforce-flags-from";
        store.append(&[mark("12:00", &serde_json::json!({}))]);
        harness.write(&format!(".config/{name}"), "2026-12-01T00:00:00Z\n");

        assert!(state(&store).1);

        harness.set_env("XDG_CONFIG_HOME", "config");

        assert!(!state(&store).1);

        harness.write(&format!("config/{name}"), "2026-12-01T00:00:00Z\n");

        assert!(state(&store).1);

        harness.set_env(HOLDING, "2026-12-02T00:00:00Z");

        assert!(!state(&store).1);
    });
}

/// The switch-on is saved in the subject's records, so that a machine without the setting
/// holds the same sessions. The earliest one counts, and one that can't be read is never
/// saved.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_saves_the_switch_on() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let switch_ons = || -> Vec<serde_json::Value> {
            store
                .read(&[])
                .iter()
                .filter(|entry| entry["record"]["type"] == "holding")
                .map(|entry| entry["record"]["enforce_from"].clone())
                .collect()
        };
        store.append(&[mark("12:00", &serde_json::json!({}))]);

        harness.set_env(HOLDING, "soon");
        scan(&store, "local_1", &[]).assert_code(0);

        assert_eq!(switch_ons(), Vec::<serde_json::Value>::new());

        for time in ["2026-12-01T13:00:00Z", "2026-12-01T14:00:00Z"] {
            harness.set_env(HOLDING, time);
            scan(&store, "local_1", &[]).assert_code(0);
        }

        assert_eq!(switch_ons(), ["2026-12-01T13:00:00Z"]);

        harness.set_env(HOLDING, "2026-12-01T11:00:00Z");
        scan(&store, "local_1", &[]).assert_code(0);
        harness.set_env(HOLDING, "");

        assert_eq!(switch_ons().len(), 2);
        assert!(state(&store).1);
        assert_eq!(shown(&store).len(), 1);
    });
}

/// Only a person ends a mark. After that, the stops it listed hold nothing, and a new one
/// does.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_ends_a_hold_until_the_next_stop() {
    Harness::test(|harness| {
        harness.set_env(HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let session = Session::new(harness, "local_1", &[session::stopped("r1", "12:01")]);

        assert!(has_change(&store, session.id()));

        let cleared = decide(&store, "clear", &[]);

        cleared.assert_code(0);

        assert_eq!(cleared.text().trim_end(), store.git(&["rev-parse", "main"]));
        assert_eq!(state(&store), ("cleared".to_owned(), false));
        assert_eq!(list(&store)[0]["history"][1]["by"], "Sam");
        assert!(!has_change(&store, session.id()));

        decide(&store, "clear", &[]).assert_code(1);
        session.write(&[
            session::stopped("r1", "12:01"),
            session::stopped("r2", "12:02"),
        ]);

        assert!(has_change(&store, session.id()));
        assert_eq!(state(&store), ("contaminated".to_owned(), true));
        assert_eq!(list(&store)[0]["count"], 2);
    });
}

/// A stop found after a clear holds the session only if it's from after the switch-on, and
/// the ones that the clear covers no longer count.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_covers_the_stops_it_lists() {
    Harness::test(|harness| {
        harness.set_env(HOLDING, "2026-12-01T12:00:00Z");

        let store = Store::new(harness);
        let session = Session::new(harness, "local_1", &[session::stopped("r1", "12:30")]);

        assert!(has_change(&store, session.id()));

        decide(&store, "clear", &[]).assert_code(0);
        session.write(&[
            session::stopped("r0", "11:30"),
            session::stopped("r1", "12:30"),
        ]);

        assert!(has_change(&store, session.id()));
        assert_eq!(state(&store), ("contaminated".to_owned(), false));
    });
}

/// A stop whose time isn't one may have come after the switch-on, and at any time before its
/// mark.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn a_stop_without_a_time_holds() {
    Harness::test(|harness| {
        harness.set_env(HOLDING, "2026-12-01T13:00:00Z");

        let store = Store::new(harness);
        let stop = serde_json::json!({"message": "r1", "time": "soon", "transcript": "t1"});
        store.append(&[
            summary("earlier", "10:00"),
            mark("12:00", &serde_json::json!({"evidence": [stop]})),
        ]);

        let marks = list(&store);

        assert_eq!(marks[0]["held"], true);
        assert_eq!(
            marks[0]["holds"],
            serde_json::json!([{"start": "1970-01-01T00:00:00Z", "end": null}])
        );
        assert_eq!(shown(&store).len(), 1);
    });
}

/// A person can hold a session whose stop was before the switch-on.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn hold_holds_an_older_stop() {
    Harness::test(|harness| {
        harness.set_env(HOLDING, "2026-12-02T00:00:00Z");

        let store = Store::new(harness);

        decide(&store, "hold", &[]).assert_code(1);
        store.append(&[mark("12:00", &serde_json::json!({"state": "looks_clean"}))]);

        assert_eq!(state(&store), ("looks_clean".to_owned(), false));

        decide(&store, "hold", &[]).assert_code(0);

        assert_eq!(state(&store), ("looks_clean".to_owned(), true));

        decide(&store, "clear", &[]).assert_code(0);

        assert_eq!(state(&store), ("cleared".to_owned(), false));
    });
}

/// A program has to say which person decided, and can make sure that they saw the mark as it
/// is now.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn a_decision_needs_a_person_who_saw_the_mark() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[mark("12:00", &serde_json::json!({}))]);
        let before = store.git(&["rev-parse", "main"]);

        for decision in ["clear", "hold"] {
            store
                .run(
                    &["contamination", decision],
                    &["--subject", "alpha", "--session", "local_1"],
                )
                .assert_code(2);
            decide(&store, decision, &["--since", "2026-12-01T11:00:00Z"]).assert_code(1);
        }

        assert_eq!(store.git(&["rev-parse", "main"]), before);

        let since = list(&store)[0]["since"].clone();
        let since = since.as_str().expect("a time is text");

        decide(&store, "clear", &["--since", since]).assert_code(0);
    });
}

/// From an hour before the stop until the clear, what was read from the session stays out of
/// `snapshot`, after the clear too. `read` still gives it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_leaves_out_what_a_hold_covers() {
    Harness::test(|harness| {
        harness.set_env(HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let clear =
            serde_json::json!({"state": "cleared", "time": "2026-12-01T14:00:00Z", "by": "Sam"});
        let other = serde_json::json!({"topic": "another_session", "time": session::at("12:30")});
        store.append(&[
            summary("before", "10:59"),
            summary("an_hour_before", "11:00"),
            mark("12:00", &serde_json::json!({})),
            summary("during", "13:00"),
            record::record(&other),
        ]);
        let topic = "contaminated_refusal_local_1".to_owned();

        assert_eq!(
            shown(&store),
            [
                ("another_session".to_owned(), "open".to_owned()),
                (topic.clone(), "needs_user".to_owned()),
                ("before".to_owned(), "open".to_owned()),
            ]
        );

        store.append(&[mark("12:00", &clear), summary("after", "14:00")]);

        assert_eq!(
            shown(&store),
            [
                ("after".to_owned(), "open".to_owned()),
                (topic, "dormant".to_owned()),
                ("another_session".to_owned(), "open".to_owned()),
                ("before".to_owned(), "open".to_owned()),
            ]
        );
        assert_eq!(store.read(&[]).len(), 7);
    });
}

/// The session's record names the transcripts that a hold covers, whatever became of them.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn a_hold_covers_a_deleted_transcript() {
    Harness::test(|harness| {
        harness.set_env(HOLDING, "2026-12-01T00:00:00Z");
        harness.write_session(
            "Claude",
            "account",
            &serde_json::json!({
                "sessionId": "local_1",
                "cliSessionId": "t2",
                "priorCliSessionIds": ["t0"],
            }),
        );

        let store = Store::new(harness);
        let from = |topic: &str, transcript: &str| {
            let source = serde_json::json!({"source": {"transcript": transcript}});

            record::with(summary(topic, "13:00"), &source)
        };
        store.append(&[
            mark("12:00", &serde_json::json!({})),
            from("earlier", "t0"),
            from("with_the_stop", "t1"),
            from("current", "t2"),
            from("another_sessions", "t3"),
        ]);

        assert_eq!(
            shown(&store),
            [
                ("another_sessions".to_owned(), "open".to_owned()),
                (
                    "contaminated_refusal_local_1".to_owned(),
                    "needs_user".to_owned()
                ),
            ]
        );
        assert_eq!(
            list(&store)[0]["transcripts"],
            serde_json::json!(["t0", "t1", "t2"])
        );
    });
}

/// A mark from before marks had reasons is one for a stopped reply.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn an_earlier_mark_still_holds() {
    Harness::test(|harness| {
        harness.set_env(HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let earlier = serde_json::json!({
            "type": "flagged",
            "topic": "flagged_local_1",
            "reason": null,
            "state": "flagged",
            "evidence": null,
            "refusals": [{"message": "r1", "time": session::at("12:00"), "transcript": "t1"}],
        });
        store.commit_log("alpha", &record::lines(&[mark("12:00", &earlier)]));

        assert_eq!(state(&store), ("contaminated".to_owned(), true));

        decide(&store, "clear", &[]).assert_code(0);

        assert_eq!(state(&store), ("cleared".to_owned(), false));
        assert_eq!(
            shown(&store),
            [(
                "contaminated_refusal_local_1".to_owned(),
                "dormant".to_owned()
            )]
        );
    });
}

/// A mark that can't be read stands until a person clears it, with what can be read of it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn an_unreadable_mark_holds() {
    let whole =
        serde_json::json!({"message": "r1", "time": session::at("12:00"), "transcript": "t1"});
    let since_the_stop = "2026-12-01T11:00:00Z";
    let since_ever = "1970-01-01T00:00:00Z";
    let cases = [
        (serde_json::json!({"state": "quarantined"}), since_the_stop),
        (serde_json::json!({"title": null}), since_the_stop),
        (serde_json::json!({"time": "soon"}), since_the_stop),
        (
            serde_json::json!({"evidence": [record::with(whole.clone(), &serde_json::json!({"kind": "tool-result"}))]}),
            since_the_stop,
        ),
        (
            serde_json::json!({"evidence": [record::with(whole.clone(), &serde_json::json!({"time": null}))]}),
            since_ever,
        ),
        (
            serde_json::json!({"evidence": [record::with(whole.clone(), &serde_json::json!({"message": null}))]}),
            since_the_stop,
        ),
        (serde_json::json!({"evidence": [whole, "r2"]}), since_ever),
        (serde_json::json!({"evidence": "r1"}), since_ever),
    ];

    for (fields, start) in cases {
        Harness::test(|harness| {
            let store = Store::new(harness);
            store.commit_log(
                "alpha",
                &record::lines(&[mark("12:00", &fields), summary("during", "12:30")]),
            );

            assert!(!state(&store).1, "{fields}");

            harness.set_env(HOLDING, "2026-12-01T00:00:00Z");
            let marks = list(&store);

            assert_eq!(marks[0]["session"], "local_1", "{fields}");
            assert_eq!(marks[0]["held"], true, "{fields}");
            assert_eq!(marks[0]["unreadable"], true, "{fields}");
            assert_eq!(
                marks[0]["holds"],
                serde_json::json!([{"start": start, "end": null}]),
                "{fields}"
            );
            assert_eq!(
                shown(&store),
                [(
                    "contaminated_refusal_local_1".to_owned(),
                    "needs_user".to_owned()
                )],
                "{fields}"
            );

            decide(&store, "clear", &[]).assert_code(0);

            assert_eq!(state(&store), ("cleared".to_owned(), false), "{fields}");
        });
    }
}

/// Two stops that don't say which message they are of are two, so a clear of one leaves the
/// other holding the session.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn a_stop_without_a_message_is_its_own() {
    Harness::test(|harness| {
        harness.set_env(HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let stopped = |clock: &str| {
            let stop = serde_json::json!({"time": session::at(clock), "transcript": "t1"});

            mark(clock, &serde_json::json!({"evidence": [stop]}))
        };
        let cleared = serde_json::json!({
            "state": "cleared",
            "by": "Sam",
            "evidence": [{"message": "unknown", "time": session::at("12:00"), "transcript": "t1"}],
        });
        store.commit_log(
            "alpha",
            &record::lines(&[stopped("12:00"), mark("13:00", &cleared), stopped("15:00")]),
        );

        assert_eq!(
            list(&store)[0]["holds"],
            serde_json::json!([
                {"start": "2026-12-01T11:00:00Z", "end": "2026-12-01T13:00:00Z"},
                {"start": "2026-12-01T14:00:00Z", "end": null},
            ])
        );
    });
}

/// A mark can have fields from a newer version, which are kept.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn a_mark_keeps_fields_it_doesnt_know() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let stop = serde_json::json!({
            "message": "r1",
            "time": session::at("12:00"),
            "transcript": "t1",
            "confidence": "high",
        });
        store.append(&[mark(
            "12:00",
            &serde_json::json!({"evidence": [stop], "scope": "turn"}),
        )]);

        let marks = list(&store);

        assert_eq!(marks[0]["unreadable"], false);
        assert_eq!(marks[0]["evidence"][0]["confidence"], "high");

        decide(&store, "clear", &[]).assert_code(0);

        assert_eq!(stored_marks(&store)[1]["evidence"][0]["confidence"], "high");
    });
}

/// Half an emoji, as a program that cuts text to a length leaves, doesn't keep a mark from
/// being read or cleared.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn a_mark_with_half_a_character_can_be_cleared() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let stop = serde_json::json!({"message": "HALF", "time": session::at("12:00"), "transcript": "t1"});
        let mark = mark(
            "12:00",
            &serde_json::json!({"evidence": [stop], "note": "HALF"}),
        );
        store.commit_log(
            "alpha",
            &record::lines(&[mark]).replace("HALF", "cut \\ud83d"),
        );

        assert_eq!(list(&store)[0]["evidence"][0]["message"], "cut \u{fffd}");

        decide(&store, "clear", &[]).assert_code(0);

        assert_eq!(state(&store).0, "cleared");
    });
}

/// When there's no telling which session a mark is on, or whether a line is one, every command
/// that reads marks fails, rather than leaving it out.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn marks_that_cant_be_told_apart_fail() {
    let nameless = mark("12:00", &serde_json::json!({"session": null})).to_string();

    for fault in [nameless.as_str(), "{\"type\": \"contam", "[1]"] {
        Harness::test(|harness| {
            let store = Store::new(harness);
            let session = Session::new(harness, "local_1", &[session::stopped("r1", "12:01")]);
            store.commit_log(
                "alpha",
                &format!("{}\n{fault}\n", mark("12:00", &serde_json::json!({}))),
            );

            store
                .run(&["contamination", "list"], &["--json"])
                .assert_code(1);
            store.run(&["snapshot"], &[]).assert_code(1);
            scan(&store, session.id(), &[]).assert_code(1);
            decide(&store, "clear", &[]).assert_code(1);
            decide(&store, "hold", &[]).assert_code(1);
        });
    }
}

/// A log whose contents git has lost isn't an empty one.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn marks_in_a_lost_log_fail() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[mark("12:00", &serde_json::json!({}))]);
        let blob = store.git(&["rev-parse", "main:alpha/log.jsonl"]);
        let (directory, name) = blob.split_at(2);
        std::fs::remove_file(store.path().join(".git/objects").join(directory).join(name))
            .expect("removing a git object");

        store
            .run(&["contamination", "list"], &["--json"])
            .assert_code(1);
    });
}
