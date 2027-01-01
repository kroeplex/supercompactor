//! `claude-code transcript`: where a session's transcripts are.

use std::process::ExitCode;

use clap::Args;
use supercompactor::environment::Environment;

use crate::claude_code::session::SessionArguments;
use crate::output;

#[derive(Args, Debug)]
pub struct TranscriptArguments {
    #[command(flatten)]
    session: SessionArguments,

    /// Print earlier transcripts too, oldest first.
    #[arg(long)]
    all: bool,
}

pub fn run(arguments: &TranscriptArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let (session, listing) = arguments.session.find(environment)?;

    let transcripts = if arguments.all {
        session.transcripts(&listing)?
    } else {
        vec![session.current_transcript(&listing)?]
    };

    // A transcript that's gone can still have those of its subagents.
    let lines: String = transcripts
        .iter()
        .filter_map(|transcript| transcript.path.as_ref())
        .map(|path| format!("{}\n", path.display()))
        .collect();

    output::finish(lines.as_bytes())
}
