//! Reading a session's transcripts: where `claude-code transcript` finds them, and what
//! `claude-code turns` prints of them.
//!
//! What `turns` prints goes into a model's prompt, so it's compared as it stands.

use std::time::Duration;
use std::time::SystemTime;

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::record;
use supercompactor_conformance::secrets;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;
use supercompactor_conformance::store::Store;

/// The lines that `turns` prints of `local_1`, with `extra` arguments.
#[track_caller]
fn turns(harness: &Harness, extra: &[&str]) -> Vec<String> {
    let arguments = [&["claude-code", "turns", "local_1"], extra].concat();

    harness
        .succeed(&arguments)
        .text()
        .split_terminator('\n')
        .map(str::to_owned)
        .collect()
}

/// The lines that `turns` prints of a session whose transcript, `t1`, holds `entries`,
/// without the first, which names the transcript, and the last, which gives the cursor.
#[track_caller]
fn describe(entries: &[serde_json::Value]) -> Vec<String> {
    let mut printed = Vec::new();

    Harness::test(|harness| {
        Session::with_transcript(harness, "local_1", "t1", entries);
        printed = turns(harness, &[]);
    });

    assert_eq!(
        printed.first().map(String::as_str),
        Some("--- transcript t1 ---")
    );
    assert!(
        printed
            .last()
            .is_some_and(|line| line.starts_with("next: --after "))
    );

    printed[1..printed.len() - 1].to_vec()
}

/// The transcripts that `transcript` names of `local_1`, by their IDs.
#[track_caller]
fn transcripts(harness: &Harness, extra: &[&str]) -> Vec<String> {
    let arguments = [&["claude-code", "transcript", "local_1"], extra].concat();

    harness
        .succeed(&arguments)
        .text()
        .lines()
        .map(|line| {
            let path = std::path::Path::new(line);

            assert!(path.is_file(), "{line}");

            path.file_stem()
                .and_then(|stem| stem.to_str())
                .expect("a transcript has a name")
                .to_owned()
        })
        .collect()
}

/// The current transcript, or every one that's left, oldest first.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn transcript_names_a_sessions_files() {
    Harness::test(|harness| {
        let mut session = Session::with_transcript(harness, "local_1", "t1", &[]);
        session.start_transcript("t2", &[]);
        session.start_transcript("t3", &[]);
        std::fs::remove_file(harness.transcript_path("t2")).expect("removing a transcript");

        assert_eq!(transcripts(harness, &[]), ["t3"]);
        assert_eq!(transcripts(harness, &["--all"]), ["t1", "t3"]);
    });
}

/// The same transcript can be in two projects, as when a session moved.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn transcript_prefers_the_latest_copy() {
    Harness::test(|harness| {
        Session::with_transcript(harness, "local_1", "t1", &[]);
        let copy = harness.write(".claude/projects/another/t1.jsonl", "");
        let set_age = |path: &std::path::Path, seconds: u64| {
            let time = SystemTime::now() - Duration::from_secs(seconds);

            std::fs::File::options()
                .write(true)
                .open(path)
                .and_then(|file| file.set_modified(time))
                .expect("setting a file's time");
        };
        let print = || {
            let finished = harness.succeed(&["claude-code", "transcript", "local_1"]);

            std::path::PathBuf::from(finished.text().trim_end())
        };

        set_age(&copy, 60);

        assert_eq!(print(), harness.transcript_path("t1"));

        set_age(&harness.transcript_path("t1"), 120);

        assert_eq!(print(), copy);
    });
}

