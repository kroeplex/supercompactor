//! A model call with Claude Code in print mode: one prompt, no tools, and an answer as
//! JSON.
//!
//! It runs under a config directory of its own, so that none of the user's instructions,
//! settings, skills or connectors reach it, and in an empty directory.

use std::borrow::Cow;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::LazyLock;

use regex::Regex;

use crate::environment::Environment;
use crate::environment::NoHome;
use crate::files::Unreadable;
use crate::json::Builder;
use crate::json::Json;
use crate::json::Object;
use crate::json::Value;
use crate::process;
use crate::process::Ends;
use crate::process::RunError;

/// The variable that says where the calls' config directory is.
const CONFIG: &str = "SUPERCOMPACTOR_CLAUDE_CONFIG_DIR";

/// Settings over those of the config directory. A reply that the model's safeguards stop
/// isn't run again on another model.
const SETTINGS: &str = r#"{"switchModelsOnFlag": false}"#;

/// What the names of variables start with that a call doesn't get: those of Claude Code and
/// the API, and others that change what a call answers or costs. With those of a Claude Code
/// session, or the user's own for theirs, it would depend on where `drive` was started.
const DROPPED: [&str; 6] = [
    "ANTHROPIC_",
    "CLAUDE",
    "DEBUG",
    "DISABLE_PROMPT_CACHING",
    "MAX_STRUCTURED_OUTPUT_RETRIES",
    "MAX_THINKING_TOKENS",
];

/// How an error of Claude Code's own starts, on any of its lines, if it's the account's or
/// the service's, or if a connection was dropped. All of these pass. Anything else may not.
static PASSING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^\s*(?:API Error: (?:401|403|429|502|503|529)\b",
        r"|API Error: (?:Connection error",
        r"|.*\b(?:ECONNRESET|ECONNREFUSED|ENOTFOUND|EAI_AGAIN|socket hang up)\b)",
        r"|Not logged in|Invalid API key|Credit balance is too low",
        r"|Claude AI usage limit reached|OAuth token (?:has expired|revoked))",
    ))
    .unwrap()
});

/// Where the calls' config directory is by default.
pub fn config_directory(environment: &Environment) -> Result<PathBuf, NoHome> {
    match environment.path(CONFIG) {
        Some(directory) => Ok(directory),
        None => Ok(environment.settings()?.join("supercompactor/claude")),
    }
}

/// Why a call gave no answer. None of these has what the model said.
#[derive(Debug, thiserror::Error)]
pub enum CallError {
    #[error("the model's safeguards stopped the call")]
    Stopped,

    /// The account or the service failed, or a connection was dropped, so it can be tried
    /// again.
    #[error("{0}")]
    Passing(String),

    /// Anything else. It can have the end of what was written to stderr, without keys.
    #[error("{0}")]
    Failed(String),

    #[error("stopped by a signal")]
    Ended,

