//! `claude-code transcript`: where a session's transcripts are.

use std::process::ExitCode;

use clap::Args;

use crate::claude_code::SessionArgs;
use crate::output;

#[derive(Args, Debug)]
pub struct TranscriptArgs {
    #[command(flatten)]
    session: SessionArgs,

    /// Print earlier transcripts too, oldest first.
    #[arg(long)]
    all: bool,
}

pub fn run(args: &TranscriptArgs) -> anyhow::Result<ExitCode> {
    let (session, listing) = args.session.find()?;

    let transcripts = if args.all {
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
