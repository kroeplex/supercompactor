//! What a session's latest turn left open, as `status` tells it: the step of its task list
//! that was in progress, and what may wake the session to go on with it.

use std::collections::BTreeMap;

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::record;
use supercompactor_conformance::secrets;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;
use supercompactor_conformance::state::States;
use supercompactor_conformance::store::Store;

/// The desktop app's tool for its task list.
const PLAN: &str = "mcp__ccd_turn__update_plan";

/// What the tool that resumes a subagent gives.
const RESUMED: &str = r#"{"success":true,"message":"Resuming agent b1","resumedAgentId":"b1"}"#;

/// A call of the tool `name` in the middle of a turn, with what it gave.
fn call(id: &str, name: &str, input: &serde_json::Value, result: &str) -> Vec<serde_json::Value> {
    vec![
        session::tool_call(id, "12:10", &format!("{id}-call"), name, input),
        session::tool_result(
            &format!("{id}-result"),
            "12:11",
            &format!("{id}-call"),
            &serde_json::json!([{"type": "text", "text": result}]),
        ),
    ]
}

/// An accepted change of the task list.
fn plan(id: &str, input: &serde_json::Value) -> Vec<serde_json::Value> {
    call(id, PLAN, input, "Plan updated.")
}

/// A task list of three steps, the first in progress.
fn first_plan() -> Vec<serde_json::Value> {
    plan(
        "plan",
        &serde_json::json!({"items": [
            {"content": "Read the code", "status": "in_progress"},
            {"content": "Fix it", "status": "pending"},
            {"content": "Test it", "status": "pending"},
        ]}),
    )
}

/// The end of a turn.
fn end(id: &str) -> Vec<serde_json::Value> {
    vec![session::reply(id, "12:20", "Done for now.")]
}

/// What tells a session that its background task `b1` is done.
fn notification() -> &'static str {
    "<task-notification>\n<task-id>b1</task-id>\n<status>completed</status>\n</task-notification>"
}

/// A prompt that arrives on a schedule, with each of `fields` set.
fn scheduled(text: &str, fields: &serde_json::Value) -> Vec<serde_json::Value> {
    let origin = serde_json::json!({"turnOrigin": "scheduled", "isMeta": true});

    vec![record::with(
        record::with(session::prompt("tick", "12:30", text), &origin),
        fields,
    )]
}

/// What the open work of a session looks like: the step, or null, and what it waits on.
fn work(step: Option<&str>, waits_on: &[&str]) -> serde_json::Value {
    serde_json::json!({"open_step": step, "waits_on": waits_on})
}

/// Checks what `status` says each case's session left open, by the case's name. A session
/// starts with a prompt, then has the case's entries.
#[track_caller]
fn check(cases: &[(&str, Vec<Vec<serde_json::Value>>, serde_json::Value)]) {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let states = States::new(harness);

        for (name, entries, _) in cases {
            let session = format!("local_{name}");
            let start = vec![session::prompt("start", "12:00", "Go")];
            states.add_driven(name, &session);
            Session::new(
                harness,
                &session,
                &[vec![start], entries.clone()].concat().concat(),
            );
        }

        let statuses = states.status(&store, &[]);
        let actual: BTreeMap<&str, serde_json::Value> = statuses
            .iter()
            .map(|status| {
                let name = status["subject"].as_str().expect("a subject is text");
                let work = serde_json::json!({
                    "open_step": status["open_step"],
                    "waits_on": status["waits_on"],
                });

                (name, work)
            })
            .collect();
        let expected: BTreeMap<&str, serde_json::Value> = cases
            .iter()
            .map(|(name, _, work)| (*name, work.clone()))
            .collect();

        assert_eq!(actual, expected);
    });
}