    #[error(transparent)]
    Unreadable(#[from] Unreadable),

    #[error("{doing}")]
    Io {
        doing: &'static str,
        source: io::Error,
    },

    #[error("running claude")]
    Run(#[from] RunError),
}

/// The line of a text that's an error that passes. What's around it may be the model's words.
fn passing(text: &str) -> Option<&str> {
    let start = PASSING.find(text)?.start();

    text[start..].trim_start().lines().next()
}

/// Whether the model's safeguards stopped the call, even if nothing else can be read of what
/// Claude Code printed.
fn is_stopped(envelope: &Object<'_>) -> bool {
    envelope.get("safety_stops").is_some_and(Value::is_truthy)
        || envelope
            .get("stop_reason")
            .is_some_and(|reason| reason.is("refusal"))
}

/// The tokens that a call took, by the names that an answer has, as far as they're known.
fn tokens(usage: &Object<'_>) -> Json {
    let mut tokens = Builder::default();

    for (name, key) in [
        ("input", "input_tokens"),
        ("cache_read", "cache_read_input_tokens"),
        ("cache_write", "cache_creation_input_tokens"),
        ("output", "output_tokens"),
    ] {
        let count = usage.get(key).and_then(Value::integer);

        tokens.add(name, &count.map_or(Json::null(), Json::integer));
    }

    tokens.finish()
}

/// The model's answer with the tokens that the call took, from what Claude Code printed.
fn answer(stdout: &[u8]) -> Result<Json, CallError> {
    let failed = |message: &str| CallError::Failed(message.to_owned());
    let no_result = || {
        let length = stdout.len();

        CallError::Failed(format!(
            "claude printed no result ({length} bytes of output)"
        ))
    };

    let envelope = Object::parse(stdout.trim_ascii()).ok_or_else(no_result)?;
    let field = |key| envelope.get(key).filter(|value| !value.is_null());

    if is_stopped(&envelope) {
        return Err(CallError::Stopped);
    }

    // One that isn't a text could be a stop, in a form that's new.
    if field("stop_reason").is_some_and(|reason| reason.text().is_none()) {
        return Err(no_result());
    }

    let text = |key| field(key).and_then(Value::text);
    let result = text("result").unwrap_or_default();
    let is_error = envelope.get("is_error").map(Value::boolean);

    if is_error.is_some_and(|is_error| is_error != Some(false)) {
        let kind = text("subtype").unwrap_or(Cow::Borrowed("error"));
        let message = format!("claude failed ({kind})");

        // Anything else that the result says may be the model's.
        return Err(match passing(&result) {
            Some(error) => CallError::Passing(format!("{message}: {}", process::tail(error))),
            None => CallError::Failed(message),
        });
    }

    let output = match field("structured_output") {
        Some(output) => output,
        None => Value::parse(result.as_bytes()).ok_or_else(|| failed("the reply isn't JSON"))?,
    };
    let output = output
        .object()
        .ok_or_else(|| failed("the reply holds no JSON object"))?;

    let mut answer = Builder::default();

    for (key, value) in output.members().iter().filter(|(key, _)| key != "usage") {
        answer.add(key, &value.to_log());
    }

    let usage = field("usage").and_then(Value::object);
    answer.add("usage", &usage.as_ref().map_or_else(Json::null, tokens));

    Ok(answer.finish())
}

fn is_dropped(variable: &str) -> bool {
    DROPPED.iter().any(|start| variable.starts_with(start))
}

/// A program's path that means the same from any directory. One that's only a name is looked
/// for in `PATH`, so it stays.
fn program(path: &Path) -> io::Result<PathBuf> {
    if path.components().count() == 1 {
        Ok(path.to_path_buf())
    } else {
        std::path::absolute(path)
    }
}

/// How to call the model.
#[derive(Clone, Debug)]
pub struct Options {
    /// The file with the system prompt.
    pub instructions: PathBuf,

    /// The file with the JSON schema of the answer.
    pub schema: PathBuf,

    pub model: String,

    /// The Claude Code to run.
    pub program: PathBuf,

    pub config_directory: PathBuf,
}

/// The command for a call, which runs in `directory`, where these variables are set.
fn command(
    options: &Options,
    directory: &Path,
    variables: impl IntoIterator<Item = OsString>,
) -> Result<Command, CallError> {
    let io = |source| CallError::Io {
        doing: "preparing the call",
        source,
    };

    let schema = std::fs::read_to_string(&options.schema).map_err(|error| Unreadable {
        path: options.schema.clone(),
        error,
    })?;
    let instructions = std::path::absolute(&options.instructions).map_err(io)?;
    let config = std::path::absolute(&options.config_directory).map_err(io)?;

    let mut command = Command::new(program(&options.program).map_err(io)?);

    command
        .current_dir(directory)
        .arg("-p")
        .args(["--model", &options.model])
        .args(["--tools", ""])
        .arg("--strict-mcp-config")
        .arg("--disable-slash-commands")
        .arg("--system-prompt-file")
        .arg(instructions)
        .args(["--json-schema", &schema])
        .args(["--output-format", "json"])
        .arg("--no-session-persistence")
        .args(["--settings", SETTINGS]);

    for variable in variables {
        if variable.to_str().is_some_and(is_dropped) {
            command.env_remove(variable);
        }
    }

    // By its documentation, Claude Code also reads the instructions in the directories above
    // the one that it's in, which anyone may be able to write to, unless this is set. In
    // version 2.1.347, such a file had no effect either way.
    command
        .env("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1")
        .env("CLAUDE_CONFIG_DIR", config);

    Ok(command)
}

/// An empty directory for a call, which only the user can write to.
pub(crate) fn directory() -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("supercompactor-call-");

    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));

    builder.tempdir()
}

