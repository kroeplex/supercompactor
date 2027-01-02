//! `claude-code drive`: following sessions, calling the model on each new part, and never
//! sending a part again that a stopped reply could be hiding in.

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use nix::sys::signal::Signal;
use nix::unistd::Pid;
use supercompactor_conformance::drive;
use supercompactor_conformance::drive::Driven;
use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::process;
use supercompactor_conformance::record;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;
use supercompactor_conformance::store::Store;

/// How long `drive` gets to do what it shouldn't.
const A_WHILE: Duration = Duration::from_secs(2);

/// A limit for a model call that takes too long. On a busy computer, it can take seconds to start,
/// and it has to come to what the test is about.
const TIME_TO_START: &str = "5s";

/// The turn `number`: the prompt `p<number>` at half past that hour, and the reply
/// `a<number>` a minute on.
fn turn(number: usize) -> Vec<serde_json::Value> {
    vec![
        session::prompt(
            &format!("p{number}"),
            &format!("{number:02}:30"),
            &format!("Ask {number}"),
        ),
        session::reply(
            &format!("a{number}"),
            &format!("{number:02}:31"),
            &format!("Answer {number}"),
        ),
    ]
}

/// The turns up to `last`.
fn turns(last: usize) -> Vec<serde_json::Value> {
    (1..=last).flat_map(turn).collect()
}

/// `entries`, as if written after any clear that a test makes.
fn after_now(entries: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    let time = serde_json::json!({"timestamp": "2099-01-01T00:00:00Z"});

    entries
        .into_iter()
        .map(|entry| record::with(entry, &time))
        .collect()
}

/// A record as the model returns it, on what was read up to the reply `a<number>`, with each
/// of `fields` set.
fn summary(number: usize, fields: &serde_json::Value) -> serde_json::Value {
    let summary = serde_json::json!({
        "type": "summary",
        "topic": "release_notes",
        "title": "Write the release notes",
        "text": format!("Did part {number}."),
        "audience": "team",
        "last": session::at(&format!("{number:02}:31")),
    });

    record::with(summary, fields)
}

/// Each record that `driven`'s store holds, without when it was written.
fn stored(driven: &Driven) -> Vec<serde_json::Value> {
    driven
        .store
        .read(&[])
        .into_iter()
        .map(|entry| record::with(entry["record"].clone(), &serde_json::json!({"time": null})))
        .collect()
}

/// What the model returns is stored with where it came from, and the cursor moves on.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_stores_what_the_model_returns() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(3), Some("a1"));
        let links = serde_json::json!(["https://example.com/pulls/1"]);
        let fields = serde_json::json!({"links": links});
        let written_differently =
            serde_json::json!({"last": "2026-12-01T03:31:00+00:00", "action": "None"});
        driven.reply(
            1,
            &[
                summary(2, &fields),
                record::with(summary(3, &fields), &written_differently),
            ],
        );
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a3"));

        drive::stop(drive);

        let source = |last: &str| {
            serde_json::json!({
                "transcript": "t1",
                "first": "p2",
                "last": last,
                "after": "a1",
                "end": "a3",
                "session": "local_1",
            })
        };
        let expected = |number: usize, last: &str| {
            let fields = serde_json::json!({
                "subject": "alpha",
                "links": links,
                "last": null,
                "source": source(last),
            });

            record::with(summary(number, &serde_json::json!({})), &fields)
        };

        assert_eq!(stored(&driven), [expected(2, "a2"), expected(3, "a3")]);
        assert_eq!(driven.prompts().len(), 1);

        // It's the time that it was written, and not when what it's about happened.
        for time in driven.store.read_field("time", &[]) {
            assert!(time.as_str() > Some(&session::at("23:59")), "{time}");
        }
    });
}

/// Unless it's told another command, it calls Claude Code, through `claude-code call`.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_calls_claude_code_by_default() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        let records = [summary(2, &serde_json::json!({}))];
        let result = serde_json::json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "stop_reason": "end_turn",
            "structured_output": {"records": records},
        });
        let claude = harness.write("bin/claude", "");
        process::write_program(
            &claude,
            &format!("#!/bin/sh\ncat > /dev/null\ncat << 'END'\n{result}\nEND\n"),
        );

        // It can't find a real Claude Code there.
        let path = format!("{}:/usr/bin:/bin", harness.path("bin").display());
        harness.set_env("PATH", &path);

        let drive = driven.start_with_its_own_call(&[]);
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        assert_eq!(driven.store.read_field("text", &[]), ["Did part 2."]);
    });
}

/// Whatever else a record may have is stored with it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_stores_every_field() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        let about = serde_json::json!({
            "links": ["https://example.com/pulls/1"],
            "continues": "first_draft",
            "related": ["sign_off"],
            "status": "in review",
            "proposed_type": "milestone",
        });
        let asked = serde_json::json!({
            "type": "needs_user",
            "topic": "sign_off",
            "action": "Sign it off",
            "blocking": true,
            "refused": "Bash: git push",
        });
        driven.reply(1, &[summary(2, &about), summary(2, &asked)]);
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        let stored = stored(&driven);

        assert_eq!(stored.len(), 2);

        for (record, fields) in stored.iter().zip([about, asked]) {
            assert_eq!(record::with(record.clone(), &fields), *record);
        }
    });
}

