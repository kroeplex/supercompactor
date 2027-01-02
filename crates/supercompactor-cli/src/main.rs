//! The `supercompactor` command.

mod output;
mod usage;
mod states;
mod init;
mod append;
mod read;
mod log;
mod needs_refs;
mod snapshot;
mod contamination;
mod status;
mod pause;
mod blank;
mod claude_code;

use std::process::ExitCode;

use clap::Parser;
use clap::Subcommand;
use supercompactor::environment::Environment;
use supercompactor::listing::Names;

use crate::contamination::ContaminationCommand;
use crate::usage::UsageError;

/// The exit status if a command is used wrongly, as clap has it.
const USAGE: u8 = 2;

#[derive(Debug, Subcommand)]
enum Command {
    /// Create a store.
    Init(init::InitArguments),

    /// Append records, one JSON object per line on stdin, as one commit.
    ///
    /// It prints the cursor after them. A record without a time gets the current one. If a line
    /// isn't a valid record, none is appended.
    Append(append::AppendArguments),

    /// Print records after a cursor, one per line with its cursor.
    Read(read::ReadArguments),

    /// Print each branch's asks ref and its tip, one per line.
    ///
    /// A program that waits on each of them hears of every new ask.
    NeedsRefs(needs_refs::NeedsRefsArguments),

    /// Print all records of each subject, from every branch, one JSON object per line.
    ///
    /// They're in the order that they were written in, by which snapshot goes too. Of a topic's
    /// records other than marks, the latest is the one that happened last, which is its as_of, or
    /// else its time, and of two at once, the one that's printed later. How a mark stands depends on
    /// all of its records: contamination list says that.
    ///
    /// Each has the branch that it's from and its line in the log there, counted from 1. If several
    /// branches have it, it's one of them, and not always the same. Its name is the SHA-256 of the
    /// line as it's stored, and is the same on every branch. A line that a branch has twice is
    /// printed twice, with the same name.
    ///
    /// It's hidden if it was read from a session while that was held, or if there's no telling, and
    /// has no record or problem then. That can change, also for a record that was printed before, so
    /// go by the latest run.
    ///
    /// The record is as it's stored, with keys and tokens blanked. An early mark has the type
    /// flagged. If a record isn't valid, or is of a type from a newer version, its problem is the
    /// field and what's wrong with it, as a message for people. In place of a mark that can't be
    /// read, there's one that says so.
    Log(log::LogArguments),

    /// Show each subject's topics as they stand, as Markdown.
    Snapshot(snapshot::SnapshotArguments),

    /// Act on the marks of sessions, such as those in which a reply was stopped.
    #[command(subcommand)]
    Contamination(ContaminationCommand),

    /// The contamination commands, by their earlier name.
    #[command(subcommand)]
    Flag(ContaminationCommand),

    /// Show whether the records of each subject keep up with its session.
    ///
    /// A subject is stopped if no program drives it, failing if the last try failed, behind if a
    /// turn that ended more than --stale ago hasn't been read, unknown if that can't be told, or
    /// else ok. Below the table is what a person has to know: the marks on sessions, errors, what's
    /// missing, and what a session left open.
    ///
    /// Since says when a subject was stopped, or when the first of its failures in a row was. For
    /// one that's behind, it's when the oldest turn that wasn't read had waited for --stale, so it
    /// moves on as turns are read. In the JSON, it's null if the time isn't known, as after a
    /// crash, or if nothing is wrong. A program that tells people of a state should tell them again
    /// of the same one if since has changed, also to null, but not if it's a time from before the
    /// program last looked.
    ///
    /// In the JSON, held says whether the subject's current session is held. If none is named on
    /// this computer, held is true if any session of the subject is held or could be, and else
    /// null. Before reading a session, ask claude-code readable, as only part of it may be read
    /// once a person cleared it.
    ///
    /// Each of the subject's marks has the fields that contamination list has. Here, they also
    /// count what isn't recorded yet, and what can't be read counts as held. A session can have
    /// several marks, for different reasons or from different subjects. It's held if any of them
    /// holds it, and that one comes first. To clear one, pass its session, reason and subject, and
    /// its digest as --seen. The fields flags and note are for programs from before 1.0, and go in
    /// 1.1.
    Status(status::StatusArguments),

    /// Have drive leave subjects alone until they're resumed.
    ///
    /// A model call that's running is finished first, and what came of it is stored. This
    /// doesn't wait for that, which can take ten minutes: status says stopped once drive
    /// has let go. After that, nothing of the subject's session is read, and what was
    /// said meanwhile is once it's resumed. A reply that's stopped meanwhile is marked
    /// only then, but turns, readable and status find it by themselves, so the session is
    /// held all the same.
    ///
    /// Drive also stops with a subject itself, after a call that failed for a reason that
    /// doesn't pass. That stays as it is.
    ///
    /// It exits with 0 if each subject is paused or was stopped before, with 1 if one
    /// failed, and with 2, before anything is done, if one has no state directory.
    Pause(pause::PauseArguments),

    /// Have drive go on with subjects that were paused.
    ///
    /// It goes on after the last part that was read. Drive looks for such subjects each
    /// minute, unless it was told otherwise.
    ///
    /// A subject that drive stopped with itself stays so, as a stopped reply could be
    /// hiding in what failed. Once a person has looked into that, --failed goes on after
    /// the part that the call was on.
    ///
    /// It exits with 0 if no subject is stopped any more, with 1 if one is or failed, and
    /// with 2, before anything is done, if one has no state directory.
    Resume(pause::ResumeArguments),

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
    let environment = Environment::current();

    let done = match Arguments::parse().command {
        Command::Init(arguments) => init::run(&arguments),
        Command::Append(arguments) => append::run(&arguments, &environment),
        Command::Read(arguments) => read::run(&arguments, &environment),
        Command::NeedsRefs(arguments) => needs_refs::run(&arguments, &environment),
        Command::Log(arguments) => log::run(&arguments, &environment),
        Command::Snapshot(arguments) => snapshot::run(&arguments, &environment),
        Command::Contamination(command) => {
            contamination::run(&command, Names::Current, &environment)
        }
        Command::Flag(command) => contamination::run(&command, Names::Early, &environment),
        Command::Status(arguments) => status::run(&arguments, &environment),
        Command::Pause(arguments) => pause::pause(&arguments, &environment),
        Command::Resume(arguments) => pause::resume(&arguments, &environment),
        Command::Blank => blank::run(),
        Command::ClaudeCode(command) => claude_code::run(&command, &environment),
    };

    done.unwrap_or_else(|error| {
        eprintln!("supercompactor: {error:#}");

        if error.is::<UsageError>() {
            ExitCode::from(USAGE)
        } else {
            ExitCode::FAILURE
        }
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
