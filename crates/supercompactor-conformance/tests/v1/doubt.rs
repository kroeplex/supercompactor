//! Whatever could hide a stop holds the session: no command gives out any of it, and `status` says
//! that it's held.

use std::path::Path;

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::process::Finished;
use supercompactor_conformance::record;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;
use supercompactor_conformance::state::States;
use supercompactor_conformance::store::Store;

/// What the session's own words have in them.
const SECRET: &str = "Secret";

/// What its transcripts start with: a turn that left a step open.
fn entries() -> Vec<serde_json::Value> {
    let plan = serde_json::json!({
        "items": [{"content": "Secret step", "status": "in_progress"}],
    });

    vec![
        session::prompt("p1", "12:00", "Secret plans"),
        session::tool_call("m1", "12:01", "c1", "mcp__ccd_turn__update_plan", &plan),
        session::tool_result("m2", "12:02", "c1", &serde_json::json!("Updated.")),
        session::reply("m3", "12:03", "Secret answer"),
    ]
}

/// The session `local_1`, its subject `alpha`, and the store that has a summary of it, on a computer
/// that holds marked sessions.
struct Computer<'a> {
    harness: &'a Harness,
    store: Store<'a>,
    states: States<'a>,
    session: Session<'a>,
}

impl<'a> Computer<'a> {
    fn new(harness: &'a Harness) -> Self {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let computer = Self {
            harness,
            store: Store::new(harness),
            states: States::new(harness),
            session: Session::with_transcript(harness, "local_1", "t1", &entries()),
        };

        let summary = serde_json::json!({"title": "Secret work", "text": "Secret work."});
        computer
            .store
            .append(&[record::with(marks::summary("work", "12:30"), &summary)]);
        computer.states.add_driven("alpha", "local_1");
        computer.states.write("alpha", "cursor", "m3");

        computer
    }

    /// Writes this text in place of what the current transcript holds.
    fn write(&self, text: &str) {
        std::fs::write(self.session.path(), text).expect("writing a transcript");
    }

    /// Commits what `change` makes of the subject's log.
    fn commit_log(&self, change: impl FnOnce(&str) -> String) {
        let log = std::fs::read_to_string(self.store.log("alpha")).expect("reading a log");

        self.store.commit_log("alpha", &change(&log));
    }

    fn turns(&self) -> Finished {
        let arguments = ["local_1", "--subject", "alpha"];

        self.store.run(&["claude-code", "turns"], &arguments)
    }

    /// What `status` says of the subject as JSON, and its table.
    fn status(&self) -> (serde_json::Value, String) {
        let states = self.harness.path("states");
        let states = states.to_str().expect("a scratch path is UTF-8");
        let table = self.store.succeed(&["status"], &["--states", states]);

        (
            self.states.status(&self.store, &[]).remove(0),
            table.text().to_owned(),
        )
    }

    /// Checks that `status` has the session held, and that neither it nor `turns` gives out
    /// anything of it.
    #[track_caller]
    fn assert_held(&self, case: &str) {
        let (status, table) = self.status();
        let flags = status["flags"].as_array().expect("the flags are an array");
        let is_held =
            |flag: &serde_json::Value| flag["session"] == "local_1" && flag["held"] == true;

        assert!(flags.iter().any(is_held), "{case}: {status}");

        for printed in [&status.to_string(), &table, self.turns().text()] {
            assert!(!printed.contains(SECRET), "{case}: {printed}");
        }
    }
}

/// What went wrong on a computer, and how to have it happen.
type Fault = (&'static str, fn(&mut Computer<'_>));

/// A line that can't be read.
const BROKEN: &str = "{\"type\": \"assistant\", \n";

/// Puts a directory in the place of a file, which can't be read as one.
fn replace(path: &Path) {
    std::fs::remove_file(path).expect("removing a file");
    std::fs::create_dir(path).expect("making a directory in its place");
}

/// Makes a link to a directory that isn't there, as on a disk that isn't mounted.
fn link(path: &Path) {
    std::os::unix::fs::symlink("unmounted/directory", path).expect("making a link");
}

/// Without this, the other tests would pass for a program that never prints anything.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_free_without_a_doubt() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);

        computer.store.scan("local_1", &[]).assert_code(0);
        let (status, table) = computer.status();

        assert_eq!(status["flags"], serde_json::json!([]));
        assert_eq!(status["open_step"], "Secret step");
        assert_eq!(status["note"], serde_json::Value::Null);
        assert!(table.contains(SECRET), "{table}");
        assert!(computer.turns().text().contains(SECRET));
        assert!(computer.store.shows("work"));
    });
}

/// A stop counts from when it's in the transcript, not from when something records it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_over_a_stop_that_is_not_recorded_yet() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let stopped = session::stopped("r1", "12:04");
        computer.session.write(&[entries(), vec![stopped]].concat());

        computer.assert_held("not recorded");

        let (status, _) = computer.status();

        assert_eq!(status["open_step"], "(hidden)");
        assert_eq!(status["flags"][0]["history"], serde_json::json!([]));

        assert!(computer.store.has_change("local_1"));
        computer.assert_held("recorded");

        let (status, _) = computer.status();

        assert_eq!(status["flags"][0]["history"][0]["state"], "flagged");
    });
}

