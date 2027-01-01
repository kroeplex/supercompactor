//! The marks that a stopped reply leaves on a session: what they hold back, since when, and how
//! a person ends them.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::record;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;
use supercompactor_conformance::store::Store;

/// What a program reads to know which sessions to leave alone.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_describes_a_mark() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let stops = [
            marks::stop("r2", "12:30", "t2"),
            marks::stop("r1", "12:00", "t1"),
        ];
        let evidence = serde_json::json!({ "evidence": stops });
        store.append(&[marks::mark("12:30", &evidence)]);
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
        let marks = store.marks();

        assert_eq!(flags, serde_json::json!([legacy]));
        assert_eq!(marks.len(), 1);
        assert_eq!(marks[0]["state"], "contaminated");
        assert_eq!(marks[0]["history"][0]["state"], "contaminated");
        assert_eq!(marks[0]["reason"], "refusal");
        assert_eq!(marks[0]["unreadable"], false);
        let kind = serde_json::json!({"kind": "reply"});

        assert_eq!(
            marks[0]["evidence"],
            serde_json::json!(stops.map(|stop| record::with(stop, &kind)))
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
fn list_holds_from_the_switch_on() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[marks::mark("12:00", &serde_json::json!({}))]);

        assert!(!store.is_held());

        for (time, held) in [
            ("2026-12-01T11:59:00Z", true),
            ("2026-12-01T12:00:00Z", true),
            ("2026-12-01T12:01:00Z", false),
            ("2026-12-01T14:30:00+02:30", true),
            ("2026-12-01T12:00", true),
            ("when it's ready", true),
        ] {
            harness.set_env(marks::HOLDING, time);

            assert_eq!(store.is_held(), held, "switched on at {time:?}");
        }
    });
}

/// The setting can also be a file, which the variable wins over.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_takes_the_switch_on_from_a_file() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let name = "supercompactor/enforce-flags-from";
        store.append(&[marks::mark("12:00", &serde_json::json!({}))]);
        harness.write(&format!(".config/{name}"), "2026-12-01T00:00:00Z\n");

        assert!(store.is_held());

        harness.set_env(marks::HOLDING, "");

        assert!(store.is_held(), "an empty variable isn't set");

        let config = harness.path("config");
        harness.set_env(
            "XDG_CONFIG_HOME",
            config.to_str().expect("a scratch path is UTF-8"),
        );

        assert!(!store.is_held());

        harness.write(&format!("config/{name}"), "2026-12-01T00:00:00Z\n");

        assert!(store.is_held());

        harness.set_env(marks::HOLDING, "2026-12-02T00:00:00Z");

        assert!(!store.is_held());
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
        store.append(&[marks::mark("12:00", &serde_json::json!({}))]);

        harness.set_env(marks::HOLDING, "soon");
        store.scan("local_1", &[]).assert_code(0);

        assert_eq!(switch_ons(), Vec::<serde_json::Value>::new());

        for time in ["2026-12-01T13:00:00Z", "2026-12-01T14:00:00Z"] {
            harness.set_env(marks::HOLDING, time);
            store.scan("local_1", &[]).assert_code(0);
        }

        assert_eq!(switch_ons(), ["2026-12-01T13:00:00Z"]);

        harness.set_env(marks::HOLDING, "2026-12-01T11:00:00Z");
        store.scan("local_1", &[]).assert_code(0);
        harness.set_env(marks::HOLDING, "");

        assert_eq!(switch_ons().len(), 2);
        assert!(store.is_held());
        assert_eq!(store.shown().len(), 1);
    });
}

/// The earliest switch-on counts, whether a record or this machine's setting has it. One that
/// can't be read could be any time, so it holds every session with a mark.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_goes_by_the_earliest_switch_on() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let mark = marks::mark("12:00", &serde_json::json!({}));
        store.append(&[mark.clone(), marks::switch_on("2026-12-01T11:00:00Z")]);
        harness.set_env(marks::HOLDING, "2026-12-01T13:00:00Z");

        assert!(store.is_held());

        store.append(&[marks::switch_on("2026-12-01T14:00:00Z")]);

        assert!(store.is_held());

        harness.set_env(marks::HOLDING, "");
        store.commit_log("alpha", &record::lines(&[mark, marks::switch_on("soon")]));

        assert!(store.is_held());
    });
}