/// Calls the model once with this prompt. Gives the JSON of its answer, with the tokens that
/// the call took as `usage`. Once `is_over` says so, the call is ended.
pub fn call(
    options: &Options,
    prompt: Vec<u8>,
    is_over: impl Fn() -> bool,
) -> Result<Json, CallError> {
    let directory = directory().map_err(|source| CallError::Io {
        doing: "making a directory for the call",
        source,
    })?;
    let variables = std::env::vars_os().map(|(name, _)| name);
    let command = command(options, directory.path(), variables)?;

    // It stays in this process's group, and so ends with it if `drive` ends that.
    let finished =
        process::run(command, prompt, Ends::Program, is_over)?.ok_or(CallError::Ended)?;

    let outcome = finished.outcome("claude");

    if !finished.status.success() && finished.stdout.trim_ascii().is_empty() {
        // All of it is looked at, as where it's cut could look like the start of a line.
        let error = finished.error();
        let describe = |error| format!("{outcome}: {}", process::tail(error));

        return Err(match passing(&error) {
            Some(error) => CallError::Passing(describe(error)),
            None => CallError::Failed(describe(&error)),
        });
    }

    let answer = answer(&finished.stdout)?;

    if finished.status.success() {
        Ok(answer)
    } else {
        Err(CallError::Failed(format!(
            "{outcome} after printing a result"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::environment::System;
    use crate::testing;

    /// What Claude Code prints, with these fields.
    fn envelope(fields: &str) -> String {
        format!(r#"{{"type": "result", "subtype": "success", "is_error": false, {fields}}}"#)
    }

    /// An error as the kind that it is, with its message.
    fn kind(error: &CallError) -> (&'static str, String) {
        let kind = match error {
            CallError::Stopped => "stopped",
            CallError::Passing(_) => "passing",
            CallError::Failed(_) => "failed",
            CallError::Ended => "ended",
            CallError::Unreadable(_) => "unreadable",
            CallError::Io { .. } | CallError::Run(_) => "io",
        };

        let source = std::error::Error::source(error);
        let source = source.map_or_else(String::new, |source| format!(": {source}"));

        (kind, format!("{error}{source}"))
    }

    fn failure(stdout: &str) -> (&'static str, String) {
        kind(&answer(stdout.as_bytes()).unwrap_err())
    }

    #[test]
    fn answer_gives_the_output_with_the_tokens_that_it_took() {
        let usage = r#""usage": {"input_tokens": 12, "cache_read_input_tokens": 0, "output_tokens": 56, "service_tier": "standard"}"#;
        let tokens = r#"{"input":12,"cache_read":0,"cache_write":null,"output":56}"#;
        let records = r#"{"records": [{"topic": "a\/b"}], "usage": "mine"}"#;
        let answered = |fields: &str| {
            let answer = answer(envelope(fields).as_bytes()).unwrap();

            answer.as_str().to_owned()
        };

        assert_eq!(
            answered(&format!(
                r#""result": "", "structured_output": {records}, {usage}"#
            )),
            format!(r#"{{"records":[{{"topic":"a/b"}}],"usage":{tokens}}}"#)
        );
        assert_eq!(
            answered(r#""result": "{\"records\": []}", "structured_output": null"#),
            r#"{"records":[],"usage":null}"#
        );

        // A count that can't be read is no reason to lose the answer.
        assert_eq!(
            answered(r#""structured_output": {}, "usage": {"input_tokens": 12.5}"#),
            r#"{"usage":{"input":null,"cache_read":null,"cache_write":null,"output":null}}"#
        );
    }

    #[test]
    fn answer_tells_a_stopped_call_whatever_else_it_says() {
        for fields in [
            r#""safety_stops": 1"#,
            r#""stop_reason": "refusal""#,
            r#""safety_stops": 2, "is_error": true"#,
            r#""safety_stops": 1.0"#,
            r#""safety_stops": true"#,
            r#""stop_reason": "refusal", "usage": "many", "subtype": 3"#,
            r#""safety_stops": 1, "stop_reason": ["new"]"#,
            r#""stop_reason": "refusal", "result": "API Error: 429", "is_error": true"#,
        ] {
            let stdout =
                format!(r#"{{"result": "The stopped text", "structured_output": {{}}, {fields}}}"#);

            assert_eq!(
                failure(&stdout),
                (
                    "stopped",
                    "the model's safeguards stopped the call".to_owned()
                )
            );
        }
    }

    #[test]
    fn answer_tells_what_passes_by_claude_codes_own_words() {
        for result in [
            "API Error: 429 rate_limit_error",
            "API Error: 503 unavailable",
            "API Error: Connection error.",
            "API Error: read ECONNRESET",
            "Not logged in · Please run /login",
        ] {
            // What's around it may be the model's.
            for result in [result, &format!("Secret\\n  {result}\\nSecret")] {
                let fields = format!(r#""is_error": true, "result": "{result}""#);
                let (kind, message) = failure(&envelope(&fields));

                assert_eq!(kind, "passing", "{result}");
                assert!(
                    message.starts_with("claude failed (success): "),
                    "{message}"
                );
                assert!(!message.contains("Secret"), "{message}");
            }
        }

        let proxy =
            r#""is_error": true, "result": "API Error: read ECONNRESET http://ada:hunter22@proxy""#;

        assert_eq!(
            failure(&envelope(proxy)).1,
            "claude failed (success): API Error: read ECONNRESET http://ada:[redacted url_password]@proxy"
        );

        // None of these is known to pass, and what it says may be the model's.
        for result in [
            "Execution error",
            "API Error: 500 internal error",
            "API Error: 4290",
            "Error: no such file: 401.txt",
            "Retry after the rate limit. API Error: 429",
        ] {
            let fields = format!(r#""is_error": true, "result": "{result}""#);

            assert_eq!(
                failure(&envelope(&fields)),
                ("failed", "claude failed (success)".to_owned())
            );
        }
    }

    #[test]
    fn answer_says_what_is_wrong_without_the_models_words() {
        for (stdout, message) in [
            ("oops", "claude printed no result (4 bytes of output)"),
            (
                r#"{"stop_reason": ["refusal"]}"#,
                "claude printed no result (28 bytes of output)",
            ),
            (
                &envelope(r#""structured_output": "Secret""#),
                "the reply holds no JSON object",
            ),
            (
                r#"{"is_error": null, "structured_output": {}}"#,
                "claude failed (error)",
            ),
            (
                &envelope(r#""result": "No rate limit here.""#),
                "the reply isn't JSON",
            ),
            (
                &envelope(r#""result": "[]""#),
                "the reply holds no JSON object",
            ),
            ("{}", "the reply isn't JSON"),
            (
                r#"{"is_error": true, "result": "Secret"}"#,
                "claude failed (error)",
            ),
        ] {
            assert_eq!(failure(stdout), ("failed", message.to_owned()));
        }
    }

    #[test]
    fn is_dropped_goes_by_the_names_that_change_a_call() {
        for name in [
            "CLAUDECODE",
            "CLAUDE_CODE_ENTRYPOINT",
            "CLAUDE_EFFORT",
            "ANTHROPIC_API_KEY",
            "DEBUG",
            "MAX_STRUCTURED_OUTPUT_RETRIES",
            "DISABLE_PROMPT_CACHING_SONNET",
            "MAX_THINKING_TOKENS",
        ] {
            assert!(is_dropped(name), "{name}");
        }

        for name in [
            "DISABLE_TELEMETRY",
            "HTTPS_PROXY",
            "MY_ANTHROPIC_KEY",
            "PATH",
        ] {
            assert!(!is_dropped(name), "{name}");
        }
    }

    #[test]
    fn config_directory_follows_its_variable_and_the_users_settings() {
        let environment = |variable| Environment {
            system: System::Other,
            home: Some("/home/ada".into()),
            variable,
        };
        let set = |name: &str| (name == CONFIG).then(|| "/srv/claude".into());

        assert_eq!(
            config_directory(&environment(set)).unwrap(),
            Path::new("/srv/claude")
        );
        assert_eq!(
            config_directory(&environment(|_| None)).unwrap(),
            Path::new("/home/ada/.config/supercompactor/claude")
        );
    }

    /// A directory with a script in place of Claude Code, and how to call that.
    #[cfg(unix)]
    fn stand_in(script: &str) -> (tempfile::TempDir, Options) {
        let tree = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| testing::write(&tree.path().join(name), text);

        let program = testing::write_program(
            &tree.path().join("claude"),
            &format!("cd {:?}\n{script}", tree.path()),
        );

        let options = Options {
            instructions: write("instructions.md", "Be brief."),
            schema: write("schema.json", r#"{"type": "object"}"#),
            model: "sonnet".to_owned(),
            program,
            config_directory: tree.path().join("config"),
        };

        (tree, options)
    }

    #[cfg(unix)]
    #[test]
    fn call_runs_claude_code_by_itself() {
        let (tree, options) = stand_in(concat!(
            "printf '%s\\n' \"$@\" > arguments\n",
            "echo \"$CLAUDE_CONFIG_DIR\" > config; ls -ld \"$OLDPWD\" > rights\n",
            "ls -A \"$OLDPWD\" > found; echo \"$OLDPWD\" > directory\n",
            "cat > prompt\n",
            "echo '{\"structured_output\": {\"records\": []}}'",
        ));
        let read = |name: &str| std::fs::read_to_string(tree.path().join(name)).unwrap();
        let answer = call(&options, b"The prompt".to_vec(), || false).unwrap();

        assert_eq!(answer.as_str(), r#"{"records":[],"usage":null}"#);
        assert_eq!(read("prompt"), "The prompt");
        assert_eq!(
            read("config").trim_end(),
            options.config_directory.to_str().unwrap()
        );
        assert_eq!(read("found"), "");
        assert!(read("rights").starts_with("drwx------"));
        assert!(!Path::new(read("directory").trim_end()).exists());
        assert_eq!(
            read("arguments").lines().collect::<Vec<&str>>(),
            [
                "-p",
                "--model",
                "sonnet",
                "--tools",
                "",
                "--strict-mcp-config",
                "--disable-slash-commands",
                "--system-prompt-file",
                options.instructions.to_str().unwrap(),
                "--json-schema",
                r#"{"type": "object"}"#,
                "--output-format",
                "json",
                "--no-session-persistence",
                "--settings",
                r#"{"switchModelsOnFlag": false}"#,
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn call_fails_if_claude_code_does() {
        for (script, error) in [
            (
                "echo 'API Error: 529 overloaded' >&2; exit 1",
                ("passing", "claude exited 1: API Error: 529 overloaded"),
            ),
            // Where it's cut is no start of a line.
            (
                "printf 'He said: API Error: 429 %0485d' 1 >&2; exit 1",
                (
                    "failed",
                    &format!("claude exited 1: API Error: 429 {:0485}", 1),
                ),
            ),
            (
                "echo 'no such option' >&2; exit 2",
                ("failed", "claude exited 2: no such option"),
            ),
            (
                "echo \"Key ghp_$(printf 'a%.0s' $(seq 36))\" >&2; exit 2",
                ("failed", "claude exited 2: Key [redacted github_token]"),
            ),
            (
                "echo '{\"structured_output\": {}}'; echo 'API Error: 429' >&2; exit 1",
                ("failed", "claude exited 1 after printing a result"),
            ),
            (
                "echo '{\"safety_stops\": 1}'; exit 1",
                ("stopped", "the model's safeguards stopped the call"),
            ),
        ] {
            let (_tree, options) = stand_in(script);
            let (kind, message) = kind(&call(&options, Vec::new(), || false).unwrap_err());

            assert_eq!((kind, message.as_str()), error);
        }

        let (_tree, mut options) = stand_in("exec sleep 60");
        assert_eq!(
            kind(&call(&options, Vec::new(), || true).unwrap_err()).0,
            "ended"
        );

        options.program = "/no/such/claude".into();
        let (io, message) = kind(&call(&options, Vec::new(), || false).unwrap_err());

        assert_eq!(io, "io");
        assert!(message.starts_with("running claude: "), "{message}");

        options.schema = "/no/such/schema.json".into();
        let (unreadable, message) = kind(&call(&options, Vec::new(), || false).unwrap_err());

        assert_eq!(unreadable, "unreadable");
        assert!(message.contains("/no/such/schema.json"), "{message}");
    }

    #[test]
    fn command_has_paths_that_mean_the_same_from_any_directory() {
        let here = std::env::current_dir().unwrap();
        let options = |program: &str| Options {
            instructions: "instructions.md".into(),
            schema: "Cargo.toml".into(),
            model: "sonnet".to_owned(),
            program: program.into(),
            config_directory: "config".into(),
        };
        let run = |program| command(&options(program), Path::new("/"), []).unwrap();
        let call = run("bin/claude");

        assert_eq!(call.get_program(), here.join("bin/claude"));
        assert!(
            call.get_args()
                .any(|argument| argument == here.join("instructions.md"))
        );
        assert!(call.get_envs().any(|(name, value)| {
            name == "CLAUDE_CONFIG_DIR" && value == Some(here.join("config").as_os_str())
        }));

        // One without a directory is looked for in `PATH`.
        assert_eq!(run("claude").get_program(), "claude");
    }

    #[cfg(unix)]
    #[test]
    fn command_leaves_out_the_users_variables() {
        let (_tree, options) = stand_in("");
        let variables = ["CLAUDE_EFFORT", "PATH", "CLAUDE_CONFIG_DIR"].map(Into::into);
        let command = command(&options, Path::new("/"), variables).unwrap();
        let changed: Vec<(&str, bool)> = command
            .get_envs()
            .map(|(name, value)| (name.to_str().unwrap(), value.is_some()))
            .collect();

        assert_eq!(
            changed,
            [
                ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", true),
                ("CLAUDE_CONFIG_DIR", true),
                ("CLAUDE_EFFORT", false),
            ]
        );
    }
}
