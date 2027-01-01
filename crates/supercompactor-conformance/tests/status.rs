//! `status`: whether each subject's records keep up with its session, and what it prints.

use std::collections::BTreeMap;

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::record;
use supercompactor_conformance::secrets;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;
use supercompactor_conformance::state::States;
use supercompactor_conformance::store::Store;

/// A record of `subject`.
fn of(subject: &str) -> serde_json::Value {
    record::record(&serde_json::json!({"subject": subject}))
}

/// Two finished turns, whose replies are `a1` and `a2`.
fn two_turns() -> Vec<serde_json::Value> {
    vec![
        session::prompt("p1", "12:00", "One"),
        session::reply("a1", "12:01", "Done"),
        session::prompt("p2", "12:30", "Two"),
        session::reply("a2", "12:31", "Done too"),
    ]
}

/// What `status` says of the one subject it shows.
#[track_caller]
fn status(states: &States, store: &Store, extra: &[&str]) -> serde_json::Value {
    let mut statuses = states.status(store, extra);

    assert_eq!(statuses.len(), 1, "{statuses:?}");

    statuses.remove(0)
}

/// The minutes at which `status` says that the one subject it shows was read up to, had its
/// oldest unread turn end, and had its last one.
#[track_caller]
fn times(states: &States, store: &Store) -> [Option<String>; 3] {
    let status = status(states, store, &[]);

    ["cursor_at", "oldest_unread", "last_turn_end"]
        .map(|field| status[field].as_str().map(|time| time[11..16].to_owned()))
}

/// What `status` prints of the state directories, with `extra` arguments.
#[track_caller]
fn print(harness: &Harness, store: &Store, extra: &[&str]) -> String {
    let directory = harness.path("states");
    let states = ["--states", directory.to_str().expect("UTF-8")];

    store
        .succeed(&["status"], &[&states, extra].concat())
        .text()
        .to_owned()
}

/// Each line of a table, by the names of its columns. They're two spaces or more apart.
fn read_table(table: &str) -> Vec<BTreeMap<String, String>> {
    let (header, lines) = table.split_once('\n').expect("the table has a header");

    let starts: Vec<usize> = (0..header.len())
        .filter(|&i| !header[i..].starts_with(' '))
        .filter(|&i| i == 0 || header[..i].ends_with("  "))
        .collect();

    let cell = |line: &str, column: usize| {
        let end = starts.get(column + 1).map_or(line.len(), |&end| end);

        line[starts[column]..end.min(line.len())].trim().to_owned()
    };

    lines
        .lines()
        .map(|line| {
            (0..starts.len())
                .map(|column| (cell(header, column), cell(line, column)))
                .collect()
        })
        .collect()
}

/// What `times` gives for these times.
fn at(times: [Option<&str>; 3]) -> [Option<String>; 3] {
    times.map(|time| time.map(str::to_owned))
}

/// A subject's line has every field, null or empty where there's nothing to say. Later versions can
/// have more.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_prints_every_field() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[of("alpha")]);
        let states = States::new(harness);
        Session::new(harness, "local_1", &two_turns());
        states.add_driven("alpha", "local_1");
        states.write("alpha", "cursor", "a1");
        let _lock = states.lock("alpha");

        let expected = serde_json::json!({
            "subject": "alpha",
            "state": "behind",
            "watching": true,
            "session": "local_1",
            "summarizer": null,
            "last_turn_end": "2026-12-01T12:31:00Z",
            "cursor_at": "2026-12-01T12:01:00Z",
            "oldest_unread": "2026-12-01T12:31:00Z",
            "last_record": of("alpha")["time"],
            "context": null,
            "roll": false,
            "note": null,
            "driven": true,
            "error": null,
            "open_step": null,
            "waits_on": [],
            "flags": [],
        });

        let statuses = states.status(&store, &[]);

        assert_eq!(statuses.len(), 1);

        for (field, value) in expected.as_object().expect("a status is an object") {
            assert_eq!(statuses[0].get(field), Some(value), "{field}");
        }
    });
}