/// A record's source is in the transcript of the message that the model says it goes up to,
/// the last one if several have that time.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_finds_the_source_of_a_record() {
    Harness::test(|harness| {
        let mut driven = Driven::new(harness, &turns(2), Some("a1"));
        let same_time = session::prompt("p4", "03:31", "Ask 4");
        driven
            .session
            .start_transcript("t2", &[turns(3), vec![same_time]].concat());
        driven.reply(
            1,
            &[
                summary(2, &serde_json::json!({})),
                summary(3, &serde_json::json!({})),
            ],
        );
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("p4"));

        drive::stop(drive);

        let sources: Vec<[serde_json::Value; 3]> = stored(&driven)
            .iter()
            .map(|record| {
                ["transcript", "first", "last"].map(|name| record["source"][name].clone())
            })
            .collect();

        assert_eq!(sources, [["t1", "p2", "a2"], ["t2", "p3", "p4"]]);
    });
}

/// The model is given the new part of the session, the subject with whom it's for, and what's
/// open, on stdin, and two files: its instructions, and its output's JSON schema.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_gives_the_model_what_it_needs() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        let ask = serde_json::json!({
            "type": "needs_user",
            "topic": "sign_off",
            "text": "Waits for a yes.",
            "action": "Sign it off",
        });
        let done = serde_json::json!({
            "type": "topic_dormant",
            "topic": "first_draft",
            "title": "Write the first draft",
        });
        driven
            .store
            .append(&[record::record(&ask), record::record(&done)]);
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        let prompt = &driven.prompts()[0];
        let keeps = |name: &str| {
            std::fs::read_to_string(driven.call_path(1, name)).expect("reading what a call kept")
        };
        let given = [
            "alpha",
            "team",
            "The team",
            "Ask 2",
            "Answer 2",
            "sign_off",
            "Waits for a yes.",
            "first_draft",
            "Write the first draft",
        ];

        for text in given {
            assert!(prompt.contains(text), "{text:?} isn't in {prompt}");
        }

        assert!(!prompt.contains("Answer 1"), "{prompt}");
        assert!(!keeps("instructions").is_empty());
        assert!(!std::path::Path::new(keeps("instructions-path").trim_end()).exists());

        let schema: serde_json::Value =
            serde_json::from_str(&keeps("schema")).expect("the schema is JSON");

        assert_eq!(schema["properties"]["records"]["type"], "array");
    });
}

/// What's still open of the records that were written late hasn't been news to anyone. So the
/// next call that isn't late itself is asked about it again.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_asks_again_about_what_was_written_late() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        let ask = |topic: &str, late: bool| {
            record::record(&serde_json::json!({
                "type": "needs_user",
                "topic": topic,
                "text": "Waits for a yes.",
                "backfill": late,
            }))
        };
        driven
            .store
            .append(&[ask("written_late", true), ask("written_live", false)]);
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        let prompt = &driven.prompts()[0];

        // Both are shown among what's open, and only one is asked about.
        assert!(
            prompt.matches("written_late").count() > prompt.matches("written_live").count(),
            "{prompt}"
        );
    });
}

/// Each turn's end has the model called on what's new since the last call.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_goes_on_as_turns_end() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        driven.reply(2, &[summary(3, &serde_json::json!({}))]);
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));
        driven.settle();
        driven.session.write(&turns(3));
        driven.wait_for("cursor", Some("a3"));

        drive::stop(drive);

        let prompts = driven.prompts();

        assert_eq!(prompts.len(), 2);
        assert!(prompts[1].contains("Answer 3"), "{}", prompts[1]);
        assert!(!prompts[1].contains("Answer 2"), "{}", prompts[1]);
        assert_eq!(stored(&driven)[0]["source"]["after"], "a2");
    });
}

/// After a rewind, or once the subject has another session, it's that one that's followed.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_follows_a_subject_to_another_transcript() {
    Harness::test(|harness| {
        let mut driven = Driven::new(harness, &turns(3), Some("a1"));
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a3"));
        driven.settle();
        driven
            .session
            .start_transcript("t2", &[turns(2), turn(4)].concat());
        driven.wait_for("cursor", Some("a4"));
        driven.settle();
        Session::new(harness, "local_2", &turn(5));
        driven.states.write("alpha", "session", "local_2");
        driven.wait_for("cursor", Some("a5"));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 3);
    });
}

/// A subject can get another session while a call on its last one runs. That one is read next.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_goes_on_in_a_session_that_it_gets_during_a_call() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        driven.answer(1, &driven.answer_once("go"));
        let drive = driven.start(&[]);
        driven.wait_for_calls(1);

        Session::new(harness, "local_2", &turn(5));
        driven.states.write("alpha", "session", "local_2");
        harness.write("go", "");
        driven.wait_for("cursor", Some("a5"));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 2);
    });
}

/// A mark stays with its session. A subject that has moved on to another one is summarized.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_summarizes_the_session_after_a_held_one() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let stopped = [turns(2), vec![session::stopped("r1", "03:00")]].concat();
        let driven = Driven::new(harness, &stopped, Some("a1"));
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("r1"));
        driven.settle();

        assert_eq!(driven.prompts().len(), 0);

        Session::new(harness, "local_2", &turn(5));
        driven.states.write("alpha", "session", "local_2");
        driven.wait_for("cursor", Some("a5"));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 1);
        assert!(driven.store.is_held());
    });
}

