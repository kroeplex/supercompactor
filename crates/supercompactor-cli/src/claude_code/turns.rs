//! `claude-code turns`: what was said in a session, for a model that summarizes it.

use std::fmt::Write as _;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::ExitCode;

use chrono::DateTime;
use chrono::Utc;
use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::history::History;
use supercompactor::holding;
use supercompactor::index::message::MessageId;
use supercompactor::name::Subject;
use supercompactor::readable;
use supercompactor::readable::Logs;
use supercompactor::readable::Readable;
use supercompactor::store::Store;
use supercompactor::time;
use supercompactor::turns;
use supercompactor::turns::Request;
use supercompactor::turns::Turns;

use crate::claude_code::session::SessionArguments;
use crate::output;

/// The variable that says where the store is.
const STORE: &str = "SUPERCOMPACTOR_STORE";

fn parse_time(text: &str) -> Result<DateTime<Utc>, &'static str> {
    time::parse(text).ok_or("not a time with a timezone, such as 2026-12-01T00:00:00Z")
}

fn parse_subject(text: &str) -> Result<Subject, &'static str> {
    Subject::parse(text).ok_or("not a subject's ID")
}

#[derive(Args, Debug)]
pub struct TurnsArguments {
    #[command(flatten)]
    session: SessionArguments,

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

    /// The store's directory [default: $SUPERCOMPACTOR_STORE].
    #[arg(long, value_name = "DIR")]
    store: Option<PathBuf>,

    /// The session's subject. Its log in the store says since when marked sessions are held, and
    /// whether this one is, if no log has a mark on it. Without it, all logs do.
    #[arg(long, value_parser = parse_subject)]
    subject: Option<Subject>,
}

impl TurnsArguments {
    /// Reads what may be printed of the session, by the store if there's one.
    fn judge<'a>(
        &self,
        environment: &Environment,
        history: &'a History<'a>,
    ) -> anyhow::Result<Readable<'a>> {
        let setting = holding::setting(environment);
        let store = self.store.clone().or_else(|| environment.path(STORE));
        let session = &self.session.id;

        if let Err(error) = &setting {
            eprintln!("supercompactor: every mark holds its session: {error}");
        }

        let readable = if let Some(store) = store {
            let store = Store::open(&store)?;
            let subjects = store.subjects()?;
            let logs = store.logs(&subjects)?;
            let logs = Logs::of(session, &logs, self.subject.as_ref());

            readable::readable(Some(&logs), &setting, session, history)
        } else {
            readable::readable(None, &setting, session, history)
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
    let indexes = arguments.session.read_indexes(environment)?;
    let history = History::of(&indexes);

    let output = match arguments.judge(environment, &history)? {
        Readable::Free(permit) => {
            let request = Request {
                after: arguments.after.as_deref().map(MessageId::of),
                since: arguments.from,
                until: arguments.until,
                cleared: permit.cleared(),
                max_chars: arguments.max_chars.map(NonZeroUsize::get),
            };

            render(&turns::read(permit.history(), &request)?)
        }
        Readable::Nothing(stopped) => {
            let stopped = stopped.map_or("an unknown time".to_owned(), |time| time.to_rfc3339());

            format!(
                "[flagged: stopped at {stopped}; nothing of this session is printed until a person \
                 clears the flag]\n"
            )
        }
    };

    output::finish(output.as_bytes())
}