/// A transcript that was deleted is left out. One that could be in a directory that isn't
/// there just now, or is a link to a file that isn't, may not be deleted, so what needs every
/// transcript fails. What needs only the current one goes on.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn transcript_fails_when_it_may_be_elsewhere() {
    for link in ["another", "-home-sam-service/t1.jsonl"] {
        Harness::test(|harness| {
            let mut session = Session::with_transcript(harness, "local_1", "t1", &[]);
            session.start_transcript("t2", &[session::prompt("p1", "12:00", "Hi")]);
            std::fs::remove_file(harness.transcript_path("t1")).expect("removing a transcript");

            assert_eq!(transcripts(harness, &["--all"]), ["t2"]);
            assert_eq!(turns(harness, &["--after", "p1"]), ["next: --after p1"]);

            std::os::unix::fs::symlink(
                harness.path("unmounted"),
                harness.path(&format!(".claude/projects/{link}")),
            )
            .expect("making a link");

            for command in [
                &["transcript", "local_1", "--all"][..],
                &["turns", "local_1", "--after", "p1"],
                &["stops", "local_1"],
            ] {
                let finished = harness.run(&[&["claude-code"], command].concat());

                assert_eq!(finished.code, 1, "{command:?}: {}", finished.stderr);
                assert_eq!(finished.text(), "", "{command:?}");
            }

            assert_eq!(transcripts(harness, &[]), ["t2"]);
        });
    }
}

/// A session has a record in each account, or profile of the app, that it was used in. The
/// latest one counts.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn transcript_goes_by_the_latest_record() {
    Harness::test(|harness| {
        for name in ["t1", "t2"] {
            harness.write_transcript(name, &[]);
        }

        harness.write_session(
            "Claude",
            "one",
            &serde_json::json!({
                "sessionId": "local_1",
                "cliSessionId": "t1",
                "lastActivityAt": 1_000,
            }),
        );

        assert_eq!(transcripts(harness, &[]), ["t1"]);

        harness.write_session(
            "Claude-Work",
            "two",
            &serde_json::json!({
                "sessionId": "local_1",
                "cliSessionId": "t2",
                "lastActivityAt": 2_000,
                "title": "A field that isn't read",
            }),
        );

        assert_eq!(transcripts(harness, &[]), ["t2"]);
    });
}

/// A record that can't be read could be the latest one, and name a transcript that no other
/// does.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn transcript_fails_on_a_record_it_cant_read() {
    let with_path = serde_json::json!({"sessionId": "local_1", "cliSessionId": "../t2"});
    let with_number = serde_json::json!({"sessionId": "local_1", "cliSessionId": 7});

    for broken in [
        "",
        "{",
        "[]",
        &with_path.to_string(),
        &with_number.to_string(),
    ] {
        Harness::test(|harness| {
            Session::with_transcript(harness, "local_1", "t1", &[]);
            harness.write_session_text("Claude", "broken", "local_1", broken);

            for command in ["transcript", "turns", "stops"] {
                let finished = harness.run(&["claude-code", command, "local_1"]);

                assert_eq!(finished.code, 1, "{command}, {broken:?}");
                assert_eq!(finished.text(), "", "{command}, {broken:?}");
            }
        });
    }
}

/// Where sessions' records and transcripts are can be options, or for transcripts Claude Code's
/// own setting.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn transcript_looks_where_its_told() {
    Harness::test(|harness| {
        let record = serde_json::json!({"sessionId": "local_1", "cliSessionId": "t1"});
        harness.write(
            "records/account/organization/local_1.json",
            record.to_string(),
        );
        let path = harness.write("config/projects/project/t1.jsonl", "");
        let run = |extra: &[&str]| {
            let arguments = [
                "claude-code",
                "transcript",
                "local_1",
                "--sessions-dir",
                "records",
            ];

            harness.run(&[&arguments, extra].concat())
        };

        run(&[]).assert_code(1);

        assert_eq!(
            run(&["--projects-dir", "config/projects"])
                .assert_code(0)
                .text(),
            "config/projects/project/t1.jsonl\n"
        );

        harness.set_env(
            "CLAUDE_CONFIG_DIR",
            harness.path("config").to_str().expect("UTF-8"),
        );

        assert_eq!(
            run(&[]).assert_code(0).text(),
            format!("{}\n", path.display())
        );
    });
}