/// A turn whose replies all match `skip`, and that no person started, only moves the cursor.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_makes_no_call_for_a_routine_turn() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        driven.states.write(
            "alpha",
            "driver.yaml",
            "audience: {team: The team}\nskip: '^heartbeat: .*$'",
        );
        let scheduled = serde_json::json!({"turnOrigin": "scheduled"});
        let heartbeat = [
            record::with(session::prompt("p3", "03:03", "tick"), &scheduled),
            session::reply("a3", "03:04", "heartbeat: all quiet"),
        ];
        let asked = [
            session::prompt("p4", "03:05", "All well?"),
            session::reply("a4", "03:06", "heartbeat: yes"),
        ];
        driven.reply(1, &[summary(2, &serde_json::json!({}))]);
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));
        driven.settle();
        driven.session.write(&[&turns(2), &heartbeat[..]].concat());
        driven.wait_for("cursor", Some("a3"));

        assert_eq!(driven.prompts().len(), 1);

        driven.settle();
        driven
            .session
            .write(&[&turns(2), &heartbeat[..], &asked].concat());
        driven.wait_for("cursor", Some("a4"));

        drive::stop(drive);

        let prompts = driven.prompts();

        assert_eq!(prompts.len(), 2);
        assert!(!prompts[1].contains("all quiet"), "{}", prompts[1]);
    });
}

/// What's too long for one call is read in parts that end with a turn. The records of all but
/// the last are marked as written late, with the time that they're from.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_catches_up_a_part_at_a_time() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(4), Some("a1"));

        for number in 1..=3 {
            driven.reply(number, &[summary(number + 1, &serde_json::json!({}))]);
        }

        let drive = driven.start(&["--max-chars", "150"]);
        driven.wait_for("cursor", Some("a4"));

        drive::stop(drive);

        let late: Vec<(serde_json::Value, serde_json::Value)> = stored(&driven)
            .iter()
            .map(|record| (record["backfill"].clone(), record["as_of"].clone()))
            .collect();
        let null = serde_json::Value::Null;

        assert_eq!(
            late,
            [
                (
                    serde_json::json!(true),
                    serde_json::json!("2026-12-01T02:31:00Z")
                ),
                (
                    serde_json::json!(true),
                    serde_json::json!("2026-12-01T03:31:00Z")
                ),
                (null.clone(), null),
            ]
        );
        assert_eq!(
            driven
                .usage()
                .iter()
                .map(|entry| &entry["window"])
                .collect::<Vec<_>>(),
            ["backfill", "backfill", "live"]
        );
    });
}

/// A subject that hasn't been read starts with its session's latest turns, as many as fit,
/// and `start` says from when.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_starts_with_the_latest_turns() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(4), None);
        let drive = driven.start(&["--max-chars", "150"]);
        driven.wait_for("cursor", Some("a4"));

        drive::stop(drive);

        let prompts = driven.prompts();

        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("Answer 4"), "{}", prompts[0]);
        assert!(!prompts[0].contains("Answer 3"), "{}", prompts[0]);
        assert_eq!(
            driven.states.read("alpha", "start"),
            Some(session::at("04:30"))
        );
    });
}

/// A subject that's read from the start again, without a cursor, keeps the `start` that it
/// has, since its earlier records go back that far.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_keeps_an_earlier_start() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), None);
        let start = session::at("00:30");
        driven.states.write("alpha", "start", &start);
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        assert_eq!(driven.states.read("alpha", "start"), Some(start));
    });
}

/// A turn that ends while the model is being called is read next, with no other turn to wake
/// for.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_notices_a_turn_that_ends_during_a_call() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        driven.answer(1, &driven.answer_once("go"));
        let drive = driven.start(&[]);
        driven.wait_for_calls(1);

        // If the call is cut off, the version that runs next has to find this.
        assert_eq!(
            driven.states.read("alpha", "driver-calling").as_deref(),
            Some("a2")
        );

        driven.session.write(&turns(3));
        harness.write("go", "");
        driven.wait_for("cursor", Some("a3"));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 2);
    });
}

/// A failure of the account, such as a rate limit, is temporary: the same part is sent again,
/// and until then `status` says what's wrong.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_retries_when_the_account_failed() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        driven.answer(1, "echo 'Too many requests' >&2; exit 75");
        driven.answer(2, &driven.answer_once("go"));
        let drive = driven.start(&[]);
        driven.wait_for_calls(2);
        let status = driven.states.status(&driven.store, &[]).remove(0);

        assert_eq!(status["state"], "failing");
        assert!(
            status["error"]
                .as_str()
                .is_some_and(|error| error.contains("Too many requests")),
            "{status}"
        );
        assert_eq!(driven.states.read("alpha", "cursor").as_deref(), Some("a1"));

        harness.write("go", "");
        driven.wait_for("cursor", Some("a2"));
        driven.wait_for("driver-error", None);

        drive::stop(drive);

        let prompts = driven.prompts();

        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[0], prompts[1]);
    });
}

