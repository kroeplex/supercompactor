//! One file has the settings for all subjects, beside their state directories, and `drive --check`
//! says what's wrong with any of them.

use supercompactor_conformance::drive;
use supercompactor_conformance::drive::Driven;
use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::process::Finished;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;
use supercompactor_conformance::state::States;

use crate::readable;

/// The turn `number`, which has ended.
fn turn(number: u32) -> Vec<serde_json::Value> {
    vec![
        session::prompt(&format!("p{number}"), &format!("{number:02}:30"), "Ask"),
        session::reply(&format!("a{number}"), &format!("{number:02}:31"), "Answer"),
    ]
}

fn check(harness: &Harness) -> Finished {
    let states = harness.path("states");
    let states = states.to_str().expect("a scratch path is UTF-8");

    harness.run(&["claude-code", "drive", "--check", "--states", states])
}

/// A script goes by the exit status, and whoever runs it while `drive` runs wants nothing changed.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn check_says_what_is_wrong_and_changes_nothing() {
    Harness::test(|harness| {
        let states = States::new(harness);
        Session::new(harness, "local_1", &turn(1));
        states.add_driven("alpha", "local_1");
        states.write("alpha", "driver.yaml", "audience: shared");
        states.write("beta", "driver.yaml", "");
        states.write("beta", "session", "local_7");
        harness.write("states/driver.yaml", "audience: {team: The team}\n");

        let before = readable::read_files(&harness.path("."));
        let wrong = check(harness);
        let lines: Vec<&str> = wrong.text().lines().collect();

        wrong.assert_code(1);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines.iter().all(|line| line.starts_with("beta: ")),
            "{lines:?}"
        );
        assert!(lines[0].contains("no audience"), "{lines:?}");
        assert!(lines[1].contains("local_7"), "{lines:?}");
        assert_eq!(readable::read_files(&harness.path(".")), before);

        states.write("beta", "driver.yaml", "audience: {ops: Operations}");
        states.write("beta", "session", "local_1");
        let good = check(harness);

        good.assert_code(0);
        assert_eq!(good.text(), "");
    });
}

/// Once a subject's own file doesn't say any more that it takes the audience for all, as while it's
/// being written, nothing is stored for that.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_takes_the_audience_for_all_only_if_its_told_to() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &[turn(1), turn(2)].concat(), Some("a1"));
        let record = serde_json::json!({
            "type": "summary",
            "topic": "release",
            "title": "Release",
            "text": "It's out.",
            "audience": "everyone",
            "last": session::at("02:31"),
        });
        driven.reply(1, &[record]);
        driven
            .states
            .write("alpha", "driver.yaml", "audience: shared");
        harness.write("states/driver.yaml", "audience: {everyone: Anybody}\n");

        let drive = driven.start(&[]);
        driven.wait_for("cursor", Some("a2"));

        assert_eq!(driven.store.read_field("audience", &[]), ["everyone"]);

        driven.states.write("alpha", "driver.yaml", "");
        driven.session.write(&[turn(1), turn(2), turn(3)].concat());
        let error = driven.wait_for_file("driver-error");

        drive::stop(drive);

        assert!(error.contains("no audience"), "{error}");
        assert_eq!(driven.prompts().len(), 1);
        assert_eq!(driven.states.read("alpha", "cursor").as_deref(), Some("a2"));
    });
}