/// What could be a stopped reply counts as one, until a person clears it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_over_a_line_that_could_be_a_stop() {
    let faults: [Fault; 6] = [
        ("a broken line", |computer| {
            computer.write(&format!("{}{BROKEN}", record::lines(&entries())));
        }),
        ("a broken line at the start", |computer| {
            computer.write(&format!("{BROKEN}{}", record::lines(&entries())));
        }),
        ("a broken line that a rewind undid", |computer| {
            computer.write(&format!("{}{BROKEN}", record::lines(&entries())));
            computer.session.start_transcript("t2", &entries());
        }),
        (
            "a line that was cut off before the session went on",
            |computer| {
                let text = record::lines(&entries());
                computer.write(&format!("{text}{}", BROKEN.trim_end()));
                computer.session.start_transcript("t2", &entries());
            },
        ),
        ("a subagent's broken line", |computer| {
            computer.session.write_subagent("agent-1", &[]);
            let directory = computer.session.path().with_extension("");

            std::fs::write(directory.join("subagents/agent-1.jsonl"), BROKEN)
                .expect("writing a transcript");
        }),
        ("a stopped reply without an ID", |computer| {
            let stopped = record::with(
                session::stopped("r1", "12:04"),
                &serde_json::json!({"uuid": null}),
            );

            computer.session.write(&[entries(), vec![stopped]].concat());
        }),
    ];

    for (case, fault) in faults {
        Harness::test(|harness| {
            let mut computer = Computer::new(harness);
            fault(&mut computer);

            computer.assert_held(case);

            assert!(computer.store.has_change("local_1"), "{case}");
            assert!(computer.store.is_held(), "{case}");
            assert!(!computer.store.shows("work"), "{case}");
            computer.assert_held(case);

            // The same line is the same stop.
            assert!(!computer.store.has_change("local_1"), "{case}");

            computer.store.decide("clear", &[]).assert_code(0);

            assert!(!computer.store.has_change("local_1"), "{case}");
            assert!(!computer.store.is_held(), "{case}");

            let (status, _) = computer.status();

            assert_eq!(status["flags"][0]["held"], false, "{case}");

            // What came before the clear stays unread.
            assert!(!computer.turns().text().contains(SECRET), "{case}");
            assert!(!computer.store.shows("work"), "{case}");
        });
    }
}

/// There's nothing to mark then, so every command that needs it fails, and `status` says why.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_over_a_file_that_cant_be_read() {
    let faults: [Fault; 6] = [
        ("the transcript", |computer| {
            replace(&computer.session.path());
        }),
        ("a subagent's transcript", |computer| {
            computer.session.write_subagent("agent-1.jsonl/inner", &[]);
        }),
        ("the subagents' directory", |computer| {
            link(&computer.session.path().with_extension(""));
        }),
        ("an earlier transcript", |computer| {
            let earlier = computer.session.path();
            computer.session.start_transcript("t2", &entries());
            replace(&earlier);
        }),
        ("the app's record", |computer| {
            computer
                .harness
                .write_session_text("Claude", "account", "local_1", "{");
        }),
        ("a directory of the app's records", |computer| {
            let record = computer
                .harness
                .session_path("Claude", "account", "local_1");
            let accounts = record
                .ancestors()
                .nth(3)
                .expect("an account is in a directory");

            link(&accounts.join("unmounted"));
        }),
    ];

    for (case, fault) in faults {
        Harness::test(|harness| {
            let mut computer = Computer::new(harness);
            fault(&mut computer);
            let before = computer.store.git(&["rev-parse", "main"]);

            computer.assert_held(case);

            let (status, _) = computer.status();

            assert!(status["note"].is_string(), "{case}: {status}");

            computer.turns().assert_code(1);
            computer.store.scan("local_1", &[]).assert_code(1);
            harness
                .run(&["claude-code", "stops", "local_1"])
                .assert_code(1);

            assert_eq!(computer.store.git(&["rev-parse", "main"]), before, "{case}");
        });
    }
}

/// A computer with two subjects, each with a session: `alpha` has `local_1`, and `beta` has
/// `local_2`. In `alpha`'s log, there's also a mark on an earlier session that a person cleared.
fn with_two_subjects(harness: &Harness) -> Computer<'_> {
    let computer = Computer::new(harness);
    let other = [session::prompt("p2", "12:00", "Secret, too")];
    Session::new(harness, "local_2", &other);
    computer.states.add_driven("beta", "local_2");

    let earlier = serde_json::json!({"session": "local_0"});
    let cleared = serde_json::json!({"session": "local_0", "state": "cleared", "by": "Sam"});
    computer.store.append(&[
        marks::mark("12:01", &earlier),
        marks::mark("12:02", &cleared),
    ]);

    computer
}