/// Each time in a row that the account fails, the next try takes twice as long to come.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_waits_longer_after_each_failure() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));

        for number in 1..=2 {
            driven.answer(number, "exit 75");
        }

        let drive = driven.start(&["--max-retry-delay", "1h"]);
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        assert!(driven.waited(2) >= drive::RETRY_DELAY);
        assert!(driven.waited(3) >= 2 * drive::RETRY_DELAY);
    });
}

/// No try takes longer to come than `--max-retry-delay`. Without it, the last one here would take
/// eight times as long as the first.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_waits_no_longer_than_its_limit() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));

        for number in 1..=4 {
            driven.answer(number, "exit 75");
        }

        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        assert!(driven.waited(5) < 8 * drive::RETRY_DELAY);
    });
}

/// A stop that's written before the next try holds the session, so nothing is sent again.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_looks_for_a_stop_before_it_retries() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let driven = Driven::new(harness, &turns(2), Some("a1"));
        let stopped = [turns(2), vec![session::stopped("r1", "03:00")]].concat();
        let later = harness.write("later", record::lines(&stopped));
        let transcript = driven.session.path();
        driven.answer(
            1,
            &format!(
                "cp '{}' '{}'; exit 75",
                later.display(),
                transcript.display()
            ),
        );
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("r1"));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 1);
    });
}

/// Every subject's calls use the account, so they all wait when it fails.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_waits_with_every_subject_when_the_account_failed() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        driven.states.add_driven("beta", "local_1");
        driven.states.write("beta", "cursor", "a1");
        driven.answer(1, "exit 75");
        let drive = driven.start(&["--concurrency", "1"]);
        driven.wait_for_calls(2);

        drive::stop(drive);

        assert!(driven.waited(2) >= drive::RETRY_DELAY);
    });
}

/// A call that the model's safeguards stopped isn't sent again, nor is one that fails in any other
/// way that isn't the account's, as a stop could be why. Its subject is left alone until a person
/// removes the file that says why, and then goes on after that part. Nothing that the model said
/// is kept anywhere.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_never_sends_a_failed_call_again() {
    let record = summary(2, &serde_json::json!({"text": "the secret word"}));
    let reply = serde_json::json!({"records": [record]});
    let answers = [
        ("echo 'the secret word'; exit 77", "1m"),
        ("echo 'the secret word'; exit 1", "1m"),
        ("echo 'the secret word'", "1m"),
        ("echo 'the secret word'; sleep 100", TIME_TO_START),
        ("kill -KILL $$", "1m"),
        (&format!("echo '{reply}'; exit 77"), "1m"),
        (&format!("echo '{reply}'; exit 1"), "1m"),
    ];

    for (answer, limit) in answers {
        Harness::test(|harness| {
            let driven = Driven::new(harness, &turns(2), Some("a1"));
            driven.answer(1, answer);
            let mut drive = driven.start(&["--call-timeout", limit]);
            let reason = driven.wait_for_file("driver-stopped");
            driven.wait_for("cursor", Some("a2"));
            driven.session.write(&turns(3));

            assert!(drive.outlasts(A_WHILE));

            assert_eq!(driven.prompts().len(), 1, "{answer}");

            std::fs::remove_file(driven.states.path("alpha", "driver-stopped"))
                .expect("removing the stop");
            driven.wait_for("cursor", Some("a3"));

            let log = drive::stop(drive).stderr;
            let prompts = driven.prompts();

            assert_eq!(prompts.len(), 2, "{answer}");
            assert!(!prompts[1].contains("Answer 2"), "{}", prompts[1]);

            for kept in [reason, log, format!("{:?}", driven.store.read(&[]))] {
                assert!(!kept.contains("secret"), "{answer}: {kept}");
            }
        });
    }
}

/// A record with a field missing could be worth stopping the subject for or not. But the part isn't
/// sent again either way, and nothing says what the model returned.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_never_sends_a_part_again_whose_record_lacks_a_field() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        driven.reply(1, &[serde_json::json!({"text": "the secret word"})]);
        let mut drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));

        assert!(drive.outlasts(A_WHILE));

        let log = drive::stop(drive).stderr;
        let state = ["driver-stopped", "driver-error"]
            .map(|name| driven.states.read("alpha", name).unwrap_or_default());

        assert_eq!(driven.prompts().len(), 1);
        assert_eq!(driven.store.read(&[]).len(), 0);
        assert!(!log.contains("secret"), "{log}");
        assert!(!state.concat().contains("secret"), "{state:?}");
    });
}

/// A subject's first call has no cursor to go on from, and isn't sent again either.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_never_sends_a_failed_first_call_again() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), None);
        driven.answer(1, "exit 77");
        let drive = driven.start(&[]);
        driven.wait_for_file("driver-stopped");
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 1);
    });
}

/// A call that failed isn't sent again either when the file that says so can't be written.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_never_sends_a_failed_call_again_that_it_cant_note() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        let state = harness.path("states/alpha");
        let set_mode = |mode| {
            std::fs::set_permissions(&state, Permissions::from_mode(mode))
                .expect("setting who can write to a directory");
        };
        driven.answer(1, &format!("chmod 555 '{}'; exit 1", state.display()));
        let mut drive = driven.start(&[]);
        driven.wait_for_calls(1);

        assert!(drive.outlasts(A_WHILE));

        set_mode(0o755);

        assert!(drive.outlasts(A_WHILE));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 1);
    });
}