/// An ID goes into a path, so one that isn't an ID is refused.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn transcript_fails_without_the_session() {
    Harness::test(|harness| {
        for command in ["transcript", "turns", "stops"] {
            for id in ["local_1", "../local_1", "*"] {
                let finished = harness.run(&["claude-code", command, id]);

                assert!([1, 2].contains(&finished.code), "{command} {id}");
                assert_eq!(finished.text(), "", "{command} {id}");
                assert!(!finished.stderr.contains("Traceback"), "{command} {id}");
            }
        }
    });
}

/// Each prompt, reply, tool call and tool result is a line, and the last gives the ID to go
/// on after.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_prints_a_line_for_each_message() {
    Harness::test(|harness| {
        let entries = [
            session::prompt("p1", "12:00", "Fix the build\n\nIt's red."),
            session::reply_blocks(
                "a1",
                "12:01",
                &serde_json::json!([
                    {"type": "thinking", "thinking": "Hm."},
                    {"type": "text", "text": "I'll look."},
                    {"type": "tool_use", "id": "c1", "name": "Bash", "input": {"command": "make"}},
                ]),
            ),
            session::tool_result("u1", "12:02", "c1", &serde_json::json!("All green")),
            session::reply("a2", "12:03", "It's fixed."),
        ];
        Session::with_transcript(harness, "local_1", "t1", &entries);

        assert_eq!(
            turns(harness, &[]),
            [
                "--- transcript t1 ---",
                "[2026-12-01T12:00:00.000Z] user: Fix the build",
                "",
                "It's red.",
                "[2026-12-01T12:01:00.000Z] assistant: I'll look.",
                r#"  → Bash {"command": "make"}"#,
                "[2026-12-01T12:02:00.000Z]   ← All green",
                "[2026-12-01T12:03:00.000Z] assistant: It's fixed.",
                "next: --after a2",
            ]
        );
    });
}

/// Who a prompt is from comes from its origin, or else from what started its turn.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_says_who_a_prompt_is_from() {
    let from =
        |fields: serde_json::Value| record::with(session::prompt("p1", "12:00", "Hi"), &fields);
    let cases = [
        (
            from(serde_json::json!({"origin": {"kind": "human"}})),
            "user",
        ),
        (
            from(serde_json::json!({"origin": {"kind": "peer", "name": "Scout"}})),
            "peer Scout",
        ),
        (
            from(serde_json::json!({"origin": {"kind": "peer", "from": "local_7"}})),
            "peer local_7",
        ),
        (
            from(serde_json::json!({"origin": {"kind": "task-notification"}})),
            "task-notification",
        ),
        (
            from(serde_json::json!({"turnOrigin": "scheduled"})),
            "scheduled",
        ),
        (
            from(serde_json::json!({"origin": {"kind": "coordinator"}, "isMeta": true})),
            "coordinator",
        ),
        (
            from(serde_json::json!({"isCompactSummary": true})),
            "compacted",
        ),
        (
            session::queued("q1", "12:00", "Hi", &serde_json::json!({})),
            "user",
        ),
        (
            session::queued(
                "q1",
                "12:00",
                "Hi",
                &serde_json::json!({"origin": {"kind": "human"}}),
            ),
            "user",
        ),
        (
            session::queued(
                "q1",
                "12:00",
                "Hi",
                &serde_json::json!({"commandMode": "task-notification"}),
            ),
            "task-notification",
        ),
    ];

    for (message, speaker) in cases {
        assert_eq!(
            describe(std::slice::from_ref(&message)),
            [format!("[{}] {speaker}: Hi", session::at("12:00"))],
            "{message}"
        );
    }
}

