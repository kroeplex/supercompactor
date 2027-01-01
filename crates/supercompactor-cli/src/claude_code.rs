//! The `claude-code` commands, which read the sessions of Claude Code and its desktop app.

pub mod session;
pub mod transcript;
pub mod stops;
pub mod turns;
pub mod readable;
pub mod call;

use std::process::ExitCode;

use clap::Subcommand;
use supercompactor::environment::Environment;

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print the path of a session's current transcript.
    Transcript(transcript::TranscriptArguments),

    /// Print, as JSON, which of a session's turns had a reply stopped.
    ///
    /// These are the last turns that no rewind undid, oldest first, each with the IDs of the
    /// replies in it that the model's safeguards stopped, and then every stopped reply in the
    /// session's subagents. A turn is what a prompt started, up to the next one. Stops are found
    /// by the transcript's fields, and not by its text. A line that can't be read counts as one,
    /// by its transcript's ID and the byte where it starts.
    Stops(stops::StopsArguments),

    /// Print a condensed view of a session's transcripts.
    ///
    /// It has what was said after a message or from a time on, and then the cursor to pass the
    /// next time. With neither, it's the current transcript.
    ///
    /// While a mark in the store holds the session, or a stop in its transcripts, only when that
    /// was is printed. After a person cleared it, nothing from before that is, and a compaction's
    /// summary is left out, as it can retell that. Without a store, there's no telling what
    /// a person decided, so any stop holds the session, if holding is switched on here.
    Turns(turns::TurnsArguments),

    /// Say whether sessions may be read.
    ///
    /// One that a mark in the store holds may not, nor one with a stop in its transcripts that no
    /// person has cleared. It exits with 0 if all of them may be read, with 3 if one may not, and
    /// with 1 if there's no telling for one, like any other failure. Nothing is recorded, and no
    /// scan has to come before it.
    Readable(readable::ReadableArguments),

    /// Make drive's model call with Claude Code in print mode.
    ///
    /// It runs claude -p with no tools, the instructions as the system prompt and the schema for
    /// the output, under a config directory of its own. The prompt comes from stdin. It prints
    /// {"records": [...], "usage": {...}}. It exits with 75 if the account or the service failed,
    /// such as for a rate limit, or if Claude Code can't be started, and with 77 if the model's
    /// safeguards stopped the call.
    Call(call::CallArguments),
}

pub fn run(command: &Command, environment: &Environment) -> anyhow::Result<ExitCode> {
    match command {
        Command::Transcript(arguments) => transcript::run(arguments, environment),
        Command::Stops(arguments) => stops::run(arguments, environment),
        Command::Turns(arguments) => turns::run(arguments, environment),
        Command::Readable(arguments) => readable::run(arguments, environment),
        Command::Call(arguments) => call::run(arguments, environment),
    }
}
