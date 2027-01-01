//! `contamination`: the marks on sessions that something was noticed in, such as a reply that
//! the model's safeguards stopped.

pub mod scan;

use std::process::ExitCode;

use clap::Subcommand;
use supercompactor::environment::Environment;

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Record a session's mark, for one that drive doesn't summarize.
    ///
    /// It looks for stopped replies in the session's transcripts, and records what changed of
    /// the mark, and since when marked sessions are held on this machine, as drive does for a
    /// session that it summarizes. No model is called. It prints the store's cursor if it added
    /// a record.
    Scan(scan::ScanArguments),
}

pub fn run(command: &Command, environment: &Environment) -> anyhow::Result<ExitCode> {
    match command {
        Command::Scan(arguments) => scan::run(arguments, environment),
    }
}