/// What the harness adds isn't anyone's words, a subagent's own messages are only for it,
/// and an entry of a kind that isn't known says nothing.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_leaves_out_what_nobody_said() {
    let reminder = "<system-reminder>\nBe brief.\n</system-reminder>";
    let entries = [
        session::prompt("p1", "12:00", reminder),
        session::prompt("p2", "12:01", &format!("{reminder}Ship it{reminder}")),
        record::with(
            session::prompt("p3", "12:02", "A skill's text"),
            &serde_json::json!({"isMeta": true}),
        ),
        record::with(
            session::prompt("p4", "12:03", "For a subagent"),
            &serde_json::json!({"isSidechain": true}),
        ),
        record::with(
            session::reply("a1", "12:04", "From a subagent"),
            &serde_json::json!({"isSidechain": true}),
        ),
        session::entry(
            "attachment",
            "n1",
            "12:05",
            &serde_json::json!({"attachment": {"type": "todo", "prompt": "x"}}),
        ),
        session::entry(
            "system",
            "n2",
            "12:06",
            &serde_json::json!({"content": "x"}),
        ),
        session::entry(
            "from-a-newer-version",
            "n3",
            "12:07",
            &serde_json::json!({"message": {"content": "x"}}),
        ),
        serde_json::json!({"type": "summary", "summary": "x"}),
        serde_json::json!(["not", "an", "object"]),
    ];

    assert_eq!(
        describe(&entries),
        ["[2026-12-01T12:01:00.000Z] user: Ship it"]
    );
}

/// What a tool was given is printed as Python's `json.dumps` writes it, in its own order.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_prints_a_tools_input_as_python_does() {
    let call = r#"{
        "type": "assistant", "uuid": "a1", "timestamp": "2026-12-01T12:00:00.000Z",
        "message": {"role": "assistant", "content": [{
            "type": "tool_use", "id": "c1", "name": "Edit", "input": {
                "z":1,"a":[1.0,1e-5,1E22,-0.0,1.50,123456789012345678901234567890],
                "text":"caf\u00e9 \"q\" \\ \n\t\u0001\u007f \ud83d\ude00 /",
                "none":null,"yes":true,"empty":[{},[]]
            }
        }]}
    }"#
    .replace('\n', " ");

    Harness::test(|harness| {
        Session::with_transcript(harness, "local_1", "t1", &[]);
        harness.write(
            ".claude/projects/-home-sam-service/t1.jsonl",
            format!("{call}\n"),
        );

        assert_eq!(
            turns(harness, &[])[1],
            format!(
                "[{}]   → Edit {}",
                session::at("12:00"),
                concat!(
                    r#"{"z": 1, "a": [1.0, 1e-05, 1e+22, -0.0, 1.5, "#,
                    r#"123456789012345678901234567890], "#,
                    r#""text": "café \"q\" \\ \n\t\u0001"#,
                    "\u{7f}",
                    r#" 😀 /", "none": null, "yes": true, "empty": [{}, []]}"#,
                )
            )
        );
    });
}

/// Long texts are cut, and the cut says by how much. Lengths are in characters.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_cuts_long_texts() {
    let long = "é".repeat(5_000);
    let input = serde_json::json!({"text": long});
    let entries = [
        session::prompt("p1", "12:00", &long),
        session::reply("a1", "12:01", &long),
        session::tool_call("a2", "12:02", "c1", "Write", &input),
        session::tool_result("u2", "12:03", "c1", &serde_json::json!(long)),
        session::tool_call("a3", "12:04", "c2", "Agent", &serde_json::json!({})),
        session::tool_result(
            "u3",
            "12:05",
            "c2",
            &serde_json::json!([{"type": "text", "text": long}]),
        ),
        session::tool_call("a4", "12:06", "c3", "Task", &serde_json::json!({})),
        session::tool_result("u4", "12:07", "c3", &serde_json::json!(long)),
    ];
    let words = "é".repeat(4_000);
    let result = "é".repeat(300);
    let arguments: String = input
        .to_string()
        .replace(':', ": ")
        .chars()
        .take(300)
        .collect();

    assert_eq!(
        describe(&entries),
        [
            format!("[{}] user: {words}… [1000 more]", session::at("12:00")),
            format!("[{}] assistant: {words}… [1000 more]", session::at("12:01")),
            format!(
                "[{}]   → Write {arguments}… [4712 more]",
                session::at("12:02")
            ),
            format!("[{}]   ← {result}… [4700 more]", session::at("12:03")),
            format!("[{}]   → Agent {{}}", session::at("12:04")),
            format!("[{}]   ← {words}… [1000 more]", session::at("12:05")),
            format!("[{}]   → Task {{}}", session::at("12:06")),
            format!("[{}]   ← {words}… [1000 more]", session::at("12:07")),
        ]
    );
}

