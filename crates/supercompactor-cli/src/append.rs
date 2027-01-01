//! `append`: adds records to a store.

use std::io;
use std::io::Read as _;
use std::process::ExitCode;

use anyhow::Context as _;
use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::name::Subject;
use supercompactor::record::Record;
use supercompactor::secrets;
use supercompactor::store::Appended;
use supercompactor::time::Moment;

use crate::output;
use crate::usage;
use crate::usage::StoreArguments;
use crate::usage::UsageError;

#[derive(Args, Debug)]
pub struct AppendArguments {
    #[command(flatten)]
    store: StoreArguments,

    /// The subject of records that name none. Those that do have to name this one.
    #[arg(long, value_parser = usage::parse_subject)]
    subject: Option<Subject>,
}

/// The new record that a line of the input is.
fn read_line(line: &[u8], subject: Option<&Subject>, now: Moment) -> Result<Record, String> {
    let line = str::from_utf8(line).map_err(|error| error.to_string())?;

    Record::read_new(&secrets::blank(line), subject, now).map_err(|error| error.to_string())
}

/// The records that the lines of `input` are, without the blank ones.
fn read(input: &[u8], subject: Option<&Subject>, now: Moment) -> Result<Vec<Record>, UsageError> {
    let records: Vec<Record> = input
        .split(|&byte| byte == b'\n')
        .enumerate()
        .filter(|(_, line)| !line.trim_ascii().is_empty())
        .map(|(index, line)| {
            read_line(line, subject, now)
                .map_err(|problem| UsageError(format!("line {}: {problem}", index + 1)))
        })
        .collect::<Result<_, _>>()?;

    if records.is_empty() {
        Err(UsageError("no records on stdin".to_owned()))?;
    }

    Ok(records)
}

pub fn run(arguments: &AppendArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let mut input = Vec::new();
    io::stdin()
        .read_to_end(&mut input)
        .context("reading stdin")?;

    let records = read(&input, arguments.subject.as_ref(), Moment::now())?;
    let Appended { cursor, problems } = arguments.store.open(environment)?.append(&records)?;

    // The records are in the store, so none of these makes the command fail.
    for problem in problems {
        eprintln!("supercompactor: {problem}");
    }

    output::finish(format!("{cursor}\n").as_bytes())
}