/// The first that applies: stopped, failing, behind, unknown, ok.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_judges_a_subject() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let states = States::new(harness);
        let judge = |extra: &[&str]| status(&states, &store, extra)["state"].clone();
        let session = Session::new(harness, "local_1", &two_turns());
        states.add_driven("alpha", "local_1");
        states.write("alpha", "cursor", "a1");
        states.write("alpha", "driver-error", "2026-12-01T12:40:00Z: no answer");

        assert_eq!(judge(&[]), "stopped");

        let lock = states.lock("alpha");

        assert_eq!(judge(&[]), "failing");

        std::fs::remove_file(states.path("alpha", "driver-error")).expect("removing the error");

        assert_eq!(judge(&[]), "behind");
        assert_eq!(judge(&["--stale", "99999d"]), "ok");

        states.write("alpha", "cursor", "a2");

        assert_eq!(judge(&[]), "ok");

        std::fs::remove_file(session.path()).expect("removing the transcript");

        assert_eq!(judge(&[]), "unknown");

        drop(lock);

        assert_eq!(judge(&[]), "stopped");
    });
}

/// Unless it's told how long, a subject is behind once a turn has been unread for 15 minutes.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_allows_a_quarter_of_an_hour() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let states = States::new(harness);
        states.add_driven("alpha", "local_1");
        states.write("alpha", "cursor", "a1");
        let _lock = states.lock("alpha");

        // A record without a time is given the current one.
        store.append(&[record::record(&serde_json::json!({"time": null}))]);
        let now = store.read_field("time", &[]).remove(0);
        let now = now.as_str().expect("a time is a string");

        // The same clock time is that much earlier in a zone that's ahead.
        for (zone, state) in [("+00:10", "ok"), ("+00:20", "behind")] {
            let unread = session::reply("a2", "12:31", "Done too");
            let entries = [
                session::reply("a1", "12:01", "Done"),
                session::written_at(unread, Some(&now.replace('Z', zone))),
            ];
            Session::new(harness, "local_1", &entries);

            assert_eq!(status(&states, &store, &[])["state"], state, "{zone}");
        }
    });
}

/// A turn that's still running isn't unread, and neither is a turn end that a rewind undid
/// or that the cursor has passed in an earlier copy.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_finds_the_oldest_unread_turn() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let states = States::new(harness);
        states.add_driven("alpha", "local_1");
        states.write("alpha", "cursor", "a1");
        let times = || times(&states, &store);
        let turns = two_turns();
        let third = session::reply("a3", "12:36", "Done again");
        let running = session::prompt("p3", "12:40", "Three");
        let failed = session::failed("x1", "12:41");
        let of_subagent = session::of_subagent(session::reply("s1", "12:42", "Found it"));
        let tail = [running, failed, of_subagent];
        let mut session = Session::new(harness, "local_1", &[&turns[..], &[third]].concat());

        assert_eq!(times(), at([Some("12:01"), Some("12:31"), Some("12:36")]));

        session.write(&[&turns[..], &tail].concat());

        assert_eq!(times(), at([Some("12:01"), Some("12:31"), Some("12:31")]));

        session.start_transcript(
            "second",
            &[&turns[..2], &[session::prompt("p4", "12:50", "Instead")]].concat(),
        );

        assert_eq!(times(), at([Some("12:01"), None, Some("12:01")]));

        session.write(&[&turns[..2], &[session::reply("a4", "12:51", "Done")]].concat());

        assert_eq!(times(), at([Some("12:01"), Some("12:51"), Some("12:51")]));

        states.write("alpha", "cursor", "gone");

        assert_eq!(times(), at([None, None, Some("12:51")]));
        assert_eq!(status(&states, &store, &[])["state"], "stopped");
    });
}