/// A person's decision saves the switch-on too, so that it means the same on a machine without
/// the setting.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn hold_and_clear_save_the_switch_on() {
    for decision in ["hold", "clear"] {
        Harness::test(|harness| {
            let store = Store::new(harness);
            store.append(&[marks::mark("12:00", &serde_json::json!({}))]);
            harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");
            store.decide(decision, &[]).assert_code(0);
            harness.set_env(marks::HOLDING, "");

            // The next stop is found after that.
            let stop = marks::stop("r2", "15:00", "t1");
            let found = serde_json::json!({"time": null, "evidence": [stop]});
            store.append(&[marks::mark("15:00", &found)]);

            assert!(store.is_held(), "{decision}");
        });
    }
}

/// Only a person ends a mark. After that, the stops it listed hold nothing, and a new one
/// does.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_ends_a_hold_until_the_next_stop() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let session = Session::new(harness, "local_1", &[session::stopped("r1", "12:01")]);

        assert!(store.has_change(session.id()));

        let cleared = store.decide("clear", &[]);

        cleared.assert_code(0);

        assert_eq!(cleared.text().trim_end(), store.git(&["rev-parse", "main"]));
        assert_eq!(store.state(), ("cleared".to_owned(), false));
        assert_eq!(store.marks()[0]["history"][1]["by"], "Sam");
        assert!(!store.has_change(session.id()));

        store.decide("clear", &[]).assert_code(1);
        session.write(&[
            session::stopped("r1", "12:01"),
            session::stopped("r2", "12:02"),
        ]);

        assert!(store.has_change(session.id()));
        assert_eq!(store.state(), ("contaminated".to_owned(), true));
        assert_eq!(store.marks()[0]["count"], 2);
    });
}

/// A stop found after a clear holds the session only if it's from after the switch-on, and
/// the ones that the clear covers no longer count.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_covers_the_stops_it_lists() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T12:00:00Z");

        let store = Store::new(harness);
        let session = Session::new(harness, "local_1", &[session::stopped("r1", "12:30")]);

        assert!(store.has_change(session.id()));

        store.decide("clear", &[]).assert_code(0);
        session.write(&[
            session::stopped("r0", "11:30"),
            session::stopped("r1", "12:30"),
        ]);

        assert!(store.has_change(session.id()));
        assert_eq!(store.state(), ("contaminated".to_owned(), false));
    });
}

/// A subject can move from one session to another, and each session keeps its own mark.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_leaves_another_session_held() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let other = serde_json::json!({
            "session": "local_2",
            "topic": "contaminated_refusal_local_2",
            "evidence": [marks::stop("r2", "12:30", "t2")],
        });
        store.append(&[
            marks::mark("12:00", &serde_json::json!({})),
            marks::summary("during", "12:10"),
            marks::mark("12:30", &other),
        ]);
        store.succeed(
            &["contamination", "clear"],
            &["--subject", "alpha", "--session", "local_2", "--by", "Sam"],
        );

        assert_eq!(store.marks().len(), 2);
        assert_eq!(store.state(), ("contaminated".to_owned(), true));
        assert!(!store.shows("during"));
    });
}

/// A store can be shared by several machines, each with a branch of its own, so a mark from
/// one holds its session on all.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_ends_another_machines_mark() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let laptop = Store::on_branch(harness, "laptop");
        let studio = Store::on_branch(harness, "studio");
        studio.append(&[marks::mark("12:00", &serde_json::json!({}))]);
        laptop.append(&[marks::summary("during", "12:30")]);
        laptop.fetch(&studio, "studio");

        assert_eq!(laptop.state(), ("contaminated".to_owned(), true));
        assert!(!laptop.shows("during"));

        laptop.decide("clear", &[]).assert_code(0);

        assert_eq!(laptop.state(), ("cleared".to_owned(), false));
    });
}

