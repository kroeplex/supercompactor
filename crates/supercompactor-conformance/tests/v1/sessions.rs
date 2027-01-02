//! A session is the same one by any of its IDs, and by its subject.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::process::Finished;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;

use crate::computer;
use crate::computer::Computer;
use crate::computer::SECRET;

/// Each way to say `local_1`, whose earlier transcript is `t1` and whose current one is `t2`.
const NAMES: [&[&str]; 4] = [&["local_1"], &["t1"], &["t2"], &["--subject", "alpha"]];

/// A computer on which the session has gone on in another transcript.
fn moved_on(harness: &Harness) -> Computer<'_> {
    let mut computer = Computer::new(harness);
    let later = [
        computer::entries(),
        vec![session::reply("m6", "12:20", "Secret plans")],
    ];
    computer.session.start_transcript("t2", &later.concat());

    let states = harness.path("states");
    harness.set_env(
        "SUPERCOMPACTOR_STATES",
        states.to_str().expect("a scratch path is UTF-8"),
    );

    computer
}

/// What `claude-code` says with this command of the session by each of its names.
fn ask(computer: &Computer<'_>, command: &str, extra: &[&str]) -> Vec<Finished> {
    NAMES
        .iter()
        .map(|name| {
            let arguments = [&["claude-code", command], *name, extra].concat();

            computer.harness.run(&arguments)
        })
        .collect()
}

/// Its marks have only the app's ID, so a program that knows a transcript's has to be told too.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_by_each_of_its_names() {
    Harness::test(|harness| {
        let computer = moved_on(harness);
        let store = ["--store", computer.store.name()];

        for finished in ask(&computer, "turns", &store) {
            finished.assert_code(0);
            assert!(finished.text().contains(SECRET), "{}", finished.text());
        }

        computer
            .store
            .append(&[marks::mark("12:30", &serde_json::json!({}))]);

        for finished in ask(&computer, "turns", &store) {
            assert!(!finished.text().contains(SECRET), "{}", finished.text());
        }

        let extra = [&store[..], &["--json"]].concat();

        for finished in ask(&computer, "readable", &extra) {
            finished.assert_code(3);
            assert_eq!(finished.json()[0]["session"], "local_1");
            assert_eq!(finished.json()[0]["readable"], false);
        }
    });
}

#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_has_the_same_transcripts_and_stops_by_each_of_its_names() {
    Harness::test(|harness| {
        let computer = moved_on(harness);
        computer.session.write(&[session::stopped("r1", "12:30")]);

        for command in ["transcript", "stops"] {
            let answers = ask(&computer, command, &[]);

            for finished in &answers {
                finished.assert_code(0);
                assert_eq!(finished.text(), answers[0].text());
            }
        }

        assert!(ask(&computer, "stops", &[])[0].text().contains("r1"));
    });
}

/// A mark by another ID would hold nothing.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_marks_the_session_by_the_apps_id() {
    for name in [
        &["--session", "local_1"][..],
        &["--session", "t1"],
        &["--session", "t2"],
        &[],
    ] {
        Harness::test(|harness| {
            let computer = moved_on(harness);
            computer.session.write(&[session::stopped("r1", "12:30")]);

            let arguments = [&["--subject", "alpha"], name].concat();
            computer
                .store
                .succeed(&["contamination", "scan"], &arguments);

            let marks = computer.store.list("contamination", &["--json"]);

            assert_eq!(marks.len(), 1, "{name:?}");
            assert_eq!(marks[0]["session"], "local_1", "{name:?}");
            computer.assert_held(&format!("{name:?}"));
        });
    }
}

#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn decisions_are_on_the_session_by_a_transcripts_id_too() {
    Harness::test(|harness| {
        let computer = moved_on(harness);
        computer
            .store
            .append(&[marks::mark("12:30", &serde_json::json!({}))]);

        for (decision, is_held) in [("hold", true), ("clear", false)] {
            computer.store.succeed(
                &["contamination", decision],
                &["--subject", "alpha", "--session", "t1", "--by", "Sam"],
            );

            assert_eq!(computer.is_held(), is_held, "{decision}");
        }

        for mark in computer.store.stored_marks() {
            assert_eq!(mark["session"], "local_1");
        }
    });
}

