//! `claude-code turns`: what was said in a session, for a model that summarizes it.

use std::collections::BTreeSet;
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
use supercompactor::log::Log;
use supercompactor::marks::Doubt;
use supercompactor::marks::Marks;
use supercompactor::marks::Verdict;
use supercompactor::name::Subject;
use supercompactor::scan;
use supercompactor::store::Store;
use supercompactor::time;
use supercompactor::time::Moment;
use supercompactor::turns;
use supercompactor::turns::Request;
use supercompactor::turns::Turns;

use crate::claude_code::SessionArgs;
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
pub struct TurnsArgs {
    #[command(flatten)]
    session: SessionArgs,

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

    /// The session's subject, whose records in the store say whether the session is held.
    /// Without it, any stopped reply in the transcripts holds it.
    #[arg(long, value_parser = parse_subject)]
    subject: Option<Subject>,
}

impl TurnsArgs {
    /// The log of the session's subject, if that's given, and a store to find it in.
    fn log(&self, environment: &Environment) -> anyhow::Result<Option<Log>> {
        let store = self.store.clone().or_else(|| environment.path(STORE));

        let log = match self.subject.clone().zip(store) {
            Some((subject, store)) => {
                let subjects = BTreeSet::from([subject]);
                let logs = Store::open(&store)?.logs(&subjects)?;

                Some(logs.into_values().next().unwrap_or_default())
            }
            None => None,
        };

        Ok(log)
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

pub fn run(args: &TurnsArgs) -> anyhow::Result<ExitCode> {
    let environment = Environment::current();
    let indexes = args.session.indexes()?;
    let history = History::of(&indexes);

    let setting = holding::setting(&environment);
    let log = args.log(&environment)?;

    // Without the store, there's no telling what a person decided, so any stop holds.
    let is_in_doubt = log.is_none()
        && !matches!(setting, Ok(None))
        && history
            .stops()
            .stops
            .iter()
            .any(|stop| stop.stop.id.is_some());

    let log = log.unwrap_or_default();
    let mut marks = Marks::new(&log, &setting);
    let session = scan::name(&args.session.session);

    // What's found is only judged here. A scan records it.
    let _ = scan::scan(&mut marks, &args.session.session, &history, Moment::now());

    let readable_from = match marks.judge(&session) {
        Verdict::Held {
            doubt: Some(Doubt::Log(error)),
        } => anyhow::bail!("there's no telling whether the session is held: {error}"),
        Verdict::Held { .. } => None,
        Verdict::Free { from } => (!is_in_doubt).then_some(from),
    };

    if let Err(error) = &setting {
        eprintln!("supercompactor: every mark holds its session: {error}");
    }

    let output = match readable_from {
        Some(from) => {
            let request = Request {
                after: args.after.as_deref().map(MessageId::of),
                since: args.from.max(from),
                until: args.until,
                max_chars: args.max_chars.map(NonZeroUsize::get),
            };

            render(&turns::read(&history, &request)?)
        }
        None => {
            let stopped = marks
                .first_stop(&session)
                .map_or("an unknown time".to_owned(), |time| time.to_rfc3339());

            format!(
                "[flagged: stopped at {stopped}; nothing of this session is printed until a person \
                 clears the flag]\n"
            )
        }
    };

    output::finish(output.as_bytes())
}
