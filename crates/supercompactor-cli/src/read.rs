//! `read`: what was added to a store since a cursor.

use std::collections::BTreeSet;
use std::process::ExitCode;

use clap::Args;
use supercompactor::json::Builder;
use supercompactor::json::Value;
use supercompactor::name::Subject;
use supercompactor::secrets;
use supercompactor::store::Query;
use supercompactor::stream::Entry;

use crate::output;
use crate::usage;
use crate::usage::StoreArguments;

#[derive(Args, Debug)]
pub struct ReadArguments {
    #[command(flatten)]
    store: StoreArguments,

    /// The last cursor read.
    #[arg(long, value_name = "CURSOR")]
    since: Option<String>,

    /// The branch to read, whose commits the cursors are [default: the one checked out].
    #[arg(long)]
    branch: Option<String>,

    /// Only this subject's records (repeatable) [default: all].
    #[arg(long, value_parser = usage::parse_subject)]
    subject: Vec<Subject>,
}

/// JSON with an escape for each character that isn't ASCII, as some of them end a line for some
/// programs.
fn escape(json: &str) -> String {
    let mut escaped = String::with_capacity(json.len());

    for character in json.chars() {
        if character.is_ascii() {
            escaped.push(character);
        } else {
            for unit in character.encode_utf16(&mut [0; 2]) {
                escaped.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }

    escaped
}

/// A line of output for a record that was added, or `None` if it isn't JSON.
fn render(entry: &Entry) -> Option<String> {
    let mut line = Builder::default();
    line.text("cursor", &entry.cursor);
    line.add("record", &Value::parse(&entry.line.text)?.to_log());

    Some(escape(&secrets::blank(line.finish().as_str())) + "\n")
}

pub fn run(arguments: &ReadArguments) -> anyhow::Result<ExitCode> {
    let subjects: BTreeSet<Subject> = arguments.subject.iter().cloned().collect();

    let added = arguments.store.open()?.read(Query {
        branch: arguments.branch.as_deref(),
        since: arguments.since.as_deref(),
        subjects: Some(&subjects).filter(|subjects| !subjects.is_empty()),
    })?;

    let lines: String = added.iter().filter_map(render).collect();

    output::finish(lines.as_bytes())
}
