//! `contamination scan`: records what changed of a session's mark.

use std::collections::BTreeSet;
use std::process::ExitCode;

use anyhow::bail;
use clap::Args;
use supercompactor::command_line::CommandLine;
use supercompactor::environment::Environment;
use supercompactor::history::History;
use supercompactor::holding;
use supercompactor::id::Id;
use supercompactor::index::Index;
use supercompactor::marks::Marks;
use supercompactor::name::Subject;
use supercompactor::notice::Listeners;
use supercompactor::notice::Notice;
use supercompactor::record::Record;
use supercompactor::record::Text;
use supercompactor::scan;
use supercompactor::session::SessionError;
use supercompactor::store::Appended;
use supercompactor::time::Moment;

use crate::claude_code::session::DirectoryArguments;
use crate::output;
use crate::usage;
use crate::usage::StoreArguments;

fn parse_audience(text: &str) -> Result<Text, &'static str> {
    Text::parse(text).ok_or("it's empty")
}

/// Which commands are told of a new stop.
#[derive(Args, Debug)]
pub struct ListenerArguments {
    /// A command to run on each new stop, whether it holds the session or not. On stdin, it
    /// gets a JSON object with the subject, the session, the reason, the state, how many stops
    /// there are, when the first and the last were, and whether the session is held. None of
    /// that is the session's text.
    #[arg(long, value_name = "COMMAND", value_parser = CommandLine::parse)]
    on_contamination: Option<CommandLine>,

    /// As --on-contamination, by the names from before marks had reasons: no reason, and
    /// flagged for the state contaminated.
    #[arg(long, value_name = "COMMAND", value_parser = CommandLine::parse)]
    on_flag: Option<CommandLine>,
}

impl ListenerArguments {
    pub fn listeners(&self) -> Listeners {
        Listeners {
            on_contamination: self.on_contamination.clone(),
            on_flag: self.on_flag.clone(),
        }
    }
}

#[derive(Args, Debug)]
pub struct ScanArguments {
    #[command(flatten)]
    store: StoreArguments,

    /// The session's subject.
    #[arg(long, value_parser = usage::parse_subject)]
    subject: Subject,

    /// The session's ID in the desktop app.
    #[arg(long, value_parser = Id::parse)]
    session: Id,

    /// Who the records that it adds are for.
    #[arg(long, default_value = "private", value_parser = parse_audience)]
    audience: Text,

    #[command(flatten)]
    listeners: ListenerArguments,

    #[command(flatten)]
    directories: DirectoryArguments,
}

impl ScanArguments {
    /// The indexes of the session's transcripts, or none if it's on another machine.
    fn read_indexes(&self, environment: &Environment) -> anyhow::Result<Vec<Index>> {
        self.directories
            .read_indexes(environment, &self.session)
            .or_else(|error| match error.downcast_ref() {
                Some(SessionError::NoRecord { .. }) => Ok(Vec::new()),
                _ => Err(error),
            })
    }
}

pub fn run(arguments: &ScanArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let indexes = arguments.read_indexes(environment)?;
    let history = History::of(&indexes);

    let store = arguments.store.open(environment)?;
    let subjects = BTreeSet::from([arguments.subject.clone()]);
    let log = store
        .logs(&subjects)?
        .remove(&arguments.subject)
        .unwrap_or_default();

    // What can't be read of it could have the stops, or a clear.
    if let (_, Some(error)) = log.legible() {
        bail!("{error}");
    }

    let setting = holding::setting(environment);

    if let Err(error) = &setting {
        eprintln!("supercompactor: every mark holds its session: {error}");
    }

    let (subject, audience, now) = (&arguments.subject, &arguments.audience, Moment::now());
    let mut marks = Marks::new(&log, &setting);

    let switch_on = marks
        .unrecorded_switch_on()
        .map(|since| holding::to_record(subject, since, audience, now));

    let change = scan::scan(&mut marks, &arguments.session, &history, now);
    let mark = change
        .as_ref()
        .map(|change| change.mark.to_record(subject, audience, now));

    let records: Vec<Record> = switch_on.into_iter().chain(mark).collect();
    let session = scan::name(&arguments.session);
    let listeners = arguments.listeners.listeners();
    let notice = Notice::new(&store, &listeners, subject, &session);
    let mut printed = String::new();

    if change.is_some_and(|change| change.has_new_stop) {
        notice.prepare()?;
    }

    if !records.is_empty() {
        let Appended { cursor, problems } = store.append(&records)?;
        printed = format!("{cursor}\n");

        for problem in problems {
            eprintln!("supercompactor: {problem:#}");
        }
    }

    // One can be due from before, if what was to deliver it died.
    for problem in notice.deliver(&marks)? {
        eprintln!("supercompactor: {subject}: {problem}");
    }

    output::finish(printed.as_bytes())
}