/// What a subagent gave is known by its call, also when that was read before.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_cuts_a_result_by_its_earlier_call() {
    Harness::test(|harness| {
        let entries = [
            session::tool_call("a1", "12:00", "c1", "Agent", &serde_json::json!({})),
            session::tool_result("u1", "12:01", "c1", &serde_json::json!("é".repeat(5_000))),
        ];
        Session::with_transcript(harness, "local_1", "t1", &entries);
        let printed = turns(harness, &["--after", "a1"]);

        assert!(printed[1].ends_with("é… [1000 more]"), "{}", printed[1]);
    });
}

/// Keys are blanked before a text is cut, so that no part of one is left at the cut.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_blanks_keys() {
    let (kind, key) = secrets::samples().swap_remove(0);
    let blanked = format!("[redacted {kind}]");
    let padding = "x".repeat(3_990);
    let entries = [
        session::prompt("p1", "12:00", &format!("Use {key}")),
        session::reply("a1", "12:01", &format!("{padding} {key} and on")),
        session::tool_call(
            "a2",
            "12:02",
            "c1",
            "Bash",
            &serde_json::json!({"command": key}),
        ),
        session::tool_result("u2", "12:03", "c1", &serde_json::json!(key)),
    ];
    let printed = describe(&entries).join("\n");

    assert!(!printed.contains(&key[..8]), "{printed}");
    assert!(printed.contains(&format!("user: Use {blanked}")));
}

/// A text cut in the middle of an emoji leaves half of it, which can't be printed.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_replaces_half_a_character() {
    Harness::test(|harness| {
        Session::with_transcript(harness, "local_1", "t1", &[]);
        let text = record::lines(&[
            session::prompt("p1", "12:00", "HIGH and LOW, whole 😀"),
            session::tool_call(
                "a1",
                "12:01",
                "c1",
                "Bash",
                &serde_json::json!({"command": "HIGH"}),
            ),
        ]);
        harness.write(
            ".claude/projects/-home-sam-service/t1.jsonl",
            text.replace("HIGH", "\\ud83d").replace("LOW", "\\uDE00"),
        );
        let printed = turns(harness, &[]);

        assert!(printed[1].ends_with("user: \u{fffd} and \u{fffd}, whole 😀"));
        assert!(printed[2].ends_with("{\"command\": \"\u{fffd}\"}"));
    });
}

/// A byte that isn't text doesn't keep its line from being read.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_replaces_a_byte_that_isnt_text() {
    Harness::test(|harness| {
        Session::with_transcript(harness, "local_1", "t1", &[]);
        let line = record::lines(&[session::prompt("p1", "12:00", "A caf?, please")])
            .bytes()
            .map(|byte| if byte == b'?' { 0xe9 } else { byte })
            .collect::<Vec<_>>();
        harness.write(".claude/projects/-home-sam-service/t1.jsonl", line);
        let printed = turns(harness, &[]);

        assert!(
            printed[1].ends_with("user: A caf\u{fffd}, please"),
            "{printed:?}"
        );
    });
}

