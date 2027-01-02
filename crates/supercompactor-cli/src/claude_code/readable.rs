//! `claude-code readable`: whether sessions may be read, for a program that's about to.

use std::process::ExitCode;
use std::sync::Arc;

use chrono::DateTime;
use chrono::SecondsFormat;
use chrono::Utc;
use clap::Args;
use serde::Serialize;
use supercompactor::environment::Environment;
use supercompactor::history::History;
use supercompactor::holding::Holding;
use supercompactor::id::Id;
use supercompactor::log::AllLogs;
use supercompactor::marks::Stopped;
use supercompactor::readable;
use supercompactor::readable::Held;
use supercompactor::readable::Readable;
use supercompactor::secrets;

use crate::claude_code::session::BySubject;
use crate::claude_code::session::DirectoryArguments;
use crate::output;
use crate::usage;
use crate::usage::StoreArguments;

/// The exit status if nothing of a session may be read.
const HELD: u8 = 3;

/// The exit status if only what came since a clear may be read of a session.
const CLEARED: u8 = 4;

/// Whether a session may be read.
#[derive(Serialize)]
struct Answer {
    /// The app's ID for it, or the one that was asked for if that isn't known.
    session: String,

    /// Whether all of it may be. `None` if there's no telling.
    readable: Option<bool>,

    /// Why not all of it may be read, or there's no telling.
    reason: Option<String>,

    /// When a person last cleared it, if what came since may be read.
    since: Option<String>,

    /// Whether a stopped reply is still in the session's own context. `None` if there's no telling.
    in_context: Option<bool>,
}

fn format(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// Why nothing of a session may be read that's held. A clear covers everything, so a line that could
/// be a stop is only named if there's nothing else.
fn explain(session: &Id, held: &Held) -> String {
    let reason = match held.stopped {
        None => "it's held until a person clears it".to_owned(),
        Some(Stopped {
            certain: Some(time),
            ..
        }) => format!(
            "it was stopped at {}, and nobody has cleared that",
            format(time)
        ),
        Some(Stopped { first, .. }) => format!(
            "a line from about {} is a stopped reply or could be one, and nobody has cleared that",
            format(first)
        ),
    };

    // A clear takes the ID that the mark is on.
    if held.id == *session {
        reason
    } else {
        format!("{reason}; the mark is on {}", held.id)
    }
}

impl Answer {
    fn of(session: &Id, history: &History<'_>, readable: Readable<'_>) -> Self {
        let (reason, since) = match readable {
            Readable::Free(permit) => (None, permit.cleared().map(format)),
            Readable::Nothing(held) => (Some(explain(session, &held)), None),
        };

        let only_since = since.as_ref().map(|since| {
            format!(
                "only what came since a person cleared it at {since}, but for a compaction's \
                 summary"
            )
        });

        let reason = reason.or(only_since);

        Self {
            session: session.to_string(),
            readable: Some(reason.is_none()),
            reason,
            since,
            in_context: history.stops().is_in_context,
        }
    }

    /// That there's no telling, because of this error.
    fn unknown(session: &Id, error: &anyhow::Error) -> Self {
        Self {
            session: session.to_string(),
            readable: None,
            reason: Some(format!("{error:#}")),
            since: None,
            in_context: None,
        }
    }

    /// What's printed without `--json`.
    fn to_line(&self) -> String {
        let answer = match (self.readable, &self.since) {
            (Some(true), _) => "yes",
            (Some(false), Some(_)) => "in part",
            (Some(false), None) => "no",
            (None, _) => "no telling",
        };

        let reason = self.reason.iter().map(|reason| format!(", {reason}"));

        format!("{}: {answer}{}\n", self.session, reason.collect::<String>())
    }
}

#[derive(Args, Debug)]
pub struct ReadableArguments {
    /// The sessions' IDs in the desktop app, or those of their transcripts.
    #[arg(value_name = "SESSION", value_parser = Id::parse, conflicts_with = "subject")]
    sessions: Vec<Id>,

    #[command(flatten)]
    subject: BySubject,

    #[command(flatten)]
    directories: DirectoryArguments,

    #[command(flatten)]
    store: StoreArguments,

    /// Print a JSON list with what's known of each session, in the order given.
    ///
    /// session is the app's ID for it, or the one given if that isn't known.
    /// readable is true if all of it may be read, false if not, and null if there's no telling.
    /// reason says why it isn't true. since is when a person cleared the session, if what came
    /// since may be read, except for entries with isCompactSummary. in_context says whether a reply
    /// that was stopped in the session is still in what its model reads, so that the next one may
    /// be stopped too until somebody rewinds it. It's null if there's no telling, and a subagent's
    /// replies don't count.
    #[arg(long)]
    json: bool,
}

impl ReadableArguments {
    fn ask(
        &self,
        environment: &Environment,
        id: &Id,
        logs: &AllLogs,
        holding: &Holding,
    ) -> anyhow::Result<Answer> {
        let (session, indexes) = self.directories.read_indexes(environment, id)?;
        let transcripts = self
            .directories
            .records(environment)?
            .list()
            .transcript_ids(&session.id)?;
        let history = History::of(&indexes);

        let readable =
            readable::readable_by_any(Some(logs), holding, &session.id, &transcripts, &history)?;

        Ok(Answer::of(&session.id, &history, readable))
    }

    /// Reads the logs of the store, and since when they have marked sessions held.
    fn read_store(&self, environment: &Environment) -> anyhow::Result<(Arc<AllLogs>, Holding)> {
        let logs = self.store.open(environment)?.all_logs()?;
        let holding = usage::read_holding(environment, &logs);

        Ok((logs, holding))
    }

    /// Asks for each session. What can't be told of one doesn't keep the others from being.
    fn ask_all(&self, environment: &Environment) -> anyhow::Result<Vec<Answer>> {
        let sessions = if self.sessions.is_empty() {
            vec![self.subject.read_session(environment)?]
        } else {
            self.sessions.clone()
        };
        let store = self.read_store(environment);

        Ok(sessions
            .iter()
            .map(|session| match &store {
                Ok((logs, holding)) => self
                    .ask(environment, session, logs, holding)
                    .unwrap_or_else(|error| Answer::unknown(session, &error)),
                Err(error) => Answer::unknown(session, error),
            })
            .collect())
    }
}

/// The exit status that says why not all of every session may be read, or `None` if it may.
fn refuse(answers: &[Answer]) -> Option<ExitCode> {
    let is_any = |readable| answers.iter().any(|answer| answer.readable == readable);

    let is_any_held = answers
        .iter()
        .any(|answer| answer.readable == Some(false) && answer.since.is_none());

    if is_any(None) {
        Some(ExitCode::FAILURE)
    } else if is_any_held {
        Some(ExitCode::from(HELD))
    } else if is_any(Some(false)) {
        Some(ExitCode::from(CLEARED))
    } else {
        None
    }
}

pub fn run(arguments: &ReadableArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let answers = arguments.ask_all(environment)?;

    let output = if arguments.json {
        output::render_json(&serde_json::to_string(&answers)?)
    } else {
        let lines: String = answers.iter().map(Answer::to_line).collect();

        secrets::blank(&lines)
    };

    let done = output::finish(output.as_bytes())?;

    Ok(refuse(&answers).unwrap_or(done))
}