/// Nor is a stopped call sent again when its mark can't be stored.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_never_sends_a_stopped_call_again_that_it_cant_mark() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        let git = driven.store.path().join(".git");
        let away = harness.path("git-away");
        driven.answer(
            1,
            &format!("mv '{}' '{}'; exit 77", git.display(), away.display()),
        );
        let mut drive = driven.start(&[]);
        driven.wait_for_calls(1);

        assert!(drive.outlasts(A_WHILE));

        std::fs::rename(&away, &git).expect("putting the store back");

        assert!(drive.outlasts(A_WHILE));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 1);
    });
}

/// A call that the model's safeguards stopped marks the session, as a stopped reply in it
/// would.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_marks_a_session_for_a_stopped_call() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        driven.answer(1, "exit 77");
        let report = |name: &str| format!("sh -c 'cat >> {}'", harness.path(name).display());
        let (reports, flags) = (report("reports"), report("flags"));
        let drive = driven.start(&["--on-contamination", &reports, "--on-flag", &flags]);
        driven.wait_for_file("driver-stopped");
        process::wait_until("the stop was reported", || {
            ["reports", "flags"].iter().all(|name| {
                std::fs::read(harness.path(name)).is_ok_and(|report| !report.is_empty())
            })
        });

        drive::stop(drive);

        // The option's former name has the mark as it was called then.
        let flag = std::fs::read_to_string(harness.path("flags")).expect("it was reported");
        let flag: serde_json::Value = serde_json::from_str(&flag).expect("a report is JSON");

        assert_eq!(flag["session"], "local_1");
        assert_eq!(flag["state"], "flagged");

        let records = stored(&driven);

        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(records[0]["type"], "contaminated");
        assert_eq!(records[0]["state"], "contaminated");
        assert_eq!(records[0]["session"], "local_1");
        assert_eq!(records[0]["evidence"][0]["kind"], "call");
        assert_eq!(records[0]["evidence"][0]["message"], "p2");
    });
}

/// A call that was cut off when `drive` was killed could have been stopped as well.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_never_sends_a_call_again_that_a_crash_cut_off() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        driven.answer(1, "sleep 1");
        let drive = driven.start(&[]);
        driven.wait_for_calls(1);
        drive.signal(Signal::SIGKILL);
        drive.wait();
        let drive = driven.start(&[]);
        driven.wait_for_file("driver-stopped");
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 1);
    });
}

/// Another version can have been cut off in the call, as when this one takes its place.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_never_sends_a_call_again_of_another_version() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        driven.states.write("alpha", "driver-calling", "a2");
        let drive = driven.start(&[]);
        driven.wait_for_file("driver-stopped");
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 0);
    });
}

/// What runs `drive` stops it at any time. The call that it's making is then either finished or
/// given up, and never made again.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_never_sends_a_call_again_after_a_restart() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        driven.answer(1, "sleep 1; echo '{\"records\": []}'");
        let drive = driven.start(&[]);
        driven.wait_for_calls(1);

        drive::stop(drive);

        // A version that finishes the call has moved the cursor before this starts.
        let mut drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));

        assert!(drive.outlasts(A_WHILE));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 1);
    });
}

/// The subject of a call that failed waits for a person over a restart as well.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_leaves_a_subject_alone_after_a_restart() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        driven.answer(1, "exit 1");
        let drive = driven.start(&[]);
        driven.wait_for_file("driver-stopped");
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        driven.session.write(&turns(3));
        let mut drive = driven.start(&[]);

        assert!(drive.outlasts(A_WHILE));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 1);
    });
}

/// A record on a message that the model wasn't given, or for somebody who isn't in the
/// audience, has the whole batch dropped. That part isn't sent again, and the next one is. What
/// the records say isn't printed, as it's the model's words.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_drops_a_batch_with_an_invalid_record() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        let good = |number: usize| summary(number, &serde_json::json!({}));
        driven.reply(1, &[good(2), good(1)]);
        driven.reply(
            2,
            &[
                good(3),
                summary(3, &serde_json::json!({"audience": "press"})),
            ],
        );
        driven.reply(3, &[good(4)]);
        let drive = driven.start(&[]);

        for number in 2..=4 {
            driven.session.write(&turns(number));
            driven.wait_for("cursor", Some(&format!("a{number}")));
            driven.settle();
        }

        let log = drive::stop(drive).stderr;

        assert!(!log.contains("Did part"), "{log}");
        assert_eq!(driven.prompts().len(), 3);
        assert_eq!(driven.usage().len(), 3);
        assert_eq!(driven.store.read_field("text", &[]), ["Did part 4."]);
    });
}

/// A crash can come between storing a part's records and moving the cursor. The records then
/// say where the part ended, so it isn't sent again.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_goes_on_after_what_it_has_stored() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        driven.reply(1, &[summary(2, &serde_json::json!({}))]);
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        driven.states.write("alpha", "cursor", "a1");
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 1);
        assert_eq!(stored(&driven).len(), 1);
    });
}

