//! A model call, by whatever command makes it, so that `drive` depends on no one service.
//!
//! The command gets the prompt on stdin, and prints the answer as JSON. Its exit status
//! says whether it failed, and whether that passes.

use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use std::time::Instant;

use crate::claude;
use crate::drive::answer;
use crate::drive::answer::Answer;
use crate::process;
use crate::process::Ends;
use crate::process::RunError;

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
        let directory = claude::directory()?;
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

/// Why a call gave no answer. What the command printed is in none of these, as it could be
/// the model's words. The end of what it wrote to stderr can be, without keys.
#[derive(Debug, thiserror::Error)]
pub enum CallError {
    /// The model never got the prompt, so the call can be made again.
    #[error("{doing}")]
    Unstarted {
        doing: &'static str,
        source: io::Error,
    },

    /// The account or the service failed, or a connection was dropped. The call can be made
    /// again.
    #[error("{0}")]
    Passing(String),

    #[error("the model's safeguards stopped the call")]
    Stopped,

    /// Anything else. It can't be made again, as the safeguards could be why.
    #[error("{0}")]
    Failed(String),

    /// It was ended, as `drive` ends. It can't be made again either.
    #[error("the call was ended before it finished")]
    Ended,
}

/// Makes a call with this prompt. It's ended, with all that it started, if it takes longer
/// than `timeout`, or once `is_over` says so.
pub fn call(
    template: &Template,
    prompt: String,
    timeout: Duration,
    is_over: impl Fn() -> bool,
) -> Result<Answer, CallError> {
    let unstarted = |doing| move |source| CallError::Unstarted { doing, source };

    let files = Files::write().map_err(unstarted("writing the call's files"))?;
    let started = Instant::now();
    let is_late = || started.elapsed() >= timeout;

    let finished = process::run(
        template.command(&files),
        prompt.into_bytes(),
        Ends::Group,
        || is_late() || is_over(),
    )
    .map_err(|error| match error {
        RunError::Unstarted(source) => unstarted("starting the call")(source),
        RunError::Lost(source) => {
            CallError::Failed(format!("there's no telling how the call ended: {source}"))
        }
    })?;

    // While it was ending, it can have got late as well.
    let finished = finished.ok_or_else(|| {
        if is_over() {
            CallError::Ended
        } else {
            let seconds = timeout.as_secs_f64();

            CallError::Failed(format!("the call timed out after {seconds} s"))
        }
    })?;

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

#[cfg(all(test, unix))]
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

        let killed = error(r#"echo '{"records": []}'; kill -9 $$"#);

        assert!(matches!(&killed, CallError::Failed(_)));

        let no_answer = error("echo 'The reply'");

        assert!(matches!(&no_answer, CallError::Failed(_)));
        assert!(!no_answer.to_string().contains("reply"), "{no_answer}");
    }

    /// Whether the process whose ID the file at `path` has still runs.
    fn is_running(path: &std::path::Path) -> bool {
        let pid = std::fs::read_to_string(path).unwrap();
        let pid = rustix::process::Pid::from_raw(pid.trim().parse().unwrap()).unwrap();

        // An orphan may still have to be reaped by the system.
        std::thread::sleep(Duration::from_millis(50));

        rustix::process::test_kill_process(pid).is_ok()
    }

    #[test]
    fn call_ends_one_that_takes_too_long_with_all_that_it_started() {
        let tree = tempfile::tempdir().unwrap();
        let started = tree.path().join("started");
        let script = format!("sleep 60 & echo $! > {}; wait", started.display());
        let late = run(&script, 1).unwrap_err();

        assert!(matches!(late, CallError::Failed(_)));
        assert_eq!(late.to_string(), "the call timed out after 1 s");
        assert!(!is_running(&started));
    }

    #[test]
    fn call_ends_one_that_isnt_wanted_any_more_whatever_the_time() {
        let template = Template {
            program: "sleep".to_owned(),
            arguments: vec!["60".to_owned()],
        };

        for timeout in [Duration::ZERO, Duration::MAX] {
            let over = call(&template, String::new(), timeout, || true);

            assert!(matches!(over, Err(CallError::Ended)), "{over:?}");
        }
    }

    #[test]
    fn call_can_be_made_again_without_its_program() {
        let template = Template {
            program: "/nowhere/model".to_owned(),
            arguments: Vec::new(),
        };
        let missing = call(&template, String::new(), Duration::from_secs(60), || false);

        assert!(matches!(missing, Err(CallError::Unstarted { .. })));
    }

    #[test]
    fn call_cant_be_made_again_if_nobody_knows_how_it_ended() {
        let tree = tempfile::tempdir().unwrap();
        let started = tree.path().join("started");
        let script = format!("echo $$ > {}; sleep 0.2; exit 77", started.display());
        let template = Template {
            program: "sh".to_owned(),
            arguments: vec!["-c".to_owned(), script],
        };

        // This takes the exit status before `call` can.
        let steal = || {
            let pid = std::fs::read_to_string(&started).unwrap_or_default();

            if let Some(pid) = pid.strip_suffix('\n') {
                let pid = rustix::process::Pid::from_raw(pid.parse().unwrap());
                let _ = rustix::process::waitpid(pid, rustix::process::WaitOptions::empty());
            }

            false
        };
        let lost = call(&template, String::new(), Duration::from_secs(60), steal);

        assert!(matches!(lost, Err(CallError::Failed(_))), "{lost:?}");
    }

    #[test]
    fn files_are_only_for_the_user_to_change() {
        use std::os::unix::fs::PermissionsExt as _;

        let files = Files::write().unwrap();
        let directory = files.instructions.parent().unwrap();
        let mode = directory.metadata().unwrap().permissions().mode();

        assert_eq!(mode & 0o777, 0o700);
    }
}
