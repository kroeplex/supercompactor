//! The `supercompactor` command.

mod output;
mod blank;
mod claude_code;

use std::process::ExitCode;

use clap::Parser;
use clap::Subcommand;

#[derive(Debug, Subcommand)]
enum Command {
    /// Copy stdin to stdout with keys and tokens blanked.
    #[command(long_about = blank::description())]
    Blank,

    /// Read the sessions of Claude Code and its desktop app.
    #[command(subcommand)]
    ClaudeCode(claude_code::Command),
}

/// Short records of long agent sessions, for an orchestrator and a dashboard to read.
#[derive(Debug, Parser)]
#[command(name = "supercompactor", version)]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

fn main() -> ExitCode {
    let done = match Arguments::parse().command {
        Command::Blank => blank::run(),
        Command::ClaudeCode(command) => claude_code::run(&command),
    };

    done.unwrap_or_else(|error| {
        eprintln!("supercompactor: {error:#}");

        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use clap::CommandFactory as _;

    #[test]
    fn arguments_are_consistent() {
        Arguments::command().debug_assert();
    }
}
