//! A model call, by whatever command makes it, so that `drive` depends on no one service.
//!
//! The command gets the prompt on stdin, and prints the answer as JSON. Its exit status
//! says whether it failed, and whether that passes.

use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use std::time::Instant;

use crate::claude::CallError;
use crate::process;
use crate::process::Ends;

use super::answer;
use super::answer::Answer;

/// The exit status if the account or the service failed, or a connection was dropped, so
/// that the call can be tried again.
pub const PASSING: u8 = 75;

/// The exit status if the model's safeguards stopped the call, so that it mustn't be.
pub const STOPPED: u8 = 77;

/// The system prompt: what records are, and how to write them.
const INSTRUCTIONS: &str = include_str!("instructions.md");

/// The files that a call reads. They're written for each one, since a system may clean
/// out what has been in its directory for temporary files for days. They're deleted when
/// this is dropped.
struct Files {
    /// Keeps the directory until then.
    _directory: tempfile::TempDir,

    instructions: PathBuf,
    schema: PathBuf,
}

impl Files {
    fn write() -> io::Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix("supercompactor-call-")
            .tempdir()?;
        let instructions = directory.path().join("instructions.md");
        let schema = directory.path().join("schema.json");

        std::fs::write(&instructions, INSTRUCTIONS)?;
        std::fs::write(&schema, answer::schema().as_str())?;

        Ok(Self {
            _directory: directory,
            instructions,
            schema,
        })
    }
}

/// The command that makes a call. In it, `{instructions}` and `{schema}` stand for the
/// files with the system prompt and with the answer's JSON schema.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Template {
    pub program: String,
    pub arguments: Vec<String>,
}

impl Template {
    fn command(&self, files: &Files) -> Command {
        let fill = |text: &str| {
            text.replace("{instructions}", &files.instructions.to_string_lossy())
                .replace("{schema}", &files.schema.to_string_lossy())
        };

        let mut command = Command::new(fill(&self.program));
        command.args(self.arguments.iter().map(|argument| fill(argument)));

        command
    }
}

/// Makes a call with this prompt. It's ended, with all that it started, if it takes
/// longer than `timeout`, or once `is_over` says so.
pub fn call(
    template: &Template,
    prompt: String,
    timeout: Duration,
    is_over: impl Fn() -> bool,
) -> Result<Answer, CallError> {
    let io = |doing| move |source| CallError::Io { doing, source };

    let files = Files::write().map_err(io("writing the call's files"))?;
    let deadline = Instant::now() + timeout;
    let is_late = || Instant::now() >= deadline;

    let finished = process::run(
        template.command(&files),
        prompt.into_bytes(),
        Ends::Group,
        || is_late() || is_over(),
    )
    .map_err(io("running the call"))?;

    let Some(finished) = finished else {
        return Err(if is_late() {
            let seconds = timeout.as_secs_f64();

            CallError::Failed(format!("the call timed out after {seconds} s"))
        } else {
            CallError::Ended
        });
    };

    let has = |status: u8| finished.status.code() == Some(status.into());
    let error = || {
        let how = finished.outcome("the call");
        let error = process::tail(&finished.error());

        if error.is_empty() {
            how
        } else {
            format!("{how}: {error}")
        }
    };

    if has(STOPPED) {
        Err(CallError::Stopped)
    } else if has(PASSING) {
        Err(CallError::Passing(error()))
    } else if !finished.status.success() {
        Err(CallError::Failed(error()))
    } else {
        Answer::parse(finished.stdout.trim_ascii())
            .map_err(|error| CallError::Failed(format!("the call printed no answer: {error}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A call that runs this script, with a timeout of this many seconds.
    fn run(script: &str, seconds: u64) -> Result<Answer, CallError> {
        let template = Template {
            program: "sh".to_owned(),
            arguments: ["-c", script, "sh", "{instructions}", "--schema={schema}"]
                .map(str::to_owned)
                .to_vec(),
        };

        call(
            &template,
            "The prompt".to_owned(),
            Duration::from_secs(seconds),
            || false,
        )
    }

    #[test]
    fn call_gives_the_answer_of_a_command_that_got_the_prompt_and_the_files() {
        let script = concat!(
            r#"[ "$(cat)" = "The prompt" ] && grep -q "^## Records" "$1" "#,
            r#"&& grep -q additionalProperties "${2#--schema=}" "#,
            r#"&& echo '{"records": [], "usage": {"input": 3}}'"#,
        );
        let answer = run(script, 60).unwrap();

        assert!(answer.is_empty());
        assert_eq!(answer.usage.unwrap().input, Some(3));
    }

    #[test]
    fn call_tells_by_the_exit_status_what_can_be_tried_again() {
        let error = |script: &str| run(script, 60).unwrap_err();

        let passing = error("echo 'No quota' >&2; exit 75");
        assert!(matches!(&passing, CallError::Passing(_)));
        assert_eq!(passing.to_string(), "the call exited 75: No quota");

        let token = format!("ghp_{}", "a1B2".repeat(9));
        let leaked = error(&format!("echo 'Key {token}' >&2; exit 1"));
        assert_eq!(
            leaked.to_string(),
            "the call exited 1: Key [redacted github_token]"
        );

        // What it printed could be the model's words.
        let failed = error("echo 'The reply'; exit 1");
        assert!(matches!(&failed, CallError::Failed(_)));
        assert_eq!(failed.to_string(), "the call exited 1");

        assert!(matches!(
            error("echo 'The reply' >&2; exit 77"),
            CallError::Stopped
        ));

        let no_answer = error("echo 'The reply'");
        assert!(matches!(&no_answer, CallError::Failed(_)));
        assert!(!no_answer.to_string().contains("reply"), "{no_answer}");
    }

    #[test]
    fn call_ends_one_that_takes_too_long_or_isnt_wanted_any_more() {
        let late = run("sleep 60", 0).unwrap_err();
        assert!(matches!(late, CallError::Failed(_)));
        assert_eq!(late.to_string(), "the call timed out after 0 s");

        let template = Template {
            program: "sleep".to_owned(),
            arguments: vec!["60".to_owned()],
        };
        let over = call(&template, String::new(), Duration::from_secs(60), || true);
        assert!(matches!(over, Err(CallError::Ended)));
    }

    #[test]
    fn call_fails_without_its_program() {
        let template = Template {
            program: "/nowhere/model".to_owned(),
            arguments: Vec::new(),
        };
        let missing = call(&template, String::new(), Duration::from_secs(60), || false);

        assert!(matches!(missing, Err(CallError::Io { .. })));
    }
}
