//! `claude-code call`: `drive`'s model call, with Claude Code in print mode.

use std::io;
use std::io::Read as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use anyhow::Context as _;
use clap::Args;
use signal_hook::consts::SIGINT;
use signal_hook::consts::SIGTERM;
use supercompactor::claude;
use supercompactor::claude::CallError;
use supercompactor::claude::Options;
use supercompactor::environment::Environment;

use crate::output;

/// The exit status if the account or the service failed, or a connection was dropped, so that
/// the call can be tried again.
const PASSING: u8 = 75;

/// The exit status if the model's safeguards stopped the call, so that it mustn't be.
const STOPPED: u8 = 77;

#[derive(Args, Debug)]
pub struct CallArguments {
    /// The system prompt.
    #[arg(long, value_name = "FILE")]
    instructions: PathBuf,

    /// The JSON schema of the model's output.
    #[arg(long, value_name = "FILE")]
    schema: PathBuf,

    /// The model.
    #[arg(long, default_value = "sonnet")]
    model: String,

    /// The Claude Code to run.
    #[arg(long, value_name = "PATH", default_value = "claude")]
    claude: PathBuf,

    /// Claude Code's config directory for the call, logged in once [default:
    /// $SUPERCOMPACTOR_CLAUDE_CONFIG_DIR, or supercompactor/claude in the user's settings].
    #[arg(long, value_name = "DIR")]
    config_dir: Option<PathBuf>,
}

pub fn run(arguments: &CallArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let config_directory = match &arguments.config_dir {
        Some(directory) => directory.clone(),
        None => claude::config_directory(environment)?,
    };

    let options = Options {
        instructions: arguments.instructions.clone(),
        schema: arguments.schema.clone(),
        model: arguments.model.clone(),
        program: arguments.claude.clone(),
        config_directory,
    };

    let mut prompt = Vec::new();
    io::stdin()
        .read_to_end(&mut prompt)
        .context("reading the prompt")?;

    // Only now, as until then the signals end this by themselves.
    let is_over = Arc::new(AtomicBool::new(false));

    for signal in [SIGINT, SIGTERM] {
        signal_hook::flag::register(signal, Arc::clone(&is_over))
            .context("listening for signals")?;
    }

    match claude::call(&options, prompt, || is_over.load(Ordering::Relaxed)) {
        Ok(answer) => output::finish(format!("{answer}\n").as_bytes()),
        Err(error) => {
            let status = match error {
                CallError::Passing(_) => ExitCode::from(PASSING),
                CallError::Stopped => ExitCode::from(STOPPED),
                _ => ExitCode::FAILURE,
            };

            eprintln!("supercompactor: {:#}", anyhow::Error::from(error));

            Ok(status)
        }
    }
}