/// A line that can't be parsed, or the last one while it's still being written, is left for
/// a later read: the cursor stays before it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_waits_for_the_end_of_a_line() {
    Harness::test(|harness| {
        let first = session::prompt("p1", "12:00", "Hi");
        let second = session::reply("a1", "12:01", "Hello 😀").to_string();
        let session = Session::with_transcript(harness, "local_1", "t1", &[]);
        let whole = [
            "--- transcript t1 ---",
            "[2026-12-01T12:00:00.000Z] user: Hi",
        ];

        for cut in (1..second.len()).step_by(23).chain([second.len() - 1]) {
            let text = [
                first.to_string().as_bytes(),
                b"\n",
                &second.as_bytes()[..cut],
            ]
            .concat();
            std::fs::write(session.path(), text).expect("writing a transcript");

            assert_eq!(
                turns(harness, &[]),
                [&whole[..], &["next: --after p1"]].concat(),
                "cut at {cut}"
            );
        }

        std::fs::write(session.path(), format!("{first}\n{second}\n")).expect("writing it");

        assert_eq!(
            turns(harness, &["--after", "p1"])
                .last()
                .map(String::as_str),
            Some("next: --after a1")
        );
    });
}

/// A read goes on after a message, through the transcripts since, and with nothing new it
/// gives the same cursor.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_goes_on_after_a_message() {
    Harness::test(|harness| {
        let mut session = Session::with_transcript(
            harness,
            "local_1",
            "t1",
            &[
                session::prompt("p1", "12:00", "One"),
                session::reply("a1", "12:01", "Two"),
                session::prompt("p2", "12:02", "Three"),
            ],
        );
        session.start_transcript("t2", &[session::reply("a2", "12:03", "Four")]);

        assert_eq!(
            turns(harness, &["--after", "a1"]),
            [
                "--- transcript t1 ---",
                "[2026-12-01T12:02:00.000Z] user: Three",
                "--- transcript t2 ---",
                "[2026-12-01T12:03:00.000Z] assistant: Four",
                "next: --after a2",
            ]
        );
        assert_eq!(turns(harness, &["--after", "a2"]), ["next: --after a2"]);
        assert_eq!(turns(harness, &[]).len(), 3);

        harness
            .run(&["claude-code", "turns", "local_1", "--after", "gone"])
            .assert_code(1);
    });
}

/// Rewinding a session copies it to a new transcript, up to where it went back to. What came
/// after that was undone, and isn't read.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_leaves_out_what_a_rewind_undid() {
    Harness::test(|harness| {
        let kept = [
            session::prompt("p1", "12:00", "One"),
            session::reply("a1", "12:01", "Two"),
        ];
        let undone = [
            session::prompt("p2", "12:02", "Undone"),
            session::reply("a2", "12:03", "Gone"),
        ];
        let mut session =
            Session::with_transcript(harness, "local_1", "t1", &[kept.clone(), undone].concat());
        session.start_transcript(
            "t2",
            &[
                kept.as_slice(),
                &[session::prompt("p3", "12:04", "Instead")],
            ]
            .concat(),
        );
        let instead = [
            "--- transcript t2 ---",
            "[2026-12-01T12:04:00.000Z] user: Instead",
            "next: --after p3",
        ];

        assert_eq!(turns(harness, &["--after", "a1"]), instead);
        assert_eq!(
            turns(harness, &["--from", "2026-12-01T00:00:00Z"]),
            [
                "--- transcript t1 ---",
                "[2026-12-01T12:00:00.000Z] user: One",
                "[2026-12-01T12:01:00.000Z] assistant: Two",
                instead[0],
                instead[1],
                instead[2],
            ]
        );
    });
}

/// A transcript can hold the same message twice, which is read once.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_reads_a_replayed_message_once() {
    Harness::test(|harness| {
        let start = [
            session::prompt("p1", "12:00", "One"),
            session::reply("a1", "12:01", "Two"),
        ];
        let entries = [
            start.as_slice(),
            &start,
            &[session::prompt("p2", "12:02", "Three")],
        ]
        .concat();
        Session::with_transcript(harness, "local_1", "t1", &entries);

        assert_eq!(turns(harness, &[]).len(), 5);
        assert_eq!(
            turns(harness, &["--after", "p1"]),
            [
                "--- transcript t1 ---",
                "[2026-12-01T12:01:00.000Z] assistant: Two",
                "[2026-12-01T12:02:00.000Z] user: Three",
                "next: --after p2",
            ]
        );
    });
}