/// `drive` takes each directory that has a `driver.yaml`, also once it's running, but leaves
/// out one that another program drives.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_picks_its_subjects() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        let states = &driven.states;

        for subject in ["held", "manual", "unasked"] {
            states.add_driven(subject, "local_1");
            states.write(subject, "cursor", "a1");
        }

        let lock = states.lock("held");
        states.write("manual", "summarizer", "local_9");
        std::fs::remove_file(states.path("unasked", "driver.yaml")).expect("removing a config");
        let mut drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));

        assert!(drive.outlasts(A_WHILE));

        let watched = || -> Vec<serde_json::Value> {
            states
                .status(&driven.store, &[])
                .iter()
                .filter(|status| status["watching"] == true)
                .map(|status| status["subject"].clone())
                .collect()
        };

        assert_eq!(driven.prompts().len(), 1);
        assert_eq!(watched(), ["alpha", "held"]);

        drop(lock);
        states.write("unasked", "driver.yaml", "audience: {team: The team}");
        driven.wait_for_calls(3);
        process::wait_until("the two subjects were read", || {
            ["held", "unasked"]
                .iter()
                .all(|subject| states.read(subject, "cursor").as_deref() == Some("a2"))
        });

        drive::stop(drive);

        assert_eq!(watched(), [] as [&str; 0]);
        assert_eq!(states.read("manual", "cursor").as_deref(), Some("a1"));
    });
}

/// A subject whose `driver.yaml` is removed isn't driven any longer.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_drops_a_subject_without_a_config() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        let mut drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));
        std::fs::remove_file(driven.states.path("alpha", "driver.yaml"))
            .expect("removing a config");
        process::wait_until("it was dropped", || {
            driven.states.status(&driven.store, &[])[0]["watching"] == false
        });
        driven.session.write(&turns(3));

        assert!(drive.outlasts(A_WHILE));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 1);
    });
}

/// A config that can't be used is an error that `status` shows, until it's put right.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_reports_a_bad_config() {
    let team = "audience: {team: The team}";
    let cases = [
        "audience: {}".to_owned(),
        format!("{team}\nskip: '('"),
        format!("{team}\nskips: heartbeat"),
    ];

    for config in cases {
        Harness::test(|harness| {
            let driven = Driven::new(harness, &turns(2), Some("a1"));
            driven.states.write("alpha", "driver.yaml", &config);
            let drive = driven.start(&[]);
            driven.wait_for_file("driver-error");

            assert_eq!(
                driven.states.status(&driven.store, &[])[0]["state"],
                "failing"
            );
            assert_eq!(driven.prompts().len(), 0, "{config}");

            driven.states.write("alpha", "driver.yaml", team);
            driven.wait_for("cursor", Some("a2"));
            driven.wait_for("driver-error", None);

            drive::stop(drive);
        });
    }
}

/// No more calls run at once than `--concurrency` allows, and as many as it does.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_limits_the_calls_at_once() {
    /// Notes whether another call is running, and waits a while for one.
    const MEET: &str = r#"
touch "$calls/../running-$number"
tries=20
while [ "$tries" -gt 0 ] && [ "$(ls "$calls/.." | grep -c ^running)" -lt 2 ]; do
  sleep 0.1
  tries=$((tries - 1))
done
[ "$tries" -gt 0 ] && touch "$calls/../met"
rm "$calls/../running-$number"
echo '{"records": []}'
"#;

    for (limit, meets) in [("1", false), ("2", true)] {
        Harness::test(|harness| {
            let driven = Driven::new(harness, &turns(2), Some("a1"));
            driven.states.add_driven("beta", "local_1");
            driven.states.write("beta", "cursor", "a1");
            driven.answer(1, MEET);
            driven.answer(2, MEET);
            let drive = driven.start(&["--concurrency", limit]);
            process::wait_until("both were read", || {
                ["alpha", "beta"]
                    .iter()
                    .all(|subject| driven.states.read(subject, "cursor").as_deref() == Some("a2"))
            });

            drive::stop(drive);

            assert_eq!(harness.path("met").exists(), meets, "with {limit}");
        });
    }
}

/// A call that takes too long ends with every process it started.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_ends_a_call_with_its_children() {
    let answers = [
        "sleep 100 & echo $! > \"$calls/../child\"; trap '' TERM; wait; sleep 100",
        "(trap '' TERM; exec sleep 100) & echo $! > \"$calls/../child\"; wait",
    ];

    for answer in answers {
        Harness::test(|harness| {
            let driven = Driven::new(harness, &turns(2), Some("a1"));
            driven.answer(1, answer);
            let drive = driven.start(&["--call-timeout", TIME_TO_START]);
            driven.wait_for_file("driver-stopped");
            let child = std::fs::read_to_string(harness.path("child")).expect("the call ran");
            let child = Pid::from_raw(child.trim_end().parse().expect("it's a process's ID"));
            process::wait_until(&format!("its child ended: {answer}"), || {
                nix::sys::signal::kill(child, None).is_err()
            });

            drive::stop(drive);
        });
    }
}