/// A session can go back to an older transcript. What was read to its end has nothing
/// unread, though the last turn end is in the other one.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_reads_transcripts_in_their_order() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let states = States::new(harness);
        let mut session = Session::new(harness, "local_1", &[session::reply("a2", "12:31", "New")]);
        session.start_transcript("older", &[session::reply("a1", "12:01", "Old")]);
        states.add_driven("alpha", "local_1");
        states.write("alpha", "cursor", "a1");

        assert_eq!(
            times(&states, &store),
            at([Some("12:01"), None, Some("12:31")])
        );

        // The oldest unread turn is the earliest by its time.
        let turns = [
            session::reply("a0", "11:00", "Older"),
            session::reply("a1", "12:01", "Old"),
        ];
        session.start_transcript("first", &[session::reply("a3", "12:40", "Newer")]);
        session.start_transcript("oldest", &turns);
        states.write("alpha", "cursor", "a2");

        assert_eq!(
            times(&states, &store),
            at([Some("12:31"), Some("11:00"), Some("12:40")])
        );
    });
}

/// A note says what's missing.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_notes_what_it_cant_tell() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let states = States::new(harness);
        let note = || {
            let status = status(&states, &store, &[]);

            (
                status["state"].clone(),
                status["note"].as_str().unwrap_or_default().to_owned(),
            )
        };
        let session = Session::new(harness, "local_1", &[session::prompt("p1", "12:00", "One")]);
        states.add_driven("alpha", "local_1");
        let _lock = states.lock("alpha");

        assert_eq!(
            note(),
            (
                serde_json::json!("ok"),
                "no cursor; no turn end yet".to_owned()
            )
        );

        session.write(&two_turns());

        assert_eq!(
            note(),
            (serde_json::json!("behind"), "no cursor".to_owned())
        );

        states.write("alpha", "cursor", "gone");

        assert_eq!(
            note(),
            (serde_json::json!("behind"), "cursor not found".to_owned())
        );

        states.write("alpha", "session", "local_2");

        let (state, reason) = note();

        assert_eq!(state, "unknown");
        assert!(reason.contains("local_2"), "{reason}");

        std::fs::remove_file(states.path("alpha", "session")).expect("removing the session");

        assert_eq!(
            note(),
            (serde_json::json!("unknown"), "no session file".to_owned())
        );
    });
}

/// A subject whose driving stopped for a call that wasn't the account's fault stays stopped
/// until a person removes the file, so it says which.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_tells_why_driving_stopped() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let states = States::new(harness);
        states.add_driven("alpha", "local_1");
        states.write("alpha", "driver-error", "an earlier failure");
        let error = || {
            let error = status(&states, &store, &[])["error"].clone();

            error.as_str().expect("there's an error").to_owned()
        };

        assert_eq!(error(), "an earlier failure");

        states.write("alpha", "driver-stopped", "2026-12-01T12:40:00Z: cut off");
        let path = states.path("alpha", "driver-stopped");
        let path = path.to_str().expect("UTF-8");

        assert!(
            error().contains("2026-12-01T12:40:00Z: cut off"),
            "{}",
            error()
        );
        assert!(error().contains(path), "{}", error());

        // The file counts even when nothing could be written to it.
        std::fs::write(path, "").expect("emptying the file");

        assert!(error().contains(path), "{}", error());
    });
}

/// A mark shows, and holds its session from the switch-on.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_shows_a_marked_session() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let states = States::new(harness);
        Session::new(harness, "local_1", &two_turns());
        states.add_driven("alpha", "local_1");

        // Only its mark has the table name the session.
        assert!(!print(harness, &store, &[]).contains("local_1"));

        store.append(&[marks::mark("12:00", &serde_json::json!({}))]);
        let look = || {
            let flags = status(&states, &store, &[])["flags"].clone();
            let table = print(harness, &store, &[]);

            assert_eq!(flags.as_array().map(Vec::len), Some(1), "{flags}");
            assert_eq!(flags[0]["session"], "local_1");
            assert_eq!(flags[0]["unreadable"], false);
            assert!(table.contains("local_1"), "{table}");

            (flags[0]["held"] == true, table)
        };

        let (is_held, unheld) = look();

        assert!(!is_held);

        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");
        let (is_held, held) = look();

        assert!(is_held);
        assert_ne!(held, unheld);
    });
}

