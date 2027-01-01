//! The `claude-code` commands, which read the sessions of Claude Code and its desktop app.

pub mod session;
pub mod transcript;
pub mod stops;
pub mod turns;
pub mod readable;
pub mod call;
pub mod drive;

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
    /// While holding is switched on, one that was stopped may not, until a person clears it. From
    /// then on, only what came since may be read, except for a compaction's summary, as it can
    /// retell what came before. That's judged by the marks in the store and by the transcripts.
    /// Nothing is recorded, and no scan has to come before it.
    ///
    /// It exits with 0 only if all of every session may be read. Else, the worst answer counts: 1
    /// if there's no telling, as for any other failure, then 3 if nothing of a session may be
    /// read, and then 4 if only what came since a clear may be.
    ///
    /// The answer can change as soon as the session goes on. A program that only needs what was
    /// said can use claude-code turns instead, which leaves out what may not be read.
    Readable(readable::ReadableArguments),

    /// Make drive's model call with Claude Code in print mode.
    ///
    /// It runs claude -p with no tools, the instructions as the system prompt and the schema for
    /// the output, under a config directory of its own. The prompt comes from stdin. It prints
    /// {"records": [...], "usage": {...}}. It exits with 75 if the account or the service failed,
    /// such as for a rate limit, or if Claude Code can't be started, and with 77 if the model's
    /// safeguards stopped the call.
    Call(call::CallArguments),

    /// Summarize sessions as they go on, with a model call for each part.
    ///
    /// It follows each subject whose state directory has a driver.yaml. When a turn of its
    /// session ends, it has a model summarize what's new, and adds the records to the store. It
    /// runs until it's stopped.
    ///
    /// A driver.yaml says whom the subject's records can be for: audience is a map from each
    /// audience to a hint on when it applies, the first one being the usual one. And it can have
    /// skip, a pattern for replies that need no summary. Beside the state directories, a driver.yaml
    /// has the settings for all subjects. A subject's own takes its audience from there with
    /// audience: shared, and its skip if it has none itself. With nothing after skip:, it has none.
    Drive(drive::DriveArguments),
}

pub fn run(command: &Command, environment: &Environment) -> anyhow::Result<ExitCode> {
    match command {
        Command::Transcript(arguments) => transcript::run(arguments, environment),
        Command::Stops(arguments) => stops::run(arguments, environment),
        Command::Turns(arguments) => turns::run(arguments, environment),
        Command::Readable(arguments) => readable::run(arguments, environment),
        Command::Call(arguments) => call::run(arguments, environment),
        Command::Drive(arguments) => drive::run(arguments, environment),
    }
}