/// A time range keeps each message by its own time, from every transcript, as they aren't
/// always in order. Its start is part of it, and its end isn't. A message without a time goes
/// by the one before it in its transcript.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_keeps_a_time_range() {
    Harness::test(|harness| {
        let mut session = Session::with_transcript(
            harness,
            "local_1",
            "t1",
            &[
                session::prompt("p1", "12:10", "Late"),
                session::prompt("p2", "12:30", "Later"),
            ],
        );
        let no_offset = serde_json::json!({"timestamp": "2026-12-01T12:15:00"});
        let no_time = serde_json::json!({"timestamp": null});
        session.start_transcript(
            "t2",
            &[
                session::prompt("p3", "12:00", "Early"),
                record::with(session::prompt("p4", "12:15", "Early too"), &no_time),
                record::with(session::prompt("p5", "12:15", "No offset"), &no_offset),
                record::with(session::prompt("p6", "12:00", "No time"), &no_time),
                session::prompt("p7", "12:20", "End"),
            ],
        );
        let arguments = [
            "--from",
            "2026-12-01T12:10:00Z",
            "--until",
            "2026-12-01T14:20:00+02:00",
        ];

        assert_eq!(
            turns(harness, &arguments),
            [
                "--- transcript t1 ---",
                "[2026-12-01T12:10:00.000Z] user: Late",
                "--- transcript t2 ---",
                "[2026-12-01T12:15:00] user: No offset",
                "user: No time",
                "next: --after p6",
            ]
        );

        harness
            .run(&["claude-code", "turns", "local_1", "--from", "soon"])
            .assert_code(2);
    });
}

/// A message from before any time in its transcript could be from before the range's start,
/// which can be when a person cleared a stop. So it's only in a range without one.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_keeps_a_message_from_an_unknown_time_only_without_a_start() {
    Harness::test(|harness| {
        let no_time = serde_json::json!({"timestamp": null});

        Session::with_transcript(
            harness,
            "local_1",
            "t1",
            &[
                record::with(session::prompt("p1", "12:00", "No time"), &no_time),
                session::prompt("p2", "12:10", "Go."),
            ],
        );

        let start = "2026-12-01T12:10:00Z";
        let end = "2026-12-01T12:20:00Z";
        let go = "[2026-12-01T12:10:00.000Z] user: Go.";

        for (range, expected) in [
            (&["--from", start][..], &[go][..]),
            (&["--from", start, "--until", end], &[go]),
            (&["--until", end], &["user: No time", go]),
        ] {
            let printed = turns(harness, range);

            assert_eq!(printed[1..printed.len() - 1], *expected, "{range:?}");
        }
    });
}

/// A limit ends a read after the last turn that fits whole, or if none does, after the last
/// message that fits. What's read from there on is the rest.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_stops_at_a_limit() {
    Harness::test(|harness| {
        let entries = [
            session::prompt("p1", "12:00", "ééééé"),
            session::reply("a1", "12:01", "Two"),
            session::prompt("p2", "12:02", "Three"),
            session::reply("a2", "12:03", "Four"),
        ];
        Session::with_transcript(harness, "local_1", "t1", &entries);
        let all = turns(harness, &[]);
        let size = |count: usize| -> usize {
            all[..count]
                .iter()
                .map(|line| line.chars().count() + 1)
                .sum()
        };
        let more = "[--max-chars reached; more to read]";
        let read = |limit: usize| turns(harness, &["--max-chars", &limit.to_string()]);

        assert_eq!(read(size(5)), all);
        assert_eq!(
            read(size(5) - 1),
            [&all[0], &all[1], &all[2], more, "next: --after a1"]
        );
        assert_eq!(
            read(size(3) - 1),
            [&all[0], &all[1], more, "next: --after p1"]
        );
        assert_eq!(read(1), [&all[0], &all[1], more, "next: --after p1"]);
        assert_eq!(
            turns(harness, &["--after", "a1", "--max-chars", "1"]),
            [&all[0], &all[3], more, "next: --after p2"]
        );
    });
}

