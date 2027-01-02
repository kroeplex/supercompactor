//! `pause` and `resume` have `drive` leave a subject alone for a while. The file that
//! says so is the one that `drive` writes itself, and that people wrote by hand before.

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt as _;
use std::time::Duration;

use supercompactor_conformance::drive;
use supercompactor_conformance::drive::Driven;
use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::process::Finished;
use supercompactor_conformance::session;
use supercompactor_conformance::state::States;

use crate::computer::Computer;

/// How long `drive` gets to do what it shouldn't.
const A_WHILE: Duration = Duration::from_secs(3);

/// Runs `command` on these subjects.
fn run(harness: &Harness, command: &str, extra: &[&str]) -> Finished {
    let states = harness.path("states");
    let states = states.to_str().expect("a scratch path is UTF-8");

    harness.run(&[&[command, "--states", states], extra].concat())
}

#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn pause_says_so_in_the_state_directory_until_its_resumed() {
    Harness::test(|harness| {
        let states = States::new(harness);
        states.add_driven("alpha", "local_1");

        let paused = run(
            harness,
            "pause",
            &["--subject", "alpha", "--reason", "A move"],
        );
        let stopped = states.read("alpha", "driver-stopped").expect("it's paused");
        let (time, reason) = stopped.split_once(' ').expect("it has a time");

        paused.assert_code(0);
        assert_eq!(paused.text(), "alpha: paused\n");
        assert_eq!(reason, "paused: A move");
        assert!(time > session::at("00:00").as_str(), "{time}");

        for what in [
            format!("resumed; it was stopped: {stopped}"),
            "wasn't stopped".to_owned(),
        ] {
            let resumed = run(harness, "resume", &["--subject", "alpha"]);

            resumed.assert_code(0);
            assert_eq!(resumed.text(), format!("alpha: {what}\n"));
            assert_eq!(states.read("alpha", "driver-stopped"), None);
        }
    });
}

/// A stopped reply could be hiding in what failed, so a person has to look into it. A
/// script that pauses and resumes a few subjects doesn't do that.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn resume_leaves_what_drive_stopped_with_itself() {
    Harness::test(|harness| {
        let states = States::new(harness);
        let both = ["--subject", "alpha", "--subject", "beta"];
        let stop = "2026-12-01T12:00:00Z no answer";
        states.add_driven("alpha", "local_1");
        states.add_driven("beta", "local_2");
        states.write("alpha", "driver-stopped", stop);

        let paused = run(harness, "pause", &both);

        paused.assert_code(0);
        assert_eq!(
            paused.text(),
            format!("alpha: was stopped already: {stop}\nbeta: paused\n")
        );

        let resumed = run(harness, "resume", &both);

        resumed.assert_code(1);
        assert!(resumed.text().contains(stop), "{}", resumed.text());
        assert!(resumed.text().contains("--failed"), "{}", resumed.text());
        assert_eq!(
            states.read("alpha", "driver-stopped").as_deref(),
            Some(stop)
        );
        assert_eq!(states.read("beta", "driver-stopped"), None);

        run(harness, "resume", &["--subject", "alpha", "--failed"]).assert_code(0);

        assert_eq!(states.read("alpha", "driver-stopped"), None);
    });
}

/// `drive` stops with a subject for that as soon as it's resumed, so that a person has to
/// hear of it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn resume_says_if_a_call_was_cut_off() {
    Harness::test(|harness| {
        let states = States::new(harness);
        states.add_driven("alpha", "local_1");
        states.write("alpha", "driver-calling", "a2");
        run(harness, "pause", &["--subject", "alpha"]).assert_code(0);

        let resumed = run(harness, "resume", &["--subject", "alpha"]);

        resumed.assert_code(0);
        assert!(resumed.text().contains("cut off"), "{}", resumed.text());

        // Its answer was kept, and only waits for the store.
        states.write("alpha", "driver-outcome", "{}");
        run(harness, "pause", &["--subject", "alpha"]).assert_code(0);
        let resumed = run(harness, "resume", &["--subject", "alpha"]);

        assert!(!resumed.text().contains("cut off"), "{}", resumed.text());
    });
}

