//! Whatever could hide a stop holds the session: `status` and `readable` say so, and neither they
//! nor `turns` give out any of it. `snapshot` doesn't either once the session is marked.

use std::path::Path;
use std::path::PathBuf;

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::record;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;
use supercompactor_conformance::store::Store;

use crate::computer;
use crate::computer::Computer;
use crate::computer::SECRET;

/// A line that can't be read.
const BROKEN: &str = "{\"type\": \"assistant\", \n";

/// What went wrong on a computer, and how to have it happen.
type Fault = (&'static str, fn(&mut Computer<'_>));

/// Makes a link to a directory that isn't there, as on a disk that isn't mounted.
fn link(path: &Path) {
    std::os::unix::fs::symlink("unmounted/directory", path).expect("making a link");
}

/// The directory that's this many levels above the app's record of the session.
fn directory_of_records(computer: &Computer<'_>, levels: usize) -> PathBuf {
    let record = computer
        .harness
        .session_path("Claude", "account", "local_1");

    record
        .ancestors()
        .nth(levels)
        .expect("a record is in directories")
        .to_owned()
}

/// Without this, the other tests would pass for a program that never prints anything.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_free_without_a_doubt() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);

        computer.store.scan("local_1", &[]).assert_code(0);
        let (status, table) = (computer.status("alpha"), computer.table());

        assert_eq!(status["flags"], serde_json::json!([]));
        assert_eq!(status["open_step"], "Secret step");
        assert_eq!(status["waits_on"], serde_json::json!(["Bash: make Secret"]));
        assert_eq!(status["note"], serde_json::Value::Null);
        assert!(table.contains(SECRET), "{table}");
        assert!(computer.turns().text().contains(SECRET));
        assert!(computer.store.shows("work"));
        computer.readable(&["local_1"]).assert_code(0);
    });
}

/// A stop counts from when it's in the transcript, not from when something records it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_over_a_stop_that_is_not_recorded_yet() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let stopped = session::stopped("r1", "12:04");
        computer
            .session
            .write(&[computer::entries(), vec![stopped]].concat());

        computer.assert_held("not recorded");

        let status = computer.status("alpha");

        assert_eq!(status["open_step"], "(hidden)");
        assert_eq!(status["waits_on"], serde_json::json!(["Bash: (hidden)"]));
        assert_eq!(status["flags"][0]["history"], serde_json::json!([]));

        assert!(computer.store.has_change("local_1"));
        computer.assert_held("recorded");

        let status = computer.status("alpha");

        assert_eq!(status["flags"][0]["history"][0]["state"], "flagged");
    });
}

/// What could be a stopped reply counts as one, until a person clears it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_over_a_line_that_could_be_a_stop() {
    let faults: [Fault; 6] = [
        ("a broken line", |computer| {
            computer.write(&format!("{}{BROKEN}", record::lines(&computer::entries())));
        }),
        ("a broken line at the start", |computer| {
            computer.write(&format!("{BROKEN}{}", record::lines(&computer::entries())));
        }),
        ("a broken line that a rewind undid", |computer| {
            computer.write(&format!("{}{BROKEN}", record::lines(&computer::entries())));
            computer
                .session
                .start_transcript("t2", &computer::entries());
        }),
        (
            "a line that was cut off before the session went on",
            |computer| {
                let text = record::lines(&computer::entries());
                computer.write(&format!("{text}{}", BROKEN.trim_end()));
                computer
                    .session
                    .start_transcript("t2", &computer::entries());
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

            computer
                .session
                .write(&[computer::entries(), vec![stopped]].concat());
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

            let status = computer.status("alpha");

            assert_eq!(status["flags"][0]["held"], false, "{case}");

            // What came before the clear stays unread.
            assert!(!computer.turns().text().contains(SECRET), "{case}");
            assert!(!computer.store.shows("work"), "{case}");
            computer.readable(&["local_1"]).assert_code(4);
        });
    }
}

/// A clear covers the lines that were there, and no later one.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_over_another_line_that_could_be_a_stop() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let text = format!("{}{BROKEN}", record::lines(&computer::entries()));

        computer.write(&text);

        assert!(computer.store.has_change("local_1"));

        computer.store.decide("clear", &[]).assert_code(0);

        assert!(!computer.is_held());

        computer.write(&format!("{text}{BROKEN}"));
        computer.assert_held("before a scan");

        assert!(computer.store.has_change("local_1"));
        assert!(computer.store.is_held());
        computer.assert_held("after a scan");
    });
}