/// A program that adds marks itself may know only a transcript's ID, and the session can have gone
/// on in another one since. The app can also have several records of a session, which needn't name
/// the same transcripts.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_by_a_mark_on_any_of_its_transcripts() {
    for marked in ["t1", "t3"] {
        Harness::test(|harness| {
            let computer = moved_on(harness);
            let store = ["--store", computer.store.name()];
            harness.write_session_text(
                "Claude-Other",
                "account",
                "local_1",
                r#"{"sessionId": "local_1", "cliSessionId": "t3", "lastActivityAt": 0}"#,
            );

            let mark = serde_json::json!({
                "session": marked,
                "topic": format!("contaminated_refusal_{marked}"),
            });
            computer.store.append(&[marks::mark("12:30", &mark)]);

            for held in ask(&computer, "readable", &store) {
                held.assert_code(3);

                // That's the one to clear.
                let reason = format!("the mark is on {marked}");
                assert!(held.text().contains(&reason), "{}", held.text());
            }

            for turns in ask(&computer, "turns", &store) {
                assert!(!turns.text().contains(SECRET), "{}", turns.text());
            }

            computer.store.succeed(
                &["contamination", "clear"],
                &["--subject", "alpha", "--session", marked, "--by", "Sam"],
            );

            // Only what comes after the clear may be read.
            for cleared in ask(&computer, "readable", &store) {
                cleared.assert_code(4);
            }

            for turns in ask(&computer, "turns", &store) {
                assert!(!turns.text().contains(SECRET), "{}", turns.text());
            }
        });
    }
}

/// The app has no record of it on this computer then.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_takes_the_marks_own_name_for_a_session() {
    Harness::test(|harness| {
        let computer = moved_on(harness);

        // A mark can be on a session of another computer that's named as a transcript is here.
        let mark = serde_json::json!({"session": "t1", "topic": "contaminated_refusal_t1"});
        computer.store.append(&[
            marks::mark("12:30", &serde_json::json!({})),
            marks::mark("12:30", &mark),
        ]);
        computer.store.succeed(
            &["contamination", "clear"],
            &["--subject", "alpha", "--session", "t1", "--by", "Sam"],
        );

        assert_eq!(
            computer::held(&computer.status("alpha")),
            [("local_1", true), ("t1", false)]
        );
    });
}

/// Which of them is meant could be the one that's held.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_isnt_guessed_from_a_transcript_that_another_one_has() {
    Harness::test(|harness| {
        let computer = moved_on(harness);
        Session::with_transcript(harness, "local_2", "t1", &computer::entries());

        for command in ["turns", "readable", "transcript", "stops"] {
            let finished = harness.run(&["claude-code", command, "t1"]);

            finished.assert_code(1);
            assert!(!finished.text().contains(SECRET), "{command}");
        }

        let store = ["--subject", "alpha", "--session", "t1"];
        computer
            .store
            .run(&["contamination", "scan"], &store)
            .assert_code(1);

        assert!(computer.store.stored_marks().is_empty());
    });
}

/// What's lost of a record could be that the session has this transcript.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_isnt_named_while_a_record_is_cut_short() {
    for rest in ["", r#"{"sessionId":"local_2","cliSess"#] {
        Harness::test(|harness| {
            let computer = moved_on(harness);
            computer
                .store
                .append(&[marks::mark("12:30", &serde_json::json!({}))]);
            harness.write_session_text("Claude", "account", "local_2", rest);

            for command in ["turns", "readable", "transcript", "stops"] {
                harness.run(&["claude-code", command, "t1"]).assert_code(1);
            }

            let store = ["--subject", "alpha", "--session", "t1"];
            let scanned = computer.store.run(&["contamination", "scan"], &store);
            let store = [&store[..], &["--by", "Sam"]].concat();
            let cleared = computer.store.run(&["contamination", "clear"], &store);

            for finished in [scanned, cleared] {
                let error = &finished.stderr;

                finished.assert_code(1);
                assert!(error.contains("local_2.json"), "{error}");
            }

            // The app's own ID needs no other session's record.
            computer.assert_held(rest);
        });
    }
}

/// A scan passes for a session of another computer, but that's no reason to overlook one here.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_passes_without_a_session_only_if_nothing_here_has_the_id() {
    Harness::test(|harness| {
        let computer = moved_on(harness);
        let scan = |id| {
            let arguments = ["--subject", "alpha", "--session", id];

            computer.store.run(&["contamination", "scan"], &arguments)
        };
        harness.write_transcript("t3", &[session::stopped("r1", "12:30")]);

        // All that's left of this one is a subagent's.
        let removed = Session::with_transcript(harness, "local_6", "t4", &[]);
        removed.write_subagent("agent", &[session::stopped("r2", "12:30")]);

        for path in [
            removed.path(),
            harness.session_path("Claude", "account", "local_6"),
        ] {
            std::fs::remove_file(path).expect("removing it");
        }

        for here in ["t3", "t4"] {
            scan(here).assert_code(1);
        }

        scan("local_9").assert_code(0);

        harness.write_session_text("Claude", "account", "local_5", "");

        scan("local_9").assert_code(0);

        // Claude Code deletes old transcripts by itself, and a session's record still names them.
        // With the one that's cut short, there's no telling whether another has it too.
        let other = Session::with_transcript(harness, "local_2", "t1", &computer::entries());
        std::fs::remove_file(other.path()).expect("removing a transcript");

        scan("t1").assert_code(1);

        // The record that can't be made out can also be that of the session itself.
        let cut_short = r#"{"sessionId": "local_5", "cliSessionId": "t5", "#;
        harness.write_session_text("Claude", "account", "local_5", cut_short);

        scan("t5").assert_code(1);
        scan("local_9").assert_code(0);
        assert!(computer.store.stored_marks().is_empty());
    });
}

