//! `claude-code stops`: a session's stopped replies, by the turns they fell in.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::record;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;

/// What `stops` prints of `local_1`, with `extra` arguments.
#[track_caller]
fn stops(harness: &Harness, extra: &[&str]) -> serde_json::Value {
    let arguments = [&["claude-code", "stops", "local_1"], extra].concat();

    harness.succeed(&arguments).json()
}

/// The turns that `stops` prints of a session whose one transcript holds `entries`: each
/// one's stops, and whether the model replied in it.
#[track_caller]
fn split(entries: &[serde_json::Value]) -> Vec<(serde_json::Value, bool)> {
    let mut turns = Vec::new();

    Harness::test(|harness| {
        Session::new(harness, "local_1", entries);
        turns = stops(harness, &[])["turns"]
            .as_array()
            .expect("the turns are an array")
            .iter()
            .map(|turn| {
                let replied = turn["replied"].as_bool().expect("replied is true or false");

                (turn["stops"].clone(), replied)
            })
            .collect();
    });

    turns
}

/// A turn as `stops` prints it.
fn turn(stops: &[&str], replied: bool, ended: bool) -> serde_json::Value {
    serde_json::json!({"stops": stops, "replied": replied, "ended": ended})
}

/// A turn is what a prompt started, up to the next one.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn stops_lists_each_turn() {
    Harness::test(|harness| {
        let entries = [
            session::prompt("p1", "12:00", "One"),
            session::reply("a1", "12:01", "Done"),
            session::prompt("p2", "12:02", "Two"),
            session::stopped("r1", "12:03"),
            session::rerun("r2", "12:04"),
            session::prompt("p3", "12:05", "Three"),
        ];
        let session = Session::new(harness, "local_1", &entries);
        session.write_subagent("agent-1", &[session::stopped("r3", "12:06")]);
        let delegated = serde_json::json!([{
            "message": "r3",
            "time": session::at("12:06"),
            "transcript": "agent-1",
        }]);

        assert_eq!(
            stops(harness, &[]),
            serde_json::json!({
                "turns": [
                    turn(&[], true, true),
                    turn(&["r1", "r2"], true, true),
                    turn(&[], false, false),
                ],
                "delegated": delegated,
            })
        );
        assert_eq!(
            stops(harness, &["--last", "1"]),
            serde_json::json!({"turns": [turn(&[], false, false)], "delegated": delegated})
        );

        harness
            .run(&["claude-code", "stops", "local_1", "--last", "0"])
            .assert_code(2);
    });
}

/// A prompt that lands in a running turn is part of it, as is what a tool gave, a
/// compaction's summary, and what the harness adds.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn stops_starts_a_turn_only_at_a_prompt() {
    let reminder = "<system-reminder>Be brief.</system-reminder>";
    let entries = [
        session::prompt("p1", "12:00", "One"),
        session::tool_call(
            "a1",
            "12:01",
            "c1",
            "Bash",
            &serde_json::json!({"command": "make"}),
        ),
        session::tool_result("u1", "12:02", "c1", &serde_json::json!("All green")),
        session::queued("q1", "12:03", "And this", &serde_json::json!({})),
        record::with(
            session::prompt("p2", "12:04", "So far"),
            &serde_json::json!({"isCompactSummary": true}),
        ),
        record::with(
            session::prompt("p3", "12:05", "A skill's text"),
            &serde_json::json!({"isMeta": true}),
        ),
        session::of_subagent(session::prompt("p4", "12:06", "To a subagent")),
        session::prompt("p5", "12:07", reminder),
        session::stopped("r1", "12:08"),
        record::with(
            session::prompt("p6", "12:09", "Tick"),
            &serde_json::json!({"turnOrigin": "scheduled"}),
        ),
        session::prompt("p7", "12:10", "Seven"),
        session::of_subagent(session::reply("a2", "12:11", "A subagent's")),
    ];

    assert_eq!(
        split(&entries),
        [
            (serde_json::json!(["r1"]), true),
            (serde_json::json!([]), false),
            (serde_json::json!([]), false)
        ]
    );
}