/// If a subject's log can't be read, its session shows as held, holding switched on or not.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_holds_a_session_if_the_log_cant_be_read() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.commit_log("alpha", "{\"not json\n");
        let states = States::new(harness);
        states.add_driven("alpha", "local_1");
        let status = status(&states, &store, &[]);
        let note = status["note"].as_str().expect("there's a note");

        assert_eq!(status["flags"][0]["session"], "local_1");
        assert_eq!(status["flags"][0]["held"], true);
        assert!(note.contains("can't be read"), "{note}");
        assert!(print(harness, &store, &[]).contains("can't be read"));
    });
}

/// The same goes for a store that isn't there, and for one with a branch that git can't read, as
/// that may have a mark. Only what `--all` would add can't be told then, so that fails.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_holds_every_session_if_the_store_cant_be_read() {
    for is_lost in [true, false] {
        Harness::test(|harness| {
            let store = Store::new(harness);
            store.append(&[marks::summary("work", "12:30")]);
            let states = States::new(harness);
            states.add_driven("alpha", "local_1");
            states.add_driven("beta", "local_2");

            if is_lost {
                std::fs::rename(store.path(), harness.path("elsewhere"))
                    .expect("moving the store away");
            } else {
                std::fs::write(store.path().join(".git/refs/heads/studio"), "0123\n")
                    .expect("breaking a branch");
            }

            for (subject, session) in [("alpha", "local_1"), ("beta", "local_2")] {
                let status = &states.status(&store, &["--subject", subject])[0];
                let note = status["note"].as_str().expect("there's a note");

                assert_eq!(status["flags"][0]["session"], session, "{status}");
                assert_eq!(status["flags"][0]["held"], true, "{status}");
                assert!(note.contains("records can't be read"), "{note}");
            }

            let directory = harness.path("states");
            let states = ["--states", directory.to_str().expect("UTF-8"), "--all"];

            store.run(&["status"], &states).assert_code(1);
        });
    }
}

/// Every text that it prints has its keys blanked: here the open step, and the error.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_blanks_keys() {
    Harness::test(|harness| {
        let (_, key) = secrets::samples().swap_remove(0);
        let items = serde_json::json!({"items": [
            {"content": format!("Rotate {key}"), "status": "in_progress"},
        ]});
        let entries = [
            session::tool_call("a1", "12:00", "c1", "mcp__ccd_turn__update_plan", &items),
            session::tool_result("u1", "12:01", "c1", &serde_json::json!("Plan updated.")),
            session::reply("a2", "12:02", "Done for now."),
        ];
        Session::new(harness, "local_1", &entries);
        let store = Store::new(harness);
        let states = States::new(harness);
        states.add_driven("alpha", "local_1");
        states.write("alpha", "driver-error", &format!("no answer to {key}"));

        for format in [&[][..], &["--json"]] {
            let printed = print(harness, &store, format);

            assert!(printed.contains("Rotate"), "{printed}");
            assert!(printed.contains("no answer to"), "{printed}");
            assert!(!printed.contains(&key), "{printed}");
        }
    });
}

/// Without a `driver.yaml`, nothing watches a subject.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_tells_if_a_subject_is_driven() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let states = States::new(harness);
        states.write("alpha", "session", "local_1");
        let driven = || {
            let status = status(&states, &store, &[]);

            (status["driven"] == true, status["watching"] == true)
        };

        assert_eq!(driven(), (false, false));

        states.write("alpha", "driver.yaml", "audience: {team: The team}");

        assert_eq!(driven(), (true, false));

        let _lock = states.lock("alpha");

        assert_eq!(driven(), (true, true));
    });
}