/// The step in progress when the turn ended, after each accepted change of the list.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_takes_the_open_step_from_the_task_list() {
    let advance = |id: &str| plan(id, &serde_json::json!({"advance": true}));
    let refused = vec![record::with(
        session::tool_result("no", "12:12", "other", &serde_json::json!("Refused.")),
        &serde_json::json!({"message": {"role": "user", "content": [{
            "type": "tool_result",
            "tool_use_id": "other",
            "content": "Refused.",
            "is_error": true,
        }]}}),
    )];
    let other = serde_json::json!({"items": [{"content": "Another", "status": "in_progress"}]});

    check(&[
        ("no-list", vec![end("e1")], work(None, &[])),
        (
            "list",
            vec![first_plan(), end("e1")],
            work(Some("Read the code"), &[]),
        ),
        (
            "advanced",
            vec![first_plan(), advance("n1"), end("e1")],
            work(Some("Fix it"), &[]),
        ),
        (
            "done",
            vec![
                first_plan(),
                plan("n1", &serde_json::json!({"done": [1]})),
                end("e1"),
            ],
            work(None, &[]),
        ),
        (
            "done-and-start",
            vec![
                first_plan(),
                plan("n1", &serde_json::json!({"done": [1, 2], "start": 3})),
                end("e1"),
            ],
            work(Some("Test it"), &[]),
        ),
        (
            "two-in-progress",
            vec![
                first_plan(),
                plan("n1", &serde_json::json!({"start": 3})),
                end("e1"),
            ],
            work(Some("Test it"), &[]),
        ),
        (
            "all-done",
            vec![
                first_plan(),
                advance("n1"),
                advance("n2"),
                advance("n3"),
                end("e1"),
            ],
            work(None, &[]),
        ),
        (
            "refused",
            vec![
                first_plan(),
                vec![session::tool_call("n1", "12:12", "other", PLAN, &other)],
                refused,
                end("e1"),
            ],
            work(Some("Read the code"), &[]),
        ),
        (
            "a-subagents",
            vec![
                first_plan(),
                plan("n1", &other)
                    .into_iter()
                    .map(session::of_subagent)
                    .collect(),
                end("e1"),
            ],
            work(Some("Read the code"), &[]),
        ),
    ]);
}

/// A turn that ended by wrapping up left nothing open, until the list changes again.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_has_no_open_step_after_wrapping_up() {
    let wrap_up = call(
        "w1",
        "mcp__ccd_turn__wrap_up",
        &serde_json::json!({"recap": "Read it."}),
        "Done.",
    );
    let more = vec![session::prompt("more", "12:30", "More?")];
    let wrapped = vec![first_plan(), wrap_up, end("e1")];

    check(&[
        ("wrapped", wrapped.clone(), work(None, &[])),
        (
            "next-turn",
            [wrapped.clone(), vec![more.clone(), end("e2")]].concat(),
            work(None, &[]),
        ),
        (
            "list-changed",
            [
                wrapped,
                vec![
                    more,
                    plan("n1", &serde_json::json!({"advance": true})),
                    end("e2"),
                ],
            ]
            .concat(),
            work(Some("Fix it"), &[]),
        ),
    ]);
}

/// There's no open step while a turn is running. One can end by a reply, an API error or an
/// interrupt, and a command that only the app handles starts none.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_has_an_open_step_once_the_turn_ends() {
    let open = || work(Some("Read the code"), &[]);
    let case = |tail: serde_json::Value| vec![first_plan(), end("e1"), vec![tail]];
    let of_subagent = session::of_subagent(session::prompt("x1", "12:30", "Look"));

    check(&[
        (
            "prompted",
            case(session::prompt("x1", "12:30", "And this?")),
            work(None, &[]),
        ),
        (
            "calling",
            case(session::tool_call(
                "x1",
                "12:30",
                "x",
                "Read",
                &serde_json::json!({"file_path": "x"}),
            )),
            work(None, &[]),
        ),
        (
            "api-error",
            vec![first_plan(), vec![session::failed("x1", "12:30")]],
            open(),
        ),
        (
            "interrupted",
            case(session::prompt(
                "x1",
                "12:30",
                "[Request interrupted by user]",
            )),
            open(),
        ),
        (
            "interrupted-call",
            case(session::prompt(
                "x1",
                "12:30",
                "[Request interrupted by user for tool use]",
            )),
            open(),
        ),
        (
            "local-command",
            case(session::prompt(
                "x1",
                "12:30",
                "<command-name>/compact</command-name>",
            )),
            open(),
        ),
        (
            "local-commands-output",
            case(session::prompt(
                "x1",
                "12:30",
                "<local-command-stdout>Compacted</local-command-stdout>",
            )),
            open(),
        ),
        ("a-subagents", case(of_subagent), open()),
    ]);
}