/// A line has no time that could be read, and it may be from after the switch-on.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_over_a_line_from_about_when_holding_was_switched_on() {
    for (switched_on, is_held) in [
        ("2026-12-01T12:02:30Z", true),
        ("2026-12-01T12:03:30Z", false),
    ] {
        Harness::test(|harness| {
            let computer = Computer::new(harness);
            harness.set_env(marks::HOLDING, switched_on);
            let entries = computer::entries();
            let (last, earlier) = entries.split_last().expect("there are entries");
            let last = record::lines(std::slice::from_ref(last));

            computer.write(&format!("{}{BROKEN}{last}", record::lines(earlier)));

            let assert_judged = || {
                assert_eq!(computer.is_held(), is_held, "{switched_on}");
                computer
                    .readable(&["local_1"])
                    .assert_code(if is_held { 3 } else { 0 });
            };

            assert_judged();
            assert!(computer.store.has_change("local_1"));
            assert_eq!(computer.store.is_held(), is_held, "{switched_on}");
            assert_judged();
        });
    }
}

/// Before anything says since when sessions are held, such a line is recorded with the time of the
/// message before it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_over_a_line_that_was_recorded_before_holding_was_switched_on() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        harness.set_env(marks::HOLDING, "");
        let entries = computer::entries();
        let (last, earlier) = entries.split_last().expect("there are entries");
        let last = record::lines(std::slice::from_ref(last));
        computer.write(&format!("{}{BROKEN}{last}", record::lines(earlier)));

        assert!(computer.store.has_change("local_1"));
        assert!(!computer.store.is_held());

        harness.set_env(marks::HOLDING, "2026-12-01T12:02:30Z");
        computer.assert_held("before the next scan");

        assert!(computer.store.has_change("local_1"));
        assert!(computer.store.is_held());
        computer.assert_held("after the next scan");
    });
}

