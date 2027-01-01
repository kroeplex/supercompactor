//! The `supercompactor` command.

mod blank;

use std::process::ExitCode;

use clap::Parser;
use clap::Subcommand;

/// Short records of long agent sessions, for an orchestrator and a dashboard to read.
#[derive(Debug, Parser)]
#[command(name = "supercompactor", version)]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Copy stdin to stdout with keys and tokens blanked.
    #[command(long_about = blank::description())]
    Blank,
}

fn main() -> ExitCode {
    let done = match Arguments::parse().command {
        Command::Blank => blank::run(),
    };

    done.map_or_else(
        |error| {
            eprintln!("supercompactor: {error:#}");

            ExitCode::FAILURE
        },
        |()| ExitCode::SUCCESS,
    )
}