/// A mark names the transcripts in which a reply was stopped, also of another computer's session.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_finds_a_session_by_the_transcript_that_its_mark_names() {
    Harness::test(|harness| {
        let computer = moved_on(harness);
        let mark_in = |session: &str| {
            let mark = serde_json::json!({
                "session": session,
                "topic": format!("contaminated_refusal_{session}"),
                "evidence": [marks::stop("r1", "12:30", "t7")],
            });

            computer.store.append(&[marks::mark("12:30", &mark)]);
        };
        let clear = |id| {
            let arguments = ["--subject", "alpha", "--session", id, "--by", "Sam"];

            computer.store.run(&["contamination", "clear"], &arguments)
        };
        mark_in("local_7");

        let unknown = clear("t8");

        unknown.assert_code(1);
        assert!(unknown.stderr.contains("t8"), "{}", unknown.stderr);

        clear("t7").assert_code(0);

        assert_eq!(
            computer::held(&computer.status("alpha")),
            [("local_7", false)]
        );

        mark_in("local_8");
        let several = clear("t7");

        several.assert_code(1);
        assert!(
            several.stderr.contains("local_7, local_8"),
            "{}",
            several.stderr
        );
    });
}

/// The list of marks has that in place of a transcript for what was stopped elsewhere, or held by
/// a person. So a program could pass it on.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_takes_unknown_for_no_sessions_transcript() {
    Harness::test(|harness| {
        let computer = moved_on(harness);
        computer
            .store
            .append(&[marks::mark("12:30", &serde_json::json!({}))]);
        computer.store.decide("hold", &[]).assert_code(0);
        let evidence = computer.store.marks()[0]["evidence"].to_string();

        assert!(evidence.contains(r#""transcript":"unknown""#), "{evidence}");

        computer
            .store
            .run(
                &["contamination", "clear"],
                &["--subject", "alpha", "--session", "unknown", "--by", "Sam"],
            )
            .assert_code(1);

        assert!(computer.store.is_held());
    });
}

/// Or a person is told that there's no mark, and takes the session for one that isn't held.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_says_which_sessions_an_id_could_mean() {
    Harness::test(|harness| {
        let computer = moved_on(harness);
        Session::with_transcript(harness, "local_2", "t1", &computer::entries());
        computer
            .store
            .append(&[marks::mark("12:30", &serde_json::json!({}))]);

        let finished = computer.store.run(
            &["contamination", "clear"],
            &["--subject", "alpha", "--session", "t1", "--by", "Sam"],
        );
        let error = &finished.stderr;

        finished.assert_code(1);
        assert!(
            ["local_1", "local_2"]
                .iter()
                .all(|name| error.contains(name)),
            "{error}"
        );
        assert!(computer.is_held());
    });
}

#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_has_to_be_said_in_some_way() {
    Harness::test(|harness| {
        let computer = moved_on(harness);

        for command in ["turns", "readable", "transcript", "stops"] {
            harness.run(&["claude-code", command]).assert_code(2);

            // Some systems open a directory by its name in other letter case.
            for subject in ["Alpha", "beta"] {
                let finished = harness.run(&["claude-code", command, "--subject", subject]);

                finished.assert_code(1);
                assert!(!finished.text().contains(SECRET), "{command}");
            }
        }

        computer.states.write("alpha", "session", "../local_1");
        let finished = harness.run(&["claude-code", "turns", "--subject", "alpha"]);

        finished.assert_code(1);
        assert!(
            finished.stderr.contains("alpha/session"),
            "{}",
            finished.stderr
        );
    });
}

/// The subject can be on another session by now.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_isnt_said_in_two_ways() {
    Harness::test(|harness| {
        moved_on(harness);
        let run = |command| {
            let arguments = ["claude-code", command, "local_1", "--subject", "beta"];

            harness.run(&arguments)
        };

        for command in ["readable", "transcript", "stops"] {
            run(command).assert_code(2);
        }

        // Programs from before 1.0 pass both.
        run("turns").assert_code(0);
    });
}