/// It says that it failed only if nothing was done.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn pause_and_resume_say_what_they_did_though_the_lock_cant_be_read() {
    Harness::test(|harness| {
        let states = States::new(harness);
        states.add_driven("alpha", "local_1");
        states.write("alpha", "driver-calling", "a2");
        states.write("alpha", "driver", "");
        let set_mode = |mode| {
            std::fs::set_permissions(states.path("alpha", "driver"), Permissions::from_mode(mode))
                .expect("setting who can read the lock");
        };
        set_mode(0o000);

        run(harness, "pause", &["--subject", "alpha"]).assert_code(0);
        let stopped = states.read("alpha", "driver-stopped");

        assert!(stopped.is_some());

        run(harness, "resume", &["--subject", "alpha"]).assert_code(1);

        assert_eq!(states.read("alpha", "driver-stopped"), stopped);

        set_mode(0o644);
        run(harness, "resume", &["--subject", "alpha"]).assert_code(0);

        assert_eq!(states.read("alpha", "driver-stopped"), None);
    });
}

/// A program that goes by `status` shouldn't take a pause for a failure, and whoever
/// reads it has to learn how to end it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn pause_is_no_failure_while_a_call_can_still_run() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let states = States::new(harness);
        states.add_driven("alpha", "local_1");
        let lock = states.lock("alpha");

        let paused = run(harness, "pause", &["--subject", "alpha"]);

        assert!(
            paused.text().contains("finished first"),
            "{}",
            paused.text()
        );

        let status = computer.status("alpha");

        assert_ne!(status["state"], "failing");
        assert!(
            status["error"]
                .as_str()
                .is_some_and(|error| error.contains("resume --subject alpha")),
            "{status}"
        );

        drop(lock);

        assert_eq!(computer.status("alpha")["state"], "stopped");
    });
}

/// What a call that's running finds is stored, and nothing is read after that until it's
/// resumed.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn pause_lets_a_call_finish_and_resume_goes_on_after_it() {
    Harness::test(|harness| {
        let turn = |number: u32| {
            [
                session::prompt(&format!("p{number}"), &format!("{number:02}:00"), "Ask"),
                session::reply(&format!("a{number}"), &format!("{number:02}:30"), "Done"),
            ]
        };
        let driven = Driven::new(harness, &[turn(1), turn(2)].concat(), Some("a1"));
        driven.answer(1, &driven.answer_once("go"));
        let mut drive = driven.start(&[]);
        driven.wait_for_calls(1);

        run(harness, "pause", &["--subject", "alpha"]).assert_code(0);
        driven.session.write(&[turn(1), turn(2), turn(3)].concat());
        harness.write("go", "");
        driven.wait_for("cursor", Some("a2"));

        assert!(drive.outlasts(A_WHILE));
        assert_eq!(driven.prompts().len(), 1);

        run(harness, "resume", &["--subject", "alpha"]).assert_code(0);
        driven.wait_for("cursor", Some("a3"));

        drive::stop(drive);

        assert_eq!(driven.prompts().len(), 2);
    });
}

/// A subject's name that's mistyped has to show, and nothing is done by halves for that.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn pause_takes_only_subjects_with_a_state_directory() {
    Harness::test(|harness| {
        let states = States::new(harness);
        states.add_driven("alpha", "local_1");

        for command in ["pause", "resume"] {
            run(harness, command, &[]).assert_code(2);
            run(
                harness,
                command,
                &["--subject", "alpha", "--subject", "alhpa"],
            )
            .assert_code(2);
        }

        run(
            harness,
            "pause",
            &["--subject", "alpha", "--reason", "One\ntwo"],
        )
        .assert_code(2);

        assert_eq!(states.read("alpha", "driver-stopped"), None);
    });
}