/// Each call leaves a line that says what it took. What else a reply has is left out of it, and
/// is no error.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_logs_what_each_call_took() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        let usage =
            serde_json::json!({"input": 10, "cache_read": 2000, "cache_write": 5, "output": 30});
        let reply = serde_json::json!({
            "records": [summary(2, &serde_json::json!({}))],
            "usage": record::with(usage.clone(), &serde_json::json!({"thinking": 7})),
            "model": "new",
        });
        driven.answer(1, &format!("cat << 'END'\n{reply}\nEND\n"));
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));

        drive::stop(drive);

        let logged = &driven.usage()[0];

        assert_eq!(logged["window"], "live");
        assert_eq!(logged["records"], 1);
        assert_eq!(logged["usage"], usage);
        assert!(logged["time"].is_string(), "{logged}");
        assert!(logged["chars"].is_u64(), "{logged}");
        assert!(logged["seconds"].is_number(), "{logged}");
    });
}

/// While a mark holds the session, nothing of it goes to the model. After a clear, only what
/// was written since does, and nothing says that there was a mark.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_sends_nothing_of_a_held_session() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let stopped = [turns(2), vec![session::stopped("r1", "03:00")]].concat();
        let driven = Driven::new(harness, &stopped, Some("a1"));
        let report = format!("sh -c 'cat >> {}'", harness.path("reports").display());
        let drive = driven.start(&["--on-contamination", &report]);
        driven.wait_for("cursor", Some("r1"));
        process::wait_until("the stop was reported", || harness.path("reports").exists());
        driven.session.write(&[stopped.clone(), turn(4)].concat());
        driven.wait_for("cursor", Some("a4"));

        assert_eq!(driven.prompts().len(), 0);

        let clear = ["--subject", "alpha", "--session", "local_1", "--by", "Sam"];
        driven.store.succeed(&["contamination", "clear"], &clear);
        driven
            .session
            .write(&[stopped.clone(), turn(4), after_now(turn(5))].concat());
        driven.wait_for("cursor", Some("a5"));

        drive::stop(drive);

        let prompts = driven.prompts();
        let reports = std::fs::read_to_string(harness.path("reports")).expect("it was reported");
        let report: serde_json::Value =
            serde_json::from_str(&reports).expect("it was reported once, as JSON");

        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("Answer 5"), "{}", prompts[0]);
        assert!(!prompts[0].contains("Answer 4"), "{}", prompts[0]);
        assert!(!prompts[0].contains("contaminated"), "{}", prompts[0]);
        assert_eq!(report["session"], "local_1");
        assert_eq!(report["held"], true);
    });
}

/// Nothing from before a clear goes to the model, also if `drive` reads it only afterwards. That
/// doesn't depend on whether the cursor is found.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_sends_nothing_from_before_a_clear() {
    for cursor in [Some("a1"), Some("undone"), None] {
        Harness::test(|harness| {
            harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

            let stopped = [turns(2), vec![session::stopped("r1", "03:00")], turn(4)].concat();
            let driven = Driven::new(harness, &stopped, cursor);
            driven.store.scan("local_1", &[]).assert_code(0);
            driven.store.decide("clear", &[]).assert_code(0);
            driven
                .session
                .write(&[stopped, after_now(turn(5))].concat());
            let drive = driven.start(&[]);
            driven.wait_for("cursor", Some("a5"));

            drive::stop(drive);

            let prompts = driven.prompts();

            assert_eq!(prompts.len(), 1, "{cursor:?}");
            assert!(prompts[0].contains("Answer 5"), "{}", prompts[0]);
            assert!(!prompts[0].contains("Answer 2"), "{}", prompts[0]);
            assert!(!prompts[0].contains("Answer 4"), "{}", prompts[0]);
        });
    }
}

/// What was written during a hold stays out of every later prompt, also after the clear.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_leaves_out_what_was_written_during_a_hold() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let stopped = [turns(2), vec![session::stopped("r1", "03:00")]].concat();
        let driven = Driven::new(harness, &stopped, Some("r1"));
        driven.store.append(&[
            marks::summary("before_it", "01:00"),
            marks::summary("during_it", "03:30"),
        ]);
        driven.store.scan("local_1", &[]).assert_code(0);
        driven.store.decide("clear", &[]).assert_code(0);
        driven
            .session
            .write(&[stopped, after_now(turn(5))].concat());
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a5"));

        drive::stop(drive);

        let prompt = &driven.prompts()[0];

        assert!(prompt.contains("before_it"), "{prompt}");
        assert!(!prompt.contains("during_it"), "{prompt}");
    });
}