/// Checks that `status` has every session of `subject` held, `session` among them, and says why.
#[track_caller]
fn assert_all_held(computer: &Computer<'_>, subject: &str, session: &str) {
    let status = computer
        .states
        .status(&computer.store, &["--subject", subject])
        .remove(0);
    let flags = status["flags"].as_array().expect("the flags are an array");

    assert!(
        flags.iter().any(|flag| flag["session"] == session),
        "{status}"
    );
    assert!(flags.iter().all(|flag| flag["held"] == true), "{status}");
    assert!(status["note"].is_string(), "{status}");
    assert!(!status.to_string().contains(SECRET), "{status}");
}

/// A line that can't be read could have marked any session, whether holding is on or not.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn every_session_is_held_over_a_log_that_cant_be_read() {
    let faults: [Fault; 6] = [
        ("a broken line", |computer| {
            computer.commit_log(|log| format!("{BROKEN}{log}"));
        }),
        ("a line that was cut off", |computer| {
            computer.commit_log(|log| format!("{log}{}", BROKEN.trim_end()));
        }),
        ("a mark without its session", |computer| {
            let nameless = marks::mark("12:00", &serde_json::json!({"session": null}));

            computer.commit_log(|log| format!("{log}{nameless}\n"));
        }),
        ("a log that git has lost", |computer| {
            let blob = computer.store.git(&["rev-parse", "main:alpha/log.jsonl"]);
            let (directory, name) = blob.split_at(2);
            let objects = computer.store.path().join(".git/objects");

            std::fs::remove_file(objects.join(directory).join(name))
                .expect("removing a git object");
        }),
        ("another machine's branch", |computer| {
            std::fs::write(
                computer.store.path().join(".git/refs/heads/studio"),
                "0123\n",
            )
            .expect("breaking a branch");
        }),
        ("the whole store", |computer| {
            std::fs::rename(computer.store.path(), computer.harness.path("elsewhere"))
                .expect("moving the store away");
        }),
    ];

    for (case, fault) in faults {
        for setting in ["2026-12-01T00:00:00Z", ""] {
            Harness::test(|harness| {
                let mut computer = with_two_subjects(harness);
                harness.set_env(marks::HOLDING, setting);
                fault(&mut computer);

                for (subject, session) in [("alpha", "local_1"), ("beta", "local_2")] {
                    assert_all_held(&computer, subject, session);

                    let turns = computer.store.run(&["claude-code", "turns"], &[session]);

                    turns.assert_code(1);
                    assert_eq!(turns.text(), "", "{case}");
                }

                for command in [
                    &["snapshot"][..],
                    &["contamination", "list"],
                    &["flag", "list"],
                ] {
                    let finished = computer.store.run(command, &["--json"]);

                    finished.assert_code(1);
                    assert_eq!(finished.text(), "", "{case}");
                }

                computer.store.scan("local_1", &[]).assert_code(1);
                computer.store.decide("clear", &[]).assert_code(1);
                computer.store.decide("hold", &[]).assert_code(1);
            });
        }
    }
}

/// Every mark holds its session then, whenever its stop was.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn marked_session_is_held_over_a_setting_that_cant_be_read() {
    let file = ".config/supercompactor/enforce-flags-from";

    for (case, variable, contents) in [
        ("a variable that isn't a time", "soon", None),
        ("a variable of only spaces", " ", None),
        ("a file that isn't a time", "", Some("soon\n")),
        ("an empty file", "", Some("")),
        ("a file of only spaces", "", Some(" \n")),
        ("a directory in the file's place", "", None),
    ] {
        Harness::test(|harness| {
            let computer = Computer::new(harness);
            harness.set_env(marks::HOLDING, variable);
            let mark = marks::mark("12:02", &serde_json::json!({}));
            computer.store.append(&[mark]);

            if let Some(contents) = contents {
                harness.write(file, contents);
            } else if variable.is_empty() {
                harness.write(&format!("{file}/inside"), "");
            }

            computer.assert_held(case);

            assert!(computer.store.is_held(), "{case}");
            assert!(!computer.store.shows("work"), "{case}");
        });
    }
}

/// A summary that names only its transcript could be of a session that's held. Here, only the app's
/// record says so.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_fails_if_it_cant_tell_whose_a_summary_is() {
    Harness::test(|harness| {
        let mut computer = Computer::new(harness);
        computer.session.start_transcript("t2", &entries());
        let nameless = serde_json::json!({
            "title": "Secret work",
            "source": {"transcript": "t2"},
        });
        computer.store.append(&[
            marks::mark("12:02", &serde_json::json!({})),
            record::with(marks::summary("nameless", "12:30"), &nameless),
        ]);

        assert!(!computer.store.shows("nameless"));

        harness.write_session_text("Claude", "account", "local_1", "{");
        let finished = computer.store.run(&["snapshot"], &["--json"]);

        finished.assert_code(1);
        assert_eq!(finished.text(), "");
    });
}
