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

        harness
            .run(&["claude-code", "turns", "--subject", "alpha"])
            .assert_code(1);
    });
}
