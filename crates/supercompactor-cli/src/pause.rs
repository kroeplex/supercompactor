//! `pause` and `resume`: having `drive` leave a subject alone for a while.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::ExitCode;

use clap::Args;
use supercompactor::drive::state;
use supercompactor::drive::state::Resumed;
use supercompactor::drive::state::StateDirectory;
use supercompactor::drive::state::StateError;
use supercompactor::environment::Environment;
use supercompactor::name::Subject;
use supercompactor::secrets;

use crate::output;
use crate::states::StatesArguments;
use crate::usage;
use crate::usage::UsageError;

/// Which subjects, by their state directories.
#[derive(Args, Debug)]
struct DrivenArguments {
    #[command(flatten)]
    states: StatesArguments,

    /// The subject (repeatable).
    #[arg(long, required = true, value_parser = usage::parse_subject)]
    subject: Vec<Subject>,
}

/// The state directory at `path`.
fn find(path: &Path) -> Result<StateDirectory, UsageError> {
    StateDirectory::new(path)
        .filter(|_| path.is_dir())
        .ok_or_else(|| UsageError(format!("{} is not a directory", path.display())))
}

impl DrivenArguments {
    /// The state directory of each subject, if all of them have one.
    fn find(&self, environment: &Environment) -> anyhow::Result<Vec<StateDirectory>> {
        let states = self.states.find(environment)?;
        let subjects: BTreeSet<&Subject> = self.subject.iter().collect();

        let found: Result<Vec<StateDirectory>, UsageError> = subjects
            .into_iter()
            .map(|subject| find(&states.join(subject.as_str())))
            .collect();

        Ok(found?)
    }
}

/// A text that fits on a line.
fn parse_reason(text: &str) -> Result<String, &'static str> {
    if text.trim().is_empty() || text.contains(char::is_control) {
        Err("not a line of text")
    } else {
        Ok(text.trim().to_owned())
    }
}

#[derive(Args, Debug)]
pub struct PauseArguments {
    #[command(flatten)]
    driven: DrivenArguments,

    /// Why, for others to see in status.
    #[arg(long, value_name = "TEXT", value_parser = parse_reason)]
    reason: Option<String>,
}

#[derive(Args, Debug)]
pub struct ResumeArguments {
    #[command(flatten)]
    driven: DrivenArguments,

    /// Also go on with subjects that weren't paused, but that drive stopped with for a
    /// failure.
    #[arg(long)]
    failed: bool,
}

/// What the file says that stopped a subject, after a colon, if it says anything.
fn explain(stop: &str) -> String {
    if stop.is_empty() {
        String::new()
    } else {
        format!(": {stop}")
    }
}

/// What became of a subject, and whether that's what was asked for.
type Done = (String, bool);

fn pause_one(state: &StateDirectory, reason: Option<&str>) -> Result<Done, StateError> {
    let what = match state.pause(reason)? {
        Some(stop) => format!("was stopped already{}", explain(&stop)),
        // It's paused by now, whether that can be told or not.
        None if state.is_driven().unwrap_or(true) => {
            "paused; if a model call is running, that's finished first".to_owned()
        }
        None => "paused".to_owned(),
    };

    Ok((what, true))
}

fn resume_one(state: &StateDirectory, is_any: bool) -> Result<Done, StateError> {
    // `drive` was killed during a call, and has yet to see that. That's looked at first,
    // so that nothing is done if it can't be told.
    let is_cut_off =
        state.has(state::CALLING)? && !state.has(state::OUTCOME)? && !state.is_driven()?;

    let resumed = state.resume(is_any)?;

    Ok(match resumed {
        Resumed::Resumed(stop) if is_cut_off => {
            let what = format!(
                "resumed, but drive will stop with it again, as a model call was cut off; once \
                 that's looked into, go on with --failed; it was stopped{}",
                explain(&stop)
            );

            (what, true)
        }
        Resumed::Resumed(stop) => (format!("resumed; it was stopped{}", explain(&stop)), true),
        Resumed::NotStopped => ("wasn't stopped".to_owned(), true),
        Resumed::Left(stop) => {
            let what = format!(
                "still stopped, as it wasn't paused{}; once that's looked into, go on with --failed",
                explain(&stop)
            );

            (what, false)
        }
    })
}

/// Does this to each subject, and prints what became of it. One that fails doesn't keep
/// the others from it.
fn each(
    states: &[StateDirectory],
    act: impl Fn(&StateDirectory) -> Result<Done, StateError>,
) -> anyhow::Result<ExitCode> {
    let mut status = ExitCode::SUCCESS;

    for state in states {
        let (what, is_done) =
            act(state).unwrap_or_else(|error| (format!("failed: {error}"), false));
        let line = format!("{}: {what}\n", state.subject());
        let printed = output::finish(secrets::blank(&line).as_bytes())?;

        // Once one has failed, it stays at that.
        status = if is_done && status == ExitCode::SUCCESS {
            printed
        } else {
            ExitCode::FAILURE
        };
    }

    Ok(status)
}

pub fn pause(arguments: &PauseArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    each(&arguments.driven.find(environment)?, |state| {
        pause_one(state, arguments.reason.as_deref())
    })
}

pub fn resume(arguments: &ResumeArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    each(&arguments.driven.find(environment)?, |state| {
        resume_one(state, arguments.failed)
    })
}