/// A background task is waited on until the session hears that it's done, or stops it. A
/// call that ran in the foreground isn't, whatever its output says.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_waits_on_background_tasks() {
    let make = serde_json::json!({"command": "make\n  test", "run_in_background": true});
    let started = "Command running in background with ID: b1. Output is being written to: x";
    let task = || call("t1", "Bash", &make, started);
    let second = || {
        let input = serde_json::json!({"command": "make docs", "run_in_background": true});

        call("t2", "Bash", &input, &started.replace("b1", "b2"))
    };
    let both = [notification(), &notification().replace("b1", "b2")].join("\n");
    let quoted = format!("What does this mean?\n{}", notification());
    let bash = |result: &str| vec![call("t1", "Bash", &make, result), end("e1")];
    let agent = serde_json::json!({"description": "Review the PR", "prompt": "Review it."});
    let launched = "Async agent launched successfully.\nagentId: b1 (internal ID)";
    let waits = || work(None, &["Bash: make test"]);

    check(&[
        ("started", bash(started), waits()),
        (
            "timed-out",
            bash(
                "Command did not complete within its 120s timeout and was moved to the \
                 background (ID: b1). Output is being written to: x",
            ),
            waits(),
        ),
        (
            "moved",
            bash("Command was moved to the background (ID: b1) after running for 30s."),
            waits(),
        ),
        (
            "moved-by-the-user",
            bash("Command was manually backgrounded by user with ID: b1. Output is at x"),
            waits(),
        ),
        ("foreground", bash("All green"), work(None, &[])),
        ("quoting-a-resume", bash(RESUMED), work(None, &[])),
        (
            "quoting-one",
            bash(&format!("The log says:\n{started}")),
            work(None, &[]),
        ),
        (
            "subagent",
            vec![call("t1", "Agent", &agent, launched), end("e1")],
            work(None, &["Agent: Review the PR"]),
        ),
        (
            "subagent-by-its-older-tool",
            vec![call("t1", "Task", &agent, launched), end("e1")],
            work(None, &["Task: Review the PR"]),
        ),
        (
            "a-subagents-own",
            vec![
                task().into_iter().map(session::of_subagent).collect(),
                end("e1"),
            ],
            work(None, &[]),
        ),
        (
            "two",
            vec![task(), second(), end("e1")],
            work(None, &["Bash: make test", "Bash: make docs"]),
        ),
        (
            "two-one-notified",
            vec![
                task(),
                second(),
                vec![session::prompt("n1", "12:15", notification())],
                end("e1"),
            ],
            work(None, &["Bash: make docs"]),
        ),
        (
            "two-notified-at-once",
            vec![
                task(),
                second(),
                vec![session::prompt("n1", "12:15", &both)],
                end("e1"),
            ],
            work(None, &[]),
        ),
        (
            "a-person-quoting-a-notification",
            vec![
                task(),
                vec![session::prompt("n1", "12:15", &quoted)],
                end("e1"),
            ],
            waits(),
        ),
        (
            "notified",
            vec![
                task(),
                vec![session::prompt("n1", "12:15", notification())],
                end("e1"),
            ],
            work(None, &[]),
        ),
        (
            "notified-mid-turn",
            vec![
                task(),
                vec![session::queued(
                    "n1",
                    "12:15",
                    notification(),
                    &serde_json::json!({}),
                )],
                end("e1"),
            ],
            work(None, &[]),
        ),
        (
            "stopped",
            vec![
                task(),
                call(
                    "n1",
                    "TaskStop",
                    &serde_json::json!({"task_id": "b1"}),
                    "Stopped.",
                ),
                end("e1"),
            ],
            work(None, &[]),
        ),
        (
            "another-stopped",
            vec![
                task(),
                call(
                    "n1",
                    "TaskStop",
                    &serde_json::json!({"task_id": "b2"}),
                    "Stopped.",
                ),
                end("e1"),
            ],
            waits(),
        ),
        (
            "replayed",
            vec![
                task(),
                vec![session::prompt("n1", "12:15", notification())],
                task(),
                end("e1"),
            ],
            work(None, &[]),
        ),
    ]);
}

