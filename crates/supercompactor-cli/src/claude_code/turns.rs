//! `claude-code turns`: what was said in a session, for a model that summarizes it.

use std::fmt::Write as _;
use std::num::NonZeroUsize;
use std::process::ExitCode;

use chrono::DateTime;
use chrono::Utc;
use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::history::History;
use supercompactor::holding::Holding;
use supercompactor::id::Id;
use supercompactor::index::message::MessageId;
use supercompactor::readable;
use supercompactor::readable::Readable;
use supercompactor::time;
use supercompactor::turns;
use supercompactor::turns::Request;
use supercompactor::turns::Turns;

use crate::claude_code::session::BySubject;
use crate::claude_code::session::DirectoryArguments;
use crate::output;
use crate::usage;
use crate::usage::StoreArguments;

fn parse_time(text: &str) -> Result<DateTime<Utc>, &'static str> {
    time::parse(text).ok_or("not a time with a timezone, such as 2026-12-01T00:00:00Z")
}

#[derive(Args, Debug)]
pub struct TurnsArguments {
    /// The session's ID in the desktop app, or that of one of its transcripts. --subject makes no
    /// difference beside it.
    #[arg(value_name = "SESSION", value_parser = Id::parse)]
    id: Option<Id>,

    #[command(flatten)]
    subject: BySubject,

    #[command(flatten)]
    directories: DirectoryArguments,

    /// The last message read.
    #[arg(long, value_name = "UUID")]
    after: Option<String>,

    /// Keep only messages at or after this time, such as 2026-12-01T00:00:00Z, and read all the
    /// session's transcripts.
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    from: Option<DateTime<Utc>>,

    /// Keep only messages before this time.
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    until: Option<DateTime<Utc>>,

    /// Stop at a turn's end once the output would pass this many characters, and say that
    /// there's more.
    #[arg(long, value_name = "N")]
    max_chars: Option<NonZeroUsize>,

    #[command(flatten)]
    store: StoreArguments,
}

impl TurnsArguments {
    /// Reads what may be printed of the session, by the store if there's one.
    fn judge<'a>(
        &self,
        environment: &Environment,
        session: &Id,
        history: &'a History<'a>,
    ) -> anyhow::Result<Readable<'a>> {
        let transcripts = self
            .directories
            .records(environment)?
            .list()
            .transcript_ids(session)?;

        let readable = if let Some(store) = self.store.open_any(environment)? {
            let logs = store.all_logs()?;
            let holding = usage::read_holding(environment, &logs);

            readable::readable_by_any(Some(&logs), &holding, session, &transcripts, history)
        } else {
            let holding = Holding::without_store(&usage::read_setting(environment));

            readable::readable_by_any(None, &holding, session, &transcripts, history)
        };

        Ok(readable?)
    }
}

/// What's printed of a session that may be read.
fn render(turns: &Turns) -> String {
    let mut output: String = turns.texts.iter().map(|text| format!("{text}\n")).collect();

    if turns.more {
        output.push_str("[--max-chars reached; more to read]\n");
    }

    if let Some(cursor) = &turns.cursor {
        writeln!(output, "next: --after {cursor}").unwrap();
    }

    output
}

pub fn run(arguments: &TurnsArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let id = arguments.subject.id(environment, arguments.id.as_ref())?;
    let (session, indexes) = arguments.directories.read_indexes(environment, &id)?;
    let history = History::of(&indexes);

    let output = match arguments.judge(environment, &session.id, &history)? {
        Readable::Free(permit) => {
            let request = Request {
                after: arguments.after.as_deref().map(MessageId::of),
                since: arguments.from,
                until: arguments.until,
                max_chars: arguments.max_chars.map(NonZeroUsize::get),
            };

            render(&turns::read(permit, &request)?)
        }
        Readable::Nothing(held) => {
            let stopped = held
                .stopped
                .map_or("an unknown time".to_owned(), |stopped| {
                    stopped.first.to_rfc3339()
                });

            format!(
                "[flagged: stopped at {stopped}; nothing of this session is printed until a person \
                 clears the flag]\n"
            )
        }
    };

    output::finish(output.as_bytes())
}
