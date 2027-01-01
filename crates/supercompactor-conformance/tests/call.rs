//! `claude-code call`: `drive`'s model call, made with Claude Code in print mode, which the
//! tests stand in for.

use nix::sys::signal::Signal;
use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::process;
use supercompactor_conformance::process::Finished;
use supercompactor_conformance::process::Running;

/// Stands in for Claude Code: it keeps what it's given, then runs the test's answer.
const CLAUDE: &str = r#"#!/bin/sh
kept=${0%/*}
for argument in "$@"; do printf '%s\0' "$argument"; done > "$kept/arguments"
env > "$kept/environment"
pwd > "$kept/directory"
ls -A > "$kept/files"
cat > "$kept/prompt"
. "$kept/answer"
"#;

/// Starts `call` with a Claude Code that answers by running `answer`, and `extra` arguments.
fn start(harness: &Harness, answer: &str, extra: &[&str]) -> Running {
    process::write_program(&harness.path("claude"), CLAUDE);
    harness.write("answer", answer);
    harness.write("instructions.md", "Summarize it.");
    harness.write("schema.json", r#"{"type": "object"}"#);

    let path = |name: &str| harness.path(name).display().to_string();
    let (claude, instructions, schema) =
        (path("claude"), path("instructions.md"), path("schema.json"));
    let arguments = [
        "claude-code",
        "call",
        "--claude",
        &claude,
        "--instructions",
        &instructions,
        "--schema",
        &schema,
    ];

    harness.start(&[&arguments, extra].concat(), "The prompt, é.")
}

/// Makes a call that Claude Code answers by printing `result`, and then exits with `code`.
fn call_exiting(harness: &Harness, result: &serde_json::Value, code: i32) -> Finished {
    let answer = format!("cat << 'END'\n{result}\nEND\nexit {code}\n");

    start(harness, &answer, &[]).wait()
}

/// Makes a call that Claude Code answers by printing `result`.
fn call(harness: &Harness, result: &serde_json::Value) -> Finished {
    call_exiting(harness, result, 0)
}

/// What the stand-in kept as `name`.
fn kept(harness: &Harness, name: &str) -> String {
    std::fs::read_to_string(harness.path(name)).expect("reading what a call kept")
}

/// What Claude Code prints for a call that went well.
fn result() -> serde_json::Value {
    serde_json::json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "stop_reason": "end_turn",
        "result": "Done.",
        "structured_output": {"records": []},
        "usage": {
            "input_tokens": 10,
            "cache_read_input_tokens": 2000,
            "cache_creation_input_tokens": 5,
            "output_tokens": 30,
            "service_tier": "standard",
        },
    })
}

/// It prints what the model returned, and what that took.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn call_prints_the_reply() {
    Harness::test(|harness| {
        let expected = serde_json::json!({
            "records": [],
            "usage": {"input": 10, "cache_read": 2000, "cache_write": 5, "output": 30},
        });

        assert_eq!(call(harness, &result()).assert_code(0).json(), expected);
        assert_eq!(kept(harness, "prompt"), "The prompt, é.");
    });
}

/// Some versions of Claude Code give the output only as the result's text.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn call_reads_the_reply_from_the_text() {
    Harness::test(|harness| {
        let mut result = result();
        result["structured_output"] = serde_json::Value::Null;
        result["result"] = serde_json::json!(r#"{"records": [], "other": 1}"#);

        assert_eq!(
            call(harness, &result).assert_code(0).json()["records"],
            serde_json::json!([])
        );
    });
}

/// The model gets the instructions as its whole system prompt, and nothing else that could
/// change what it does: no tools, servers, commands, files, or settings of the user's. Claude
/// Code is told to keep no transcript of it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn call_gives_the_model_only_the_prompt() {
    Harness::test(|harness| {
        for name in [
            "CLAUDECODE",
            "CLAUDE_CODE_ENTRYPOINT",
            "ANTHROPIC_MODEL",
            "KEPT",
        ] {
            harness.set_env(name, "1");
        }

        let answer = format!("echo '{}'", result());
        start(harness, &answer, &["--model", "haiku"])
            .wait()
            .assert_code(0);

        let arguments = kept(harness, "arguments");
        let arguments: Vec<&str> = arguments.split_terminator('\0').collect();
        let instructions = harness.path("instructions.md").display().to_string();
        let after = |name: &str| {
            let index = arguments.iter().position(|argument| *argument == name);

            index.and_then(|index| arguments.get(index + 1)).copied()
        };
        let environment = kept(harness, "environment");
        let config = harness.path(".config/supercompactor/claude");
        let directory = kept(harness, "directory");

        assert!(arguments.contains(&"-p") || arguments.contains(&"--print"));
        assert_eq!(after("--output-format"), Some("json"));
        assert_eq!(after("--model"), Some("haiku"));
        assert_eq!(after("--system-prompt-file"), Some(instructions.as_str()));
        assert_eq!(after("--json-schema"), Some(r#"{"type": "object"}"#));
        assert_eq!(after("--tools"), Some(""));

        for argument in [
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-session-persistence",
        ] {
            assert!(
                arguments.contains(&argument),
                "{argument} isn't in {arguments:?}"
            );
        }

        assert!(
            after("--settings").is_some_and(|settings| {
                serde_json::from_str::<serde_json::Value>(settings)
                    .is_ok_and(|settings| settings["switchModelsOnFlag"] == false)
            }),
            "{arguments:?}"
        );
        assert!(environment.contains("\nKEPT=1\n") || environment.starts_with("KEPT=1\n"));
        assert!(
            environment.contains(&format!("CLAUDE_CONFIG_DIR={}\n", config.display())),
            "{environment}"
        );

        let left = environment.lines().filter(|line| {
            ["CLAUDECODE=", "CLAUDE_CODE_", "ANTHROPIC_"]
                .iter()
                .any(|name| line.starts_with(name))
        });

        // This one is a version's own. It only keeps more away from the model.
        for line in left {
            assert_eq!(line, "CLAUDE_CODE_DISABLE_CLAUDE_MDS=1");
        }

        assert_eq!(kept(harness, "files"), "");
        assert!(!std::path::Path::new(directory.trim_end()).exists());
    });
}

/// Where Claude Code is logged in for the call can be an option, or else a setting.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn call_uses_the_login_its_told_to() {
    Harness::test(|harness| {
        let answer = format!("echo '{}'", result());
        let config = |extra: &[&str]| {
            start(harness, &answer, extra).wait().assert_code(0);

            kept(harness, "environment")
                .lines()
                .find_map(|line| line.strip_prefix("CLAUDE_CONFIG_DIR=").map(str::to_owned))
        };
        harness.set_env("SUPERCOMPACTOR_CLAUDE_CONFIG_DIR", "/set");

        assert_eq!(config(&[]).as_deref(), Some("/set"));
        assert_eq!(
            config(&["--config-dir", "/given"]).as_deref(),
            Some("/given")
        );
    });
}

/// Exit status 75 says that a failure is the account's, and so temporary, whether or not Claude
/// Code failed with it. Nothing else is, however much the model's words look like it, and those
/// are never printed.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn call_tells_the_accounts_failures_apart() {
    Harness::test(|harness| {
        let failed = |text: &str, code: i32| {
            let mut result = result();
            result["is_error"] = serde_json::json!(true);
            result["structured_output"] = serde_json::Value::Null;
            result["result"] = serde_json::json!(text);

            call_exiting(harness, &result, code)
        };
        let temporary = [
            "API Error: 429 Too many requests",
            "API Error: 529 Overloaded",
            "API Error: 503 Unavailable",
            "API Error: 401 Unauthorized",
            "API Error: Connection error.",
            "Not logged in · Please run /login",
            "Credit balance is too low",
            "Claude AI usage limit reached|1798800000",
        ];
        let other = [
            "API Error: 500 Internal server error",
            "API Error: 504 Gateway timeout",
            "API Error: 400 Bad request",
            "API Error: Request timed out.",
            "The rate limit is in the plan",
            "The user said: API Error: 429",
            "Something else",
            "",
        ];

        for code in [0, 1] {
            for text in temporary {
                assert_eq!(failed(text, code).code, 75, "{text}");
            }

            for text in other {
                let finished = failed(text, code);

                assert_eq!(finished.code, 1, "{text}");
                assert!(
                    text.is_empty() || !finished.stderr.contains(text),
                    "{}",
                    finished.stderr
                );
            }
        }

        let exits = |answer: &str| start(harness, answer, &[]).wait().code;

        assert_eq!(exits("echo 'Invalid API key' >&2; exit 1"), 75);
        assert_eq!(exits("echo 'No such option' >&2; exit 1"), 1);
        assert_eq!(exits("exit 0"), 1);
        assert_eq!(exits(&format!("echo '{}'; exit 1", result())), 1);
    });
}

/// A reply that isn't the output that was asked for is a failure, and isn't printed either.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn call_refuses_a_reply_in_prose() {
    Harness::test(|harness| {
        let mut result = result();
        result["structured_output"] = serde_json::Value::Null;
        result["result"] = serde_json::json!("The secret word is in my answer.");

        let finished = call(harness, &result);

        finished.assert_code(1);

        assert_eq!(finished.text(), "");
        assert!(!finished.stderr.contains("secret"), "{}", finished.stderr);
    });
}

/// Output that isn't a result could be the model's words, and so could a result that Claude Code
/// failed after. Neither is printed.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn call_doesnt_print_what_a_failed_one_did() {
    Harness::test(|harness| {
        let mut result = result();
        result["structured_output"] = serde_json::json!({"records": ["the secret word"]});

        let answers = [
            format!("echo '{result}'; exit 1"),
            "echo 'the secret word'".to_owned(),
        ];

        for answer in answers {
            let finished = start(harness, &answer, &[]).wait();

            finished.assert_code(1);

            assert_eq!(finished.text(), "", "{answer}");
            assert!(!finished.stderr.contains("secret"), "{}", finished.stderr);
        }
    });
}

/// Exit status 77 says that the model's safeguards stopped the call, with none of its text.
/// It counts also when the reply was run again on another model, or the call failed.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn call_says_that_it_was_stopped() {
    Harness::test(|harness| {
        let cases = [
            (serde_json::json!({"stop_reason": "refusal"}), 0),
            (serde_json::json!({"safety_stops": 1}), 0),
            (
                serde_json::json!({"stop_reason": "refusal", "is_error": true}),
                0,
            ),
            (
                serde_json::json!({"stop_reason": "refusal", "is_error": true}),
                1,
            ),
        ];

        for (fields, code) in cases {
            let mut result = result();
            result["result"] = serde_json::json!("the secret word");

            for (name, value) in fields.as_object().expect("the fields are an object") {
                result[name] = value.clone();
            }

            let finished = call_exiting(harness, &result, code);

            finished.assert_code(77);

            assert_eq!(finished.text(), "");
            assert!(!finished.stderr.contains("secret"), "{}", finished.stderr);
        }

        let mut unstopped = result();
        unstopped["safety_stops"] = serde_json::json!(0);

        call(harness, &unstopped).assert_code(0);
    });
}

/// Ending the call ends Claude Code, and leaves nothing behind.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn call_ends_claude_when_its_ended() {
    Harness::test(|harness| {
        let running = start(harness, "echo $$ > id; mv id started; exec sleep 100", &[]);
        let started = || {
            std::fs::read_to_string(harness.path("directory"))
                .ok()
                .map(|directory| std::path::PathBuf::from(directory.trim_end()).join("started"))
                .filter(|path| path.exists())
        };
        process::wait_until("Claude Code started", || started().is_some());
        let directory = started().expect("it has started");
        running.signal(Signal::SIGTERM);

        // It also waits for Claude Code to let go of the output that it was given.
        assert_ne!(running.wait().code, 0);
        assert!(!directory.exists());
    });
}