/// A message to a subagent that had finished starts it again, under its own name if the
/// session started it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_waits_on_a_resumed_subagent_again() {
    let agent = serde_json::json!({"description": "Build it", "prompt": "Build it."});
    let launch = |result: &str| call("t1", "Agent", &agent, result);
    let message = serde_json::json!({"to": "b1", "summary": "Go on"});
    let resume = |result: &str| call("m1", "SendMessage", &message, result);
    let done = |id: &str| vec![session::prompt(id, "12:15", notification())];
    let background = "Async agent launched successfully.\nagentId: b1 (internal ID)";

    check(&[
        (
            "resumed",
            vec![launch(background), done("n1"), resume(RESUMED), end("e1")],
            work(None, &["Agent: Build it"]),
        ),
        (
            "finished-again",
            vec![
                launch(background),
                done("n1"),
                resume(RESUMED),
                done("n2"),
                end("e1"),
            ],
            work(None, &[]),
        ),
        (
            "ran-in-the-foreground",
            vec![
                launch("Built it, as agentId: z9 asked.\nagentId: b1 (to go on with it)"),
                resume(RESUMED),
                end("e1"),
            ],
            work(None, &["Agent: Build it"]),
        ),
        (
            "unknown",
            vec![resume(RESUMED), end("e1")],
            work(None, &["SendMessage: Go on"]),
        ),
        (
            "only-a-message",
            vec![
                resume(r#"{"success":true,"message":"Message sent."}"#),
                end("e1"),
            ],
            work(None, &[]),
        ),
    ]);
}

/// A scheduled prompt is waited on until its last run: its one run, or for a recurring one,
/// the first after it expires.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_waits_on_scheduled_prompts() {
    let input = serde_json::json!({"cron": "7 * * * *", "prompt": "Check CI"});
    let once = || {
        let result = "Scheduled one-shot task c1a2 (7 * * * *). It will fire once.";

        call("s1", "CronCreate", &input, result)
    };
    let hourly = || {
        let result = "Scheduled recurring job c1a2 (Every hour at :07). Session-only. \
                      Auto-expires after 30 days. Use CronDelete to cancel sooner.";

        call("s1", "CronCreate", &input, result)
    };
    let waits = || work(None, &["CronCreate: 7 * * * *"]);
    let expired = serde_json::json!({"timestamp": "2026-12-31T12:12:00.000Z"});
    let delete = |id: &str| {
        call(
            "d1",
            "CronDelete",
            &serde_json::json!({"id": id}),
            "Cancelled.",
        )
    };
    let carried = |id: &str| {
        let attachment = serde_json::json!({
            "type": "session_cron_carry",
            "tasks": [{"id": id, "recurring": true}],
        });

        vec![session::entry(
            "attachment",
            "k1",
            "12:30",
            &serde_json::json!({"attachment": attachment}),
        )]
    };
    let person = vec![session::prompt("h1", "12:30", "Check CI")];
    let finished = vec![session::prompt(
        "n1",
        "12:30",
        &notification().replace("completed", "Check CI"),
    )];

    check(&[
        ("once", vec![once(), end("e1")], waits()),
        (
            "once-fired",
            vec![
                once(),
                scheduled("Check CI", &serde_json::json!({})),
                end("e1"),
            ],
            work(None, &[]),
        ),
        (
            "once-fired-with-another",
            vec![
                once(),
                scheduled("Sweep\nCheck CI", &serde_json::json!({})),
                end("e1"),
            ],
            work(None, &[]),
        ),
        ("a-person-said-it", vec![once(), person, end("e1")], waits()),
        (
            "a-notification-said-it",
            vec![once(), finished, end("e1")],
            waits(),
        ),
        ("hourly", vec![hourly(), end("e1")], waits()),
        (
            "hourly-fired",
            vec![
                hourly(),
                scheduled("Check CI", &serde_json::json!({})),
                end("e1"),
            ],
            waits(),
        ),
        (
            "hourly-expired",
            vec![hourly(), scheduled("Check CI", &expired), end("e1")],
            work(None, &[]),
        ),
        (
            "deleted",
            vec![hourly(), delete("c1a2"), end("e1")],
            work(None, &[]),
        ),
        (
            "another-deleted",
            vec![hourly(), delete("ffff"), end("e1")],
            waits(),
        ),
        (
            "kept-by-a-compaction",
            vec![hourly(), carried("c1a2"), end("e1")],
            waits(),
        ),
        (
            "dropped-by-a-compaction",
            vec![hourly(), carried("ffff"), end("e1")],
            work(None, &[]),
        ),
        (
            "failed",
            vec![
                call("s1", "CronCreate", &input, "Invalid cron expression."),
                end("e1"),
            ],
            work(None, &[]),
        ),
    ]);
}

