//! `contamination scan`: records what changed of a session's mark.

use std::process::ExitCode;

use clap::Args;
use supercompactor::command_line::CommandLine;
use supercompactor::environment::Environment;
use supercompactor::history::History;
use supercompactor::holding;
use supercompactor::id::Id;
use supercompactor::index::Index;
use supercompactor::name::Subject;
use supercompactor::notice::Listeners;
use supercompactor::record::Text;
use supercompactor::scan::recorder::Recorded;
use supercompactor::scan::recorder::Recorder;
use supercompactor::session::Session;
use supercompactor::session::SessionError;

use crate::claude_code::session::DirectoryArguments;
use crate::output;
use crate::states::StatesArguments;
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
        Listeners::new(self.on_contamination.clone(), self.on_flag.clone())
    }
}

#[derive(Args, Debug)]
pub struct ScanArguments {
    #[command(flatten)]
    store: StoreArguments,

    /// The session's subject.
    #[arg(long, value_parser = usage::parse_subject)]
    subject: Subject,

    /// The session's ID in the desktop app, or that of one of its transcripts [default: the one
    /// that the subject's state directory names].
    #[arg(long, value_parser = Id::parse)]
    session: Option<Id>,

    #[command(flatten)]
    states: StatesArguments,

    /// Who the records that it adds are for.
    #[arg(long, default_value = "private", value_parser = parse_audience)]
    audience: Text,

    #[command(flatten)]
    listeners: ListenerArguments,

    #[command(flatten)]
    directories: DirectoryArguments,
}

impl ScanArguments {
    /// The ID of the session that's asked for, by whichever name.
    fn id(&self, environment: &Environment) -> anyhow::Result<Id> {
        match &self.session {
            Some(id) => Ok(id.clone()),
            None => self.states.read_session(environment, &self.subject),
        }
    }

    /// Whether nothing on this machine goes by this ID, neither a session nor a transcript,
    /// whatever has become of its file.
    fn is_elsewhere(&self, environment: &Environment, id: &Id) -> anyhow::Result<bool> {
        let records = self.directories.records(environment)?.list();
        let listing = self.directories.projects(environment)?.list()?;
        let transcript = listing.find(id)?;

        Ok(
            matches!(records.find(id), Err(SessionError::NoRecord { .. }))
                && !records.have_transcript(id)?
                && transcript.path.is_none()
                && transcript.subagents.is_empty(),
        )
    }

    /// The indexes of the transcripts of the session that `id` means, or none if that's on another
    /// machine.
    fn read_indexes(
        &self,
        environment: &Environment,
        id: &Id,
        session: anyhow::Result<Session>,
    ) -> anyhow::Result<Vec<Index>> {
        match session {
            Ok(session) => self.directories.read_transcripts(environment, &session),
            Err(_) if self.is_elsewhere(environment, id)? => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }
}

/// Says on stderr what went wrong beside what was asked for.
fn report(subject: &Subject, problem: impl Into<anyhow::Error>) {
    eprintln!("supercompactor: {subject}: {:#}", problem.into());
}

pub fn run(arguments: &ScanArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let subject = &arguments.subject;
    let listeners = arguments.listeners.listeners();
    let setting = holding::setting(environment);
    let store = arguments.store.open(environment)?;
    let id = arguments.id(environment)?;
    let session = arguments.directories.identify(environment, &id);

    // Its marks go by the app's ID.
    let session_id = session.as_ref().map_or(&id, |session| &session.id).clone();
    let mut recorder = Recorder::new(
        &store,
        &listeners,
        subject,
        &session_id,
        &arguments.audience,
        &setting,
    );

    let recorded = arguments
        .read_indexes(environment, &id, session)
        .and_then(|indexes| Ok(recorder.record(&History::of(&indexes), None)?));
    let (recorded, failure) = match recorded {
        Ok(recorded) => (recorded, None),
        Err(error) => (Recorded::default(), Some(error)),
    };

    if let Some(doubt) = &recorded.doubt {
        usage::warn(doubt);
    }

    for problem in recorded.problems {
        report(subject, problem);
    }

    let cursor = recorded.cursor.map(|cursor| cursor + "\n");
    let printed = output::finish(cursor.unwrap_or_default().as_bytes());

    // What was due before needs neither the transcripts nor anything to be added.
    for problem in recorder.deliver(&|| false)? {
        report(subject, problem);
    }

    failure.map_or(printed, Err)
}
