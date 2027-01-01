//! `contamination`: what there is to do about the marks on sessions. Its earlier name is `flag`.

mod list;
pub mod scan;

use std::process::ExitCode;

use clap::Subcommand;
use supercompactor::environment::Environment;
use supercompactor::listing::Names;

#[derive(Debug, Subcommand)]
pub enum ContaminationCommand {
    /// List the mark of every session in the store that has one.
    ///
    /// It says whether the mark holds its session by this machine's setting, when it did, what was
    /// decided on it, and which transcripts are the session's, or could be. A record that was read
    /// from one of those, and written during a hold, stays out of view.
    List(list::ListArguments),

    /// Record a session's mark, for one that drive doesn't summarize.
    ///
    /// It looks for stopped replies in the session's transcripts, and records what changed of
    /// the mark, and since when marked sessions are held on this machine, as drive does for a
    /// session that it summarizes. No model is called. It prints the store's cursor if it added
    /// a record.
    Scan(scan::ScanArguments),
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
    }
}
