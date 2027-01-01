//! The `supercompactor` command.

mod output;
mod blank;
mod claude_code;

use std::process::ExitCode;

use clap::Parser;
use clap::Subcommand;
use supercompactor::environment::Environment;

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
#[command(
    name = "supercompactor",
    version,
    args_override_self = true,
    infer_long_args = true
)]
struct Arguments {
    #[command(subcommand)]
    command: Command,
}

fn main() -> ExitCode {
    let done = match Arguments::parse().command {
        Command::Blank => blank::run(),
        Command::ClaudeCode(command) => claude_code::run(&command, &Environment::current()),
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

    #[test]
    fn arguments_take_the_last_of_an_option_and_a_short_form_of_it() {
        let run = |options: &str| {
            let words = format!("supercompactor claude-code turns local_1 {options}");

            format!("{:?}", Arguments::try_parse_from(words.split(' ')).unwrap())
        };

        assert_eq!(run("--max-chars 60 --max-chars 900"), run("--max 900"));
        assert_ne!(run("--max-chars 60"), run("--max 900"));
    }
}