/// A stop whose time isn't one may have come after the switch-on, and at any time before its
/// mark.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_holds_for_a_stop_without_a_time() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T13:00:00Z");

        let store = Store::new(harness);
        let stop = serde_json::json!({"message": "r1", "time": "soon", "transcript": "t1"});
        store.append(&[
            marks::summary("earlier", "10:00"),
            marks::mark("12:00", &serde_json::json!({"evidence": [stop]})),
        ]);

        let marks = store.marks();

        assert_eq!(marks[0]["held"], true);
        assert_eq!(
            marks[0]["holds"],
            serde_json::json!([{"start": "1970-01-01T00:00:00Z", "end": null}])
        );
        assert_eq!(store.shown().len(), 1);
    });
}

/// A person can hold a session whose stop was before the switch-on.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn hold_holds_an_older_stop() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-02T00:00:00Z");

        let store = Store::new(harness);

        store.decide("hold", &[]).assert_code(1);
        store.append(&[marks::mark(
            "12:00",
            &serde_json::json!({"state": "looks_clean"}),
        )]);

        assert_eq!(store.state(), ("looks_clean".to_owned(), false));

        store.decide("hold", &[]).assert_code(0);

        assert_eq!(store.state(), ("looks_clean".to_owned(), true));

        store.decide("clear", &[]).assert_code(0);

        assert_eq!(store.state(), ("cleared".to_owned(), false));
    });
}

/// Only a person ends a hold, and not a scan that finds another stop from before the switch-on.
/// It covers the same as any other.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn hold_lasts_past_the_next_scan() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-02T00:00:00Z");

        let store = Store::new(harness);
        let first = session::stopped("r1", "12:01");
        let session = Session::new(harness, "local_1", std::slice::from_ref(&first));

        assert!(store.has_change(session.id()));

        store.decide("hold", &[]).assert_code(0);

        assert_eq!(
            store.marks()[0]["holds"][0]["start"],
            "2026-12-01T11:01:00Z"
        );

        session.write(&[first, session::stopped("r2", "12:02")]);

        assert!(store.has_change(session.id()));
        assert_eq!(store.state(), ("contaminated".to_owned(), true));
    });
}

/// A program has to say which person decided, and can make sure that they saw the mark as it
/// is now.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_needs_a_person_who_saw_the_mark() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[marks::mark("12:00", &serde_json::json!({}))]);
        let before = store.git(&["rev-parse", "main"]);

        for decision in ["clear", "hold"] {
            store
                .run(
                    &["contamination", decision],
                    &["--subject", "alpha", "--session", "local_1"],
                )
                .assert_code(2);
            store
                .decide(decision, &["--since", "2026-12-01T11:00:00Z"])
                .assert_code(1);
        }

        assert_eq!(store.git(&["rev-parse", "main"]), before);

        let since = store.marks()[0]["since"].clone();
        let since = since.as_str().expect("a time is text");

        store.decide("clear", &["--since", since]).assert_code(0);
    });
}

/// From an hour before the stop until the clear, what was read from the session stays out of
/// `snapshot`, after the clear too. `read` still gives it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_leaves_out_what_a_hold_covers() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let clear =
            serde_json::json!({"state": "cleared", "time": "2026-12-01T14:00:00Z", "by": "Sam"});
        let other = serde_json::json!({"topic": "another_session", "time": session::at("12:30")});
        store.append(&[
            marks::summary("before", "10:59"),
            marks::summary("an_hour_before", "11:00"),
            marks::mark("12:00", &serde_json::json!({})),
            marks::summary("during", "13:00"),
            record::record(&other),
        ]);
        let topic = "contaminated_refusal_local_1".to_owned();

        assert_eq!(
            store.shown(),
            [
                ("another_session".to_owned(), "open".to_owned()),
                (topic.clone(), "needs_user".to_owned()),
                ("before".to_owned(), "open".to_owned()),
            ]
        );

        store.append(&[
            marks::mark("12:00", &clear),
            marks::summary("after", "14:00"),
        ]);

        assert_eq!(
            store.shown(),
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

/// What the Markdown shows is the same as in the JSON.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_leaves_it_out_of_the_markdown() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[
            marks::mark("12:00", &serde_json::json!({})),
            marks::summary("during_the_hold", "13:00"),
        ]);

        assert!(
            store
                .succeed(&["snapshot"], &[])
                .text()
                .contains("during_the_hold")
        );

        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        assert!(
            !store
                .succeed(&["snapshot"], &[])
                .text()
                .contains("during_the_hold")
        );
    });
}