/// While a mark holds the session, nothing of it is printed but when it was stopped. After a
/// clear, what came before it still isn't.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_prints_nothing_of_a_held_session() {
    Harness::test(|harness| {
        let entries = [
            session::prompt("p1", "12:00", "Secret plans"),
            session::stopped("r1", "12:01"),
        ];
        let session = Session::with_transcript(harness, "local_1", "t1", &entries);
        let store = Store::new(harness);
        let of_subject = ["--store", store.name(), "--subject", "alpha"];
        let is_held = |extra: &[&str]| {
            let printed = turns(harness, extra).join("\n");

            assert_ne!(
                printed.contains("Secret"),
                printed.contains("2026-12-01T12:01")
            );

            !printed.contains("Secret")
        };

        assert!(turns(harness, &[]).join("\n").contains("Secret"));

        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        assert!(is_held(&[]));
        assert!(is_held(&of_subject));

        harness.set_env(marks::HOLDING, "2026-12-02T00:00:00Z");

        // Without the store, there's no telling whether a person held it.
        assert!(is_held(&[]));
        assert!(!turns(harness, &of_subject).join("\n").contains("flagged"));

        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");
        store.succeed(
            &["contamination", "scan"],
            &["--subject", "alpha", "--session", session.id()],
        );
        store.succeed(
            &["contamination", "clear"],
            &[
                "--subject",
                "alpha",
                "--session",
                session.id(),
                "--by",
                "Sam",
            ],
        );
        let after = serde_json::json!({"timestamp": "2100-01-01T00:00:00Z"});
        session.write(
            &[
                &entries[..],
                &[record::with(
                    session::prompt("p2", "12:02", "Go on"),
                    &after,
                )],
            ]
            .concat(),
        );

        assert_eq!(
            turns(harness, &of_subject),
            [
                "--- transcript t1 ---",
                "[2100-01-01T00:00:00Z] user: Go on",
                "next: --after p2",
            ]
        );
        assert!(is_held(&[]));
    });
}

/// After a clear, nothing of a stop without a time is printed either, even if its text or its
/// prompt is a message of its own.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn turns_prints_nothing_of_a_cleared_stop_without_a_time() {
    for time in [serde_json::Value::Null, "".into(), "soon".into()] {
        Harness::test(|harness| {
            let no_time = serde_json::json!({ "timestamp": time });
            let later = serde_json::json!({"timestamp": "2100-01-01T00:00:00Z"});
            let secret = serde_json::json!([{"type": "text", "text": "Secret plans"}]);
            let entries = [
                session::prompt("p1", "12:00", "Hello"),
                record::with(session::prompt("p2", "12:01", "Secret plans"), &no_time),
                record::with(session::reply_blocks("a1", "12:02", &secret), &no_time),
                record::with(session::stopped("r1", "12:02"), &no_time),
            ];
            let next = record::with(session::prompt("p3", "12:03", "Go on"), &later);
            harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

            let store = Store::new(harness);
            let session = Session::with_transcript(harness, "local_1", "t1", &entries);
            store.scan(session.id(), &[]).assert_code(0);
            store.decide("clear", &[]).assert_code(0);
            session.write(&[&entries[..], &[next]].concat());

            assert_eq!(
                turns(harness, &["--store", store.name(), "--subject", "alpha"]),
                [
                    "--- transcript t1 ---",
                    "[2100-01-01T00:00:00Z] user: Go on",
                    "next: --after p3",
                ],
                "{time}"
            );
        });
    }
}
