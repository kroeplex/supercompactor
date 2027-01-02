//! `log`: all of a subject's records, for a program that shows what became of things.

use std::process::ExitCode;

use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::json::Builder;
use supercompactor::json::Json;
use supercompactor::json::Value;
use supercompactor::log::LogLine;
use supercompactor::name::Subject;
use supercompactor::session::Records;
use supercompactor::view::HeldSessions;
use supercompactor::view::Showing;
use supercompactor::view::Showings;

use crate::output;
use crate::usage;
use crate::usage::StoreArguments;
use crate::usage::SubjectArguments;

#[derive(Args, Debug)]
pub struct LogArguments {
    #[command(flatten)]
    store: StoreArguments,

    #[command(flatten)]
    subjects: SubjectArguments,
}

/// What's printed of a line of `subject`'s log. One that may not be shown says only where it is, and
/// its name, which is all that a program can find what it got of it before by.
fn to_json(subject: &Subject, line: &LogLine, showing: &Showing) -> Json {
    let record = match showing {
        Showing::Stored => Value::parse(&line.text).map(Value::to_log),
        Showing::Instead(record) => Some(record.to_json()),
        Showing::Hidden | Showing::Untold => None,
    };

    let unreadable = line.record.as_ref().err();
    let problem = unreadable.filter(|_| record.is_some()).map(|unreadable| {
        let invalid = unreadable.invalid();
        let mut json = Builder::default();
        json.text("field", &invalid.field);
        json.text("message", invalid.problem);

        json.finish()
    });

    let mut json = Builder::default();
    json.text("subject", subject.as_str());
    json.text("branch", &line.place.log.branch);
    json.add("line", &Json::number(line.place.line));
    json.text("name", &line.name());
    json.add("hidden", &Json::boolean(record.is_none()));
    json.add("record", &record.unwrap_or_else(Json::null));
    json.add("problem", &problem.unwrap_or_else(Json::null));

    json.finish()
}

pub fn run(arguments: &LogArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let store = arguments.store.open(environment)?;
    let subjects = arguments.subjects.of(&store)?;
    let logs = store.all_logs()?;
    let holding = usage::read_holding(environment, &logs);
    let held = HeldSessions::of(&logs, &holding, &Records::of(environment)?.list())?;
    let mut output = String::new();

    for subject in &subjects {
        if let Some(log) = logs.get(subject) {
            let Showings { lines, doubt } = Showings::new(subject, log, &held)?;

            // Whoever goes by it would take what's hidden in case for what was held.
            doubt.map_or(Ok(()), Err)?;

            for (line, showing) in lines {
                output += &output::render_json(to_json(subject, line, &showing).as_str());
            }
        }
    }

    output::finish(output.as_bytes())
}