/// Nothing is sent whatever holds the session: any stop in its transcripts or the store, whoever
/// decided it, and what can't be read.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_sends_nothing_whatever_holds_the_session() {
    let stop = || session::stopped("r1", "03:00");
    let mark = |fields: serde_json::Value| record::lines(&[marks::mark("03:00", &fields)]);

    for case in [
        "a subagent's stop",
        "a stop in an earlier transcript",
        "a new stop after a clear",
        "a stopped call",
        "a person's decision",
        "a mark that can't be read",
        "a setting in the store",
    ] {
        Harness::test(|harness| {
            harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

            let mut driven = Driven::new(harness, &turns(2), Some("a1"));
            let store: &Store = &driven.store;

            match case {
                "a subagent's stop" => driven.session.write_subagent("agent-1", &[stop()]),
                "a stop in an earlier transcript" => {
                    driven.session.write(&[stop()]);
                    driven.session.start_transcript("t2", &turns(2));
                }
                "a new stop after a clear" => {
                    let again = [vec![session::stopped("r2", "03:30")], turns(2)].concat();
                    driven.session.write(&[stop()]);
                    store.scan("local_1", &[]).assert_code(0);
                    store.decide("clear", &[]).assert_code(0);
                    driven
                        .session
                        .write(&[vec![stop()], after_now(again)].concat());
                }
                "a stopped call" => {
                    let kind = serde_json::json!({"kind": "call"});
                    let call = record::with(marks::stop("p1", "03:00", "t1"), &kind);
                    store.commit_log("alpha", &mark(serde_json::json!({"evidence": [call]})));
                }
                "a person's decision" => {
                    harness.set_env(marks::HOLDING, "2026-12-02T00:00:00Z");
                    store.commit_log("alpha", &mark(serde_json::json!({})));
                    store.decide("hold", &[]).assert_code(0);
                }
                "a mark that can't be read" => {
                    let newer = serde_json::json!({"state": "quarantined"});
                    store.commit_log("alpha", &mark(newer));
                }
                _ => {
                    harness.set_env(marks::HOLDING, "");
                    driven.session.write(&[vec![stop()], turns(2)].concat());
                    store.append(&[marks::switch_on("2026-12-01T00:00:00Z")]);
                }
            }

            let drive = driven.start(&[]);
            driven.wait_for("cursor", Some("a2"));

            drive::stop(drive);

            assert_eq!(driven.prompts().len(), 0, "{case}");
        });
    }
}

/// A subagent that starts only once `drive` runs can be stopped as well.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_finds_the_stop_of_a_new_subagent() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let driven = Driven::new(harness, &turns(2), Some("a1"));
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));
        driven.settle();
        driven
            .session
            .write_subagent("agent-1", &[session::stopped("r1", "03:00")]);
        driven.session.write(&turns(3));
        driven.wait_for("cursor", Some("a3"));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 1);
    });
}

/// A subagent's transcript that can't be read could have a stop in it, and a mark that doesn't say
/// whose it is could be this session's. Nothing is sent or skipped until they can be read.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_waits_for_what_it_cant_read() {
    let hide_stops: [fn(&Driven); 2] = [
        // It's a directory.
        |driven| driven.session.write_subagent("agent-1.jsonl/inner", &[]),
        |driven| {
            driven
                .store
                .commit_log("alpha", "{\"type\": \"contaminated\"}\n");
        },
    ];

    for hide_stop in hide_stops {
        Harness::test(|harness| {
            harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

            let driven = Driven::new(harness, &turns(2), Some("a1"));
            hide_stop(&driven);
            let mut drive = driven.start(&[]);
            driven.wait_for_file("driver-error");

            assert!(drive.outlasts(A_WHILE));

            drive::stop(drive);

            assert_eq!(driven.prompts().len(), 0);
            assert_eq!(driven.states.read("alpha", "cursor").as_deref(), Some("a1"));
        });
    }
}

/// While the setting for holding isn't a time, there's no telling whether a marked session is
/// held. Nothing of it goes to the model, and once the setting is right, none of its turns
/// were skipped.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_skips_nothing_while_the_setting_is_broken() {
    Harness::test(|harness| {
        let setting = ".config/supercompactor/enforce-flags-from";
        harness.write(setting, "soon");

        let entries = [turns(2), vec![session::stopped("r1", "03:00")]].concat();
        let driven = Driven::new(harness, &entries, Some("a1"));
        let mut drive = driven.start(&[]);
        process::wait_until("the stop was marked", || {
            !driven.store.stored_marks().is_empty()
        });

        assert!(drive.outlasts(A_WHILE));
        assert_eq!(driven.prompts().len(), 0);

        harness.write(setting, "2026-12-02T00:00:00Z");
        driven.wait_for("cursor", Some("r1"));

        drive::stop(drive);

        let prompts = driven.prompts();

        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("Answer 2"), "{}", prompts[0]);
        assert_eq!(driven.store.stored_marks().len(), 1);
    });
}

/// Until holding is switched on, a stop is marked and reported, and the session is still
/// summarized.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_marks_a_stop_before_holding_is_on() {
    Harness::test(|harness| {
        let entries = [turns(2), vec![session::stopped("r1", "03:00")]].concat();
        let driven = Driven::new(harness, &entries, Some("a1"));
        driven.reply(1, &[summary(2, &serde_json::json!({}))]);
        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("r1"));

        drive::stop(drive);

        let mut types: Vec<String> = stored(&driven)
            .iter()
            .filter_map(|record| record["type"].as_str().map(str::to_owned))
            .collect();
        types.sort_unstable();

        assert_eq!(types, ["contaminated", "summary"]);
        assert_eq!(driven.prompts().len(), 1);
    });
}

/// A subject whose directory goes away is dropped, and nothing is written there again.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_leaves_a_removed_directory_gone() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &turns(2), Some("a1"));
        let mut drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));
        driven.settle();
        std::fs::remove_dir_all(harness.path("states/alpha")).expect("removing a directory");
        driven.session.write(&turns(3));

        assert!(drive.outlasts(A_WHILE));

        drive::stop(drive);

        assert!(!harness.path("states/alpha").exists());
        assert_eq!(driven.prompts().len(), 1);
    });
}
