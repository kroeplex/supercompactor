//! `claude-code readable`: whether sessions may be read, for a program that's about to.

use std::process::ExitCode;

use chrono::DateTime;
use chrono::SecondsFormat;
use chrono::Utc;
use clap::Args;
use serde::Serialize;
use supercompactor::environment::Environment;
use supercompactor::history::History;
use supercompactor::history::stops::SessionStops;
use supercompactor::holding::Holding;
use supercompactor::id::Id;
use supercompactor::log::AllLogs;
use supercompactor::readable;
use supercompactor::readable::Readable;
use supercompactor::secrets;

use crate::claude_code::session::DirectoryArguments;
use crate::output;
use crate::usage::StoreArguments;

/// The exit status if a session may not be read.
const HELD: u8 = 3;

#[derive(Args, Debug)]
pub struct ReadableArguments {
    /// The sessions' IDs in the desktop app.
    #[arg(value_name = "SESSION", required = true, value_parser = Id::parse)]
    sessions: Vec<Id>,

    #[command(flatten)]
    directories: DirectoryArguments,

    #[command(flatten)]
    store: StoreArguments,

    /// Print a JSON list with what's known of each session.
    ///
    /// readable is true, false, or null if there's no telling, and reason says why if it isn't
    /// true. since is when a person last cleared the session: what's from before may not be read.
    /// in_context says whether a stopped reply is still in what a model reads, and is null if
    /// there's no telling.
    #[arg(long)]
    json: bool,
}

/// Whether a session may be read.
#[derive(Serialize)]
struct Answer<'a> {
    session: &'a str,

    /// `None` if there's no telling.
    readable: Option<bool>,

    /// Why it may not be read, or there's no telling.
    reason: Option<String>,

    /// When a person last cleared it, if it may be read. What's from before that may not.
    since: Option<String>,

    /// Whether a stopped reply is still in what a model reads, the session's or a subagent's.
    /// `None` if there's no telling, as for a line that can't be read.
    in_context: Option<bool>,
}

fn format(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// Whether a stopped reply is still in what a model reads, if that can be told.
fn is_in_context(stops: &SessionStops) -> Option<bool> {
    let is_any_a_line = stops.stops.iter().any(|stop| stop.stop.id.is_none());

    (stops.is_reply_live || !is_any_a_line).then_some(stops.is_reply_live)
}

/// Why a held session may not be read, with the time of its first stop if that's known.
fn explain(stopped: Option<DateTime<Utc>>) -> String {
    stopped.map(format).map_or_else(
        || "it's held until a person clears it".to_owned(),
        |stopped| format!("it was stopped at {stopped}, and nobody has cleared that"),
    )
}

impl<'a> Answer<'a> {
    fn of(session: &'a Id, history: &History<'_>, readable: Readable<'_>) -> Self {
        let (reason, since) = match readable {
            Readable::Free(permit) => (None, permit.cleared()),
            Readable::Nothing(stopped) => (Some(explain(stopped)), None),
        };

        Self {
            session: session.as_str(),
            readable: Some(reason.is_none()),
            reason,
            since: since.map(format),
            in_context: is_in_context(&history.stops()),
        }
    }

    /// That there's no telling, because of this error.
    fn unknown(session: &'a Id, error: &anyhow::Error) -> Self {
        Self {
            session: session.as_str(),
            readable: None,
            reason: Some(format!("{error:#}")),
            since: None,
            in_context: None,
        }
    }

    /// What's printed without `--json`.
    fn to_line(&self) -> String {
        let answer = match self.readable {
            Some(true) => "yes",
            Some(false) => "no",
            None => "no telling",
        };
        let since = self
            .since
            .as_ref()
            .map(|since| format!("what came since {since}"));
        let details = since.as_ref().or(self.reason.as_ref());

        details.map_or_else(
            || format!("{}: {answer}\n", self.session),
            |details| format!("{}: {answer}, {details}\n", self.session),
        )
    }
}

impl ReadableArguments {
    fn ask<'a>(
        &self,
        environment: &Environment,
        session: &'a Id,
        logs: Option<&AllLogs>,
        holding: &Holding,
    ) -> anyhow::Result<Answer<'a>> {
        let indexes = self.directories.read_indexes(environment, session)?;
        let history = History::of(&indexes);
        let readable = readable::readable(logs, holding, session, &history)?;

        Ok(Answer::of(session, &history, readable))
    }

    /// Asks for each session. One that can't be told doesn't keep the others from being.
    fn ask_all(
        &self,
        environment: &Environment,
        logs: Option<&AllLogs>,
        holding: &Holding,
    ) -> Vec<Answer<'_>> {
        self.sessions
            .iter()
            .map(|session| {
                self.ask(environment, session, logs, holding)
                    .unwrap_or_else(|error| Answer::unknown(session, &error))
            })
            .collect()
    }
}

pub fn run(arguments: &ReadableArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let answers = arguments.store.judge(environment, |logs, holding| {
        arguments.ask_all(environment, logs, holding)
    })?;

    let output = if arguments.json {
        output::render_json(&serde_json::to_string(&answers)?)
    } else {
        let lines: String = answers.iter().map(Answer::to_line).collect();

        secrets::blank(&lines)
    };

    let status = output::finish(output.as_bytes())?;
    let is_any = |readable| answers.iter().any(|answer| answer.readable == readable);

    Ok(if is_any(None) {
        ExitCode::FAILURE
    } else if is_any(Some(false)) {
        ExitCode::from(HELD)
    } else {
        status
    })
}
