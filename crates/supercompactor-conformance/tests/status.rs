//! `status`: whether each subject's records keep up with its session, and what it prints.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::record;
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

/// What `times` gives for these times.
fn at(times: [Option<&str>; 3]) -> [Option<String>; 3] {
    times.map(|time| time.map(str::to_owned))
}

/// A subject's line has every field, null or empty where there's nothing to say.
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

        assert_eq!(
            states.status(&store, &[]),
            [serde_json::json!({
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
            })]
        );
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
        let error = record::with(
            session::reply("x1", "12:41", "API Error: 500"),
            &serde_json::json!({"isApiErrorMessage": true, "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "API Error: 500"}],
                "stop_reason": "stop_sequence",
            }}),
        );
        let of_subagent = record::with(
            session::reply("s1", "12:42", "Found it"),
            &serde_json::json!({"isSidechain": true}),
        );
        let tail = [running, error, of_subagent];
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

/// Without a `driver.yaml` or a driver, nothing watches a subject.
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

        let lock = states.lock("alpha");

        assert_eq!(driven(), (true, true));

        drop(lock);
        states.write("alpha", "driver.yaml", "audience: {team: The team}");

        assert_eq!(driven(), (true, false));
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
        let path = harness.path("states");
        let arguments = ["--all", "--states", path.to_str().expect("UTF-8")];

        assert_eq!(
            store.succeed(&["status"], &arguments).text(),
            [
                "subject  state    driven  watching  last turn end  cursor at     \
                 oldest unread  last record   context",
                "alpha    failing  yes     yes       12-01 12:31Z   12-01 12:01Z  \
                 12-01 12:31Z   -             -",
                "beta     unknown  no      ?         -              -             \
                 -              12-02 09:05Z  -",
                "",
                "alpha: no answer",
                "beta: no state directory",
                "",
            ]
            .join("\n")
        );
    });
}