/// There's nothing to mark then, so every command that needs it fails, and `status` says why.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn session_is_held_over_a_file_that_cant_be_read() {
    let faults: [Fault; 8] = [
        ("the transcript", |computer| {
            computer::replace(&computer.session.path());
        }),
        ("a subagent's transcript", |computer| {
            computer.session.write_subagent("agent-1.jsonl/inner", &[]);
        }),
        ("the subagents' directory", |computer| {
            link(&computer.session.path().with_extension(""));
        }),
        ("an earlier transcript", |computer| {
            let earlier = computer.session.path();
            computer
                .session
                .start_transcript("t2", &computer::entries());
            computer::replace(&earlier);
        }),
        ("the app's record", |computer| {
            computer
                .harness
                .write_session_text("Claude", "account", "local_1", "{");
        }),
        ("the directory of an organization", |computer| {
            link(&directory_of_records(computer, 2).join("unmounted"));
        }),
        ("the directory of an account", |computer| {
            link(&directory_of_records(computer, 3).join("unmounted"));
        }),
        ("the directory of a profile", |computer| {
            let profiles = directory_of_records(computer, 5);

            std::fs::create_dir(profiles.join("Claude-Work")).expect("making a profile");
            link(&profiles.join("Claude-Work/claude-code-sessions"));
        }),
    ];

    for (case, fault) in faults {
        Harness::test(|harness| {
            let mut computer = Computer::new(harness);
            fault(&mut computer);
            let before = computer.store.git(&["rev-parse", "main"]);

            computer.assert_held(case);

            let status = computer.status("alpha");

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
/// `local_2`. Each log also has a mark on an earlier session that a person cleared, and `alpha`'s a
/// summary of one that never had any.
fn with_two_subjects(harness: &Harness) -> Computer<'_> {
    let computer = Computer::new(harness);
    let other = [
        session::prompt("p2", "12:00", "Secret, too"),
        session::reply("m9", "12:01", "Secret answer"),
    ];
    Session::new(harness, "local_2", &other);
    computer.states.add_driven("beta", "local_2");
    computer.states.write("beta", "cursor", "m9");

    let earlier = |subject: &str, session: &str| {
        let fields = serde_json::json!({
            "subject": subject,
            "session": session,
            "state": "cleared",
            "by": "Sam",
        });

        marks::mark("12:02", &fields)
    };
    computer.store.append(&[
        earlier("alpha", "local_0"),
        earlier("beta", "local_3"),
        record::with(
            marks::summary("unmarked", "12:30"),
            &serde_json::json!({"source": {"session": "local_9", "transcript": "t9"}}),
        ),
    ]);

    computer
}

/// Else, the next test would pass for a program that always has all of them held.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn sessions_are_free_if_every_log_can_be_read() {
    Harness::test(|harness| {
        let computer = with_two_subjects(harness);
        let (alpha, beta) = (computer.status("alpha"), computer.status("beta"));

        assert_eq!(computer::held(&alpha), [("local_0", false)]);
        assert_eq!(computer::held(&beta), [("local_3", false)]);

        for status in [alpha, beta] {
            assert_eq!(status["note"], serde_json::Value::Null, "{status}");
        }
    });
}

/// A line that can't be read could have marked any session, whether holding is on or not.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn every_session_is_held_over_a_log_that_cant_be_read() {
    let of_alpha = &["local_0", "local_1", "local_9"][..];
    let of_beta = &["local_2", "local_3"][..];
    let all = [of_alpha, of_beta];

    // Beside each is which sessions of `alpha` and `beta` can still be known.
    let faults: [(Fault, [&[&str]; 2]); 6] = [
        (
            ("a broken line", |computer| {
                computer.commit_log(|log| format!("{BROKEN}{log}"));
            }),
            all,
        ),
        (
            ("a line that was cut off", |computer| {
                computer.commit_log(|log| format!("{log}{}", BROKEN.trim_end()));
            }),
            all,
        ),
        (
            ("a mark without its session", |computer| {
                let nameless = marks::mark("12:00", &serde_json::json!({"session": null}));

                computer.commit_log(|log| format!("{log}{nameless}\n"));
            }),
            all,
        ),
        (
            ("a log that git has lost", |computer| {
                let blob = computer.store.git(&["rev-parse", "main:alpha/log.jsonl"]);
                let (directory, name) = blob.split_at(2);
                let objects = computer.store.path().join(".git/objects");

                std::fs::remove_file(objects.join(directory).join(name))
                    .expect("removing a git object");
            }),
            [&["local_1"], of_beta],
        ),
        (
            ("another machine's branch", |computer| {
                std::fs::write(
                    computer.store.path().join(".git/refs/heads/studio"),
                    "0123\n",
                )
                .expect("breaking a branch");
            }),
            all,
        ),
        (
            ("the whole store", |computer| {
                std::fs::rename(computer.store.path(), computer.harness.path("elsewhere"))
                    .expect("moving the store away");
            }),
            [&["local_1"], &["local_2"]],
        ),
    ];

    for ((case, fault), known) in faults {
        for setting in ["2026-12-01T00:00:00Z", ""] {
            Harness::test(|harness| {
                let mut computer = with_two_subjects(harness);
                harness.set_env(marks::HOLDING, setting);
                fault(&mut computer);

                for ((subject, session), known) in [("alpha", "local_1"), ("beta", "local_2")]
                    .into_iter()
                    .zip(known)
                {
                    let status = computer.status(subject);
                    let expected: Vec<(&str, bool)> =
                        known.iter().map(|session| (*session, true)).collect();

                    assert_eq!(computer::held(&status), expected, "{case}: {status}");
                    assert!(status["note"].is_string(), "{case}: {status}");
                    assert!(!status.to_string().contains(SECRET), "{case}: {status}");

                    let turns = computer.store.run(&["claude-code", "turns"], &[session]);

                    turns.assert_code(1);
                    assert_eq!(turns.text(), "", "{case}");

                    let readable = computer.readable(&[session, "--json"]);

                    readable.assert_code(1);
                    assert!(readable.json()[0]["readable"].is_null(), "{case}");

                    // What was recorded of a session can be in any subject's log, too.
                    for command in ["snapshot", "log"] {
                        let finished = computer.store.run(&[command], &["--subject", subject]);

                        finished.assert_code(1);
                        assert_eq!(finished.text(), "", "{case}");
                    }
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
        computer
            .session
            .start_transcript("t2", &computer::entries());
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

/// A mark holds the whole session, and only the app's record says which transcripts it had.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn contamination_list_fails_if_it_cant_tell_a_marked_sessions_transcripts() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        computer
            .store
            .append(&[marks::mark("12:02", &serde_json::json!({}))]);

        assert_eq!(
            computer.store.marks()[0]["transcripts"],
            serde_json::json!(["t1"])
        );

        harness.write_session_text("Claude", "account", "local_1", "{");
        let finished = computer.store.run(&["contamination", "list"], &["--json"]);

        finished.assert_code(1);
        assert_eq!(finished.text(), "");
    });
}

/// On a computer that never had the session, nothing says that the transcript isn't of it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_hides_a_summary_of_a_transcript_that_could_be_held() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let of_transcript = |topic: &str, transcript: &str| {
            let fields = serde_json::json!({"source": {"transcript": transcript}});

            record::with(marks::summary(topic, "12:30"), &fields)
        };

        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");
        store.append(&[
            of_transcript("marked", "t1"),
            of_transcript("unknown", "t5"),
        ]);

        assert!(store.shows("marked") && store.shows("unknown"));

        store.append(&[marks::mark("12:02", &serde_json::json!({}))]);

        assert!(!store.shows("marked") && !store.shows("unknown"));
    });
}