/// It shows the subjects with a state directory, in order, and with `--all` the store's
/// others too. `--subject` shows only those named.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_picks_its_subjects() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[of("alpha"), of("retired")]);
        let states = States::new(harness);
        states.add_driven("beta", "local_2");
        states.add_driven("alpha", "local_1");
        harness.write("states/notes.txt", "not a subject");
        let names = |extra: &[&str]| -> Vec<serde_json::Value> {
            states
                .status(&store, extra)
                .iter()
                .map(|status| status["subject"].clone())
                .collect()
        };

        assert_eq!(names(&[]), ["alpha", "beta"]);
        assert_eq!(names(&["--all"]), ["alpha", "beta", "retired"]);
        assert_eq!(names(&["--subject", "retired"]), ["retired"]);
        assert_eq!(
            names(&["--subject", "beta", "--subject", "alpha"]),
            ["alpha", "beta"]
        );

        let retired = status(&states, &store, &["--subject", "retired"]);

        assert_eq!(retired["state"], "unknown");
        assert_eq!(retired["watching"], serde_json::Value::Null);
        assert_eq!(retired["note"], "no state directory");

        store
            .run(&["status"], &["--all", "--subject", "alpha"])
            .assert_code(2);
    });
}

/// Where the state directories are can come from a setting. Naming none, or a directory
/// that isn't there, is an error.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_takes_the_states_from_a_setting() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let states = States::new(harness);
        states.add_driven("alpha", "local_1");

        store.run(&["status"], &["--json"]).assert_code(2);
        store
            .run(&["status"], &["--json", "--states", "gone"])
            .assert_code(2);

        let path = harness.path("states");
        harness.set_env("SUPERCOMPACTOR_STATES", path.to_str().expect("UTF-8"));

        assert_eq!(
            store.succeed(&["status"], &["--json"]).json()[0]["subject"],
            "alpha"
        );
    });
}

/// A record in the store counts by when it was written.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_finds_the_last_record() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let at = |time: &str| record::with(of("alpha"), &serde_json::json!({"time": time}));
        store.append(&[at("2026-12-01T10:00:00Z"), at("2026-12-03T10:00:00Z")]);
        store.append(&[at("2026-12-02T10:00:00Z")]);
        let states = States::new(harness);
        states.add_driven("alpha", "local_1");

        assert_eq!(
            status(&states, &store, &[])["last_record"],
            "2026-12-03T10:00:00Z"
        );
    });
}

/// Without `--json`, it's a table, with the notes below it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_prints_a_table() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[record::with(
            of("beta"),
            &serde_json::json!({"time": "2026-12-02T09:05:00Z"}),
        )]);
        let states = States::new(harness);
        Session::new(harness, "local_1", &two_turns());
        states.add_driven("alpha", "local_1");
        states.write("alpha", "cursor", "a1");
        states.write("alpha", "driver-error", "no answer");
        let _lock = states.lock("alpha");
        let printed = print(harness, &store, &["--all"]);
        let (table, notes) = printed
            .split_once("\n\n")
            .expect("there's an empty line between the table and the notes");
        let rows = read_table(table);

        assert_eq!(rows.len(), 2, "{table}");

        for (column, alpha, beta) in [
            ("subject", "alpha", "beta"),
            ("state", "failing", "unknown"),
            ("driven", "yes", "no"),
            ("watching", "yes", "?"),
            ("last turn end", "12-01 12:31Z", "-"),
            ("cursor at", "12-01 12:01Z", "-"),
            ("oldest unread", "12-01 12:31Z", "-"),
            ("last record", "-", "12-02 09:05Z"),
        ] {
            assert_eq!(
                rows.iter().map(|row| &row[column]).collect::<Vec<_>>(),
                [alpha, beta],
                "{column}"
            );
        }

        assert_eq!(notes, "alpha: no answer\nbeta: no state directory\n");
    });
}