/// A scheduled slash command arrives as the app rewrites it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_knows_a_scheduled_command_by_its_words() {
    let input = serde_json::json!({"cron": "7 * * * *", "prompt": "/loop 4m tick"});
    let result = "Scheduled one-shot task c1a2 (7 * * * *). It will fire once.";
    let arrives = |name: &str| {
        let text = format!(
            "<command-message>loop</command-message>\n<command-name>/{name}</command-name>\n\
             <command-args>4m tick</command-args>"
        );

        scheduled(&text, &serde_json::json!({}))
    };

    check(&[
        (
            "same",
            vec![
                call("s1", "CronCreate", &input, result),
                arrives("loop"),
                end("e1"),
            ],
            work(None, &[]),
        ),
        (
            "another",
            vec![
                call("s1", "CronCreate", &input, result),
                arrives("sweep"),
                end("e1"),
            ],
            work(None, &["CronCreate: 7 * * * *"]),
        ),
    ]);
}

/// A task can start in one transcript and end in the next, which can also start with a copy
/// of the one before it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_reads_open_work_across_transcripts() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let states = States::new(harness);
        let make = serde_json::json!({"command": "make", "run_in_background": true});
        let first = [
            vec![session::prompt("start", "12:00", "Go")],
            first_plan(),
            call(
                "t1",
                "Bash",
                &make,
                "Command running in background with ID: b1.",
            ),
            end("e1"),
        ]
        .concat();
        let mut session = Session::new(harness, "local_1", &first);
        states.add_driven("alpha", session.id());
        let left = || {
            let status = states.status(&store, &[]).remove(0);

            (status["open_step"].clone(), status["waits_on"].clone())
        };

        assert_eq!(
            left(),
            (
                serde_json::json!("Read the code"),
                serde_json::json!(["Bash: make"])
            )
        );

        session.start_transcript("second", &end("e2"));

        assert_eq!(
            left(),
            (
                serde_json::json!("Read the code"),
                serde_json::json!(["Bash: make"])
            )
        );

        let notified = vec![session::prompt("n1", "12:30", notification())];
        session.write(&[notified, first, end("e2")].concat());

        assert_eq!(
            left(),
            (serde_json::json!("Read the code"), serde_json::json!([]))
        );

        // The turn that it goes on with hasn't ended.
        session.start_transcript("third", &[session::prompt("p3", "12:40", "Go on")]);

        assert_eq!(left(), (serde_json::Value::Null, serde_json::json!([])));
    });
}

/// A task goes on running when a rewind undoes the part that started it. What was undone counts
/// for the task list too.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_reads_open_work_of_an_undone_part() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let states = States::new(harness);
        let make = serde_json::json!({"command": "make", "run_in_background": true});
        let started = "Command running in background with ID: b1.";
        let start = vec![session::prompt("start", "12:00", "Go")];
        let undone = [first_plan(), call("t1", "Bash", &make, started), end("e1")].concat();
        let mut session = Session::new(harness, "local_1", &[start.clone(), undone].concat());
        session.start_transcript("second", &[start, end("e2")].concat());
        states.add_driven("alpha", session.id());
        let status = states.status(&store, &[]).remove(0);

        assert_eq!(status["open_step"], "Read the code");
        assert_eq!(status["waits_on"], serde_json::json!(["Bash: make"]));
    });
}

/// What's shown of a command has its keys blanked, and is cut.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn status_blanks_and_cuts_open_work() {
    let (kind, key) = secrets::samples().swap_remove(0);
    let blanked = format!("[redacted {kind}]");
    let started = "Command running in background with ID: b1.";
    let run = |command: &str| {
        let input = serde_json::json!({"command": command, "run_in_background": true});

        vec![call("t1", "Bash", &input, started), end("e1")]
    };

    check(&[
        (
            "key",
            run(&format!("curl -H {key} x")),
            work(None, &[&format!("Bash: curl -H [redacted {kind}] x")]),
        ),
        (
            "key-at-the-cut",
            run(&format!("{} {key}", "x".repeat(199 - blanked.len()))),
            work(
                None,
                &[&format!(
                    "Bash: {} {blanked}",
                    "x".repeat(199 - blanked.len())
                )],
            ),
        ),
        (
            "long",
            run(&"é".repeat(300)),
            work(None, &[&format!("Bash: {}… [100 more]", "é".repeat(200))]),
        ),
    ]);
}