/// A summary is left out by when it was written, as it was read from the session then, even if
/// it's of something that happened long before.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_leaves_out_a_late_summary_of_earlier_work() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let backfilled = record::with(
            marks::summary("backfilled", "13:00"),
            &serde_json::json!({"as_of": session::at("09:00"), "backfill": true}),
        );
        store.append(&[marks::mark("12:00", &serde_json::json!({})), backfilled]);

        assert!(!store.shows("backfilled"));
    });
}

/// The session's record names the transcripts that a hold covers, whatever became of them.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_leaves_out_a_deleted_transcript() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");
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

            record::with(marks::summary(topic, "13:00"), &source)
        };
        store.append(&[
            marks::mark("12:00", &serde_json::json!({})),
            from("earlier", "t0"),
            from("with_the_stop", "t1"),
            from("current", "t2"),
            from("another_sessions", "t3"),
        ]);

        assert_eq!(
            store.shown(),
            [
                ("another_sessions".to_owned(), "open".to_owned()),
                (
                    "contaminated_refusal_local_1".to_owned(),
                    "needs_user".to_owned()
                ),
            ]
        );
        assert_eq!(
            store.marks()[0]["transcripts"],
            serde_json::json!(["t0", "t1", "t2"])
        );
    });
}

/// A mark from before marks had reasons is one for a stopped reply.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_holds_for_a_mark_from_before_reasons() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let earlier = serde_json::json!({
            "type": "flagged",
            "topic": "flagged_local_1",
            "reason": null,
            "state": "flagged",
            "evidence": null,
            "refusals": [marks::stop("r1", "12:00", "t1")],
        });
        store.commit_log("alpha", &record::lines(&[marks::mark("12:00", &earlier)]));

        assert_eq!(store.state(), ("contaminated".to_owned(), true));

        store.decide("clear", &[]).assert_code(0);

        assert_eq!(store.state(), ("cleared".to_owned(), false));
        assert_eq!(
            store.shown(),
            [(
                "contaminated_refusal_local_1".to_owned(),
                "dormant".to_owned()
            )]
        );
    });
}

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

/// A newer version can mark a session for a reason that this one doesn't know, and it's held
/// all the same.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_holds_for_any_reason() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let fields = serde_json::json!({
            "reason": "leaked_key",
            "topic": "contaminated_leaked_key_local_1",
        });
        store.append(&[
            marks::mark("12:00", &fields),
            marks::summary("during", "12:30"),
        ]);

        assert_eq!(store.marks()[0]["reason"], "leaked_key");
        assert!(store.is_held());
        assert!(!store.shows("during"));
    });
}

/// Two stops that don't say which message they are of are two, so a clear of one leaves the
/// other holding the session.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn list_takes_stops_without_a_message_for_two() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        let stopped = |clock: &str| {
            let nameless = serde_json::json!({"message": null});
            let stop = record::with(marks::stop("r1", clock, "t1"), &nameless);

            marks::mark(clock, &serde_json::json!({"evidence": [stop]}))
        };
        let cleared = serde_json::json!({
            "state": "cleared",
            "by": "Sam",
            "evidence": [marks::stop("unknown", "12:00", "t1")],
        });
        store.commit_log(
            "alpha",
            &record::lines(&[
                stopped("12:00"),
                marks::mark("13:00", &cleared),
                stopped("15:00"),
            ]),
        );

        assert_eq!(
            store.marks()[0]["holds"],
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
fn clear_keeps_fields_it_doesnt_know() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let newer = serde_json::json!({"confidence": "high"});
        let stop = record::with(marks::stop("r1", "12:00", "t1"), &newer);
        store.append(&[marks::mark(
            "12:00",
            &serde_json::json!({"evidence": [stop], "scope": "turn"}),
        )]);

        let marks = store.marks();

        assert_eq!(marks[0]["unreadable"], false);
        assert_eq!(marks[0]["evidence"][0]["confidence"], "high");

        store.decide("clear", &[]).assert_code(0);

        assert_eq!(store.stored_marks()[1]["evidence"][0]["confidence"], "high");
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