/// A prompt starts a turn whoever it's from, and whatever it's made of.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn stops_starts_a_turn_at_any_prompt() {
    let from = |id: &str, kind: &str| {
        let origin = serde_json::json!({"origin": {"kind": kind}});

        record::with(session::prompt(id, "12:01", "Go on"), &origin)
    };
    let blocks = serde_json::json!([
        {"type": "image", "source": {"type": "base64", "data": "AAAA"}},
        {"type": "text", "text": "What's this?"},
    ]);
    let with_picture = session::entry(
        "user",
        "p4",
        "12:03",
        &serde_json::json!({"message": {"role": "user", "content": blocks}}),
    );
    let entries = [
        session::prompt("p1", "12:00", "One"),
        from("p2", "peer"),
        from("p3", "task-notification"),
        with_picture,
    ];

    assert_eq!(split(&entries).len(), 4);
}

/// What comes before the first prompt is a turn only if the model replied in it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn stops_counts_a_reply_without_a_prompt() {
    let prompted = [session::prompt("p1", "12:02", "One")];
    let first = [(serde_json::json!([]), false)];

    let summary = record::with(
        session::prompt("p0", "12:00", "So far"),
        &serde_json::json!({"isCompactSummary": true}),
    );

    assert_eq!(split(&prompted), first);
    assert_eq!(split(&[&[summary], &prompted[..]].concat()), first);
    assert_eq!(
        split(&[&[session::reply("a1", "12:01", "Hello")], &prompted[..]].concat()),
        [
            (serde_json::json!([]), true),
            (serde_json::json!([]), false)
        ]
    );
    assert_eq!(split(&[]), []);
}

/// No stop is lost for where in its transcript it is: before any prompt, or in a subagent's part.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn stops_lists_a_stop_anywhere() {
    let entries = [
        session::rerun("r1", "12:00"),
        session::prompt("p1", "12:01", "One"),
        session::of_subagent(session::stopped("r2", "12:02")),
    ];

    assert_eq!(
        split(&entries),
        [
            (serde_json::json!(["r1"]), true),
            (serde_json::json!(["r2"]), true)
        ]
    );
}

/// A session goes on in a new transcript, and what was stopped before still counts.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn stops_goes_through_every_transcript() {
    Harness::test(|harness| {
        let entries = [
            session::prompt("p1", "12:00", "One"),
            session::stopped("r1", "12:01"),
        ];
        let mut session = Session::new(harness, "local_1", &entries);
        session.write_subagent("workflows/w1/agent-1", &[session::stopped("r2", "12:02")]);
        session.start_transcript("second", &[session::prompt("p2", "12:04", "Two")]);

        assert_eq!(
            stops(harness, &[]),
            serde_json::json!({
                "turns": [turn(&["r1"], true, true), turn(&[], false, false)],
                "delegated": [{
                    "message": "r2",
                    "time": session::at("12:02"),
                    "transcript": "agent-1",
                }],
            })
        );
    });
}

/// Unless it's told how many, it gives the last 100 turns.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn stops_lists_a_hundred_turns() {
    let entries: Vec<serde_json::Value> = (0..101)
        .map(|i| session::prompt(&format!("p{i}"), "12:00", "Again"))
        .collect();

    assert_eq!(split(&entries).len(), 100);
}

/// A stop counts as a reply even if only the note that it was run again is left of it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn stops_counts_a_stop_as_a_reply() {
    let entries = [
        session::prompt("p1", "12:00", "One"),
        session::rerun("r1", "12:01"),
    ];

    assert_eq!(split(&entries), [(serde_json::json!(["r1"]), true)]);
}

/// What a rewind undid isn't in the live context, and a message that's there twice counts
/// once.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn stops_lists_the_live_context_only() {
    Harness::test(|harness| {
        let kept = [
            session::prompt("p1", "12:00", "One"),
            session::stopped("r1", "12:01"),
        ];
        let undone = [
            session::prompt("p2", "12:02", "Two"),
            session::stopped("r2", "12:03"),
        ];
        let mut session = Session::new(harness, "local_1", &[kept.clone(), undone].concat());
        session.start_transcript("second", &[kept.as_slice(), &kept].concat());

        assert_eq!(
            stops(harness, &[]),
            serde_json::json!({
                "turns": [{"stops": ["r1"], "replied": true, "ended": false}],
                "delegated": [],
            })
        );
    });
}
