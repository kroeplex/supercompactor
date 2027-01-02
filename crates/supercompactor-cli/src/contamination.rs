//! `contamination`: what there is to do about the marks on sessions. Its earlier name is `flag`.

mod list;
pub mod scan;
mod decide;

use std::process::ExitCode;

use clap::Subcommand;
use supercompactor::environment::Environment;
use supercompactor::listing::Names;
use supercompactor::marks::Decision;

#[derive(Debug, Subcommand)]
pub enum ContaminationCommand {
    /// List the mark of every session in the store that has one.
    ///
    /// It says whether the mark holds its session, when it did, what was decided on it, and which
    /// transcripts are the session's, or could be. Marks hold from the earliest time that this
    /// machine's setting or any subject's log says.
    ///
    /// A record that was read from one of those transcripts, and written from a hold's start until
    /// before its end, stays out of view, whichever subject it's of. So does one from any hold
    /// whose source doesn't clearly name a transcript. So a program that reads any records needs
    /// the marks of all subjects.
    List(list::ListArguments),

    /// Record a session's mark, for one that drive doesn't summarize.
    ///
    /// It looks for stopped replies in the session's transcripts, and records what changed of
    /// the mark, and since when marked sessions are held, as drive does for a session that it
    /// summarizes. No model is called. It prints the store's cursor if it added a record.
    Scan(scan::ScanArguments),

    /// Clear the mark on a session, as a person.
    ///
    /// The session is free from then on, until something new is noticed in it. What came before
    /// stays unread and out of view. Only a person decides that, so without --by it refuses unless
    /// stdin is a terminal. It prints the store's new commit.
    Clear(decide::DecideArguments),

    /// Hold a session for the mark on it, as a person.
    ///
    /// That's for a mark from before marked sessions were held. No model gets any of the session
    /// then, and nothing prints it, until a person clears the mark. Only a person decides that, so
    /// without --by it refuses unless stdin is a terminal. It prints the store's new commit.
    Hold(decide::DecideArguments),
}

/// Runs the command, with its output in these names.
pub fn run(
    command: &ContaminationCommand,
    names: Names,
    environment: &Environment,
) -> anyhow::Result<ExitCode> {
    match command {
        ContaminationCommand::List(arguments) => list::run(arguments, names, environment),
        ContaminationCommand::Scan(arguments) => scan::run(arguments, environment),
        ContaminationCommand::Clear(arguments) => {
            decide::run(arguments, Decision::Clear, environment)
        }
        ContaminationCommand::Hold(arguments) => {
            decide::run(arguments, Decision::Hold, environment)
        }
    }
}
