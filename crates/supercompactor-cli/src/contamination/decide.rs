//! `contamination clear` and `contamination hold`: what a person decides on a mark.

use std::io;
use std::io::IsTerminal as _;
use std::process::ExitCode;

use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::marks::Decision;
use supercompactor::marks::Marks;
use supercompactor::marks::Signature;
use supercompactor::marks::Target;
use supercompactor::name::Slug;
use supercompactor::name::Subject;
use supercompactor::record::OneLine;
use supercompactor::record::Text;
use supercompactor::time::Moment;

use crate::output;
use crate::usage;
use crate::usage::StoreArguments;
use crate::usage::UsageError;

/// Who decides at a terminal.
const TERMINAL: &str = "terminal";

fn parse_session(text: &str) -> Result<Text, &'static str> {
    Text::parse(text).ok_or("not a session's ID")
}

fn parse_reason(text: &str) -> Result<Slug, &'static str> {
    Slug::parse(text).ok_or("not a reason")
}

fn parse_person(text: &str) -> Result<OneLine, &'static str> {
    Text::parse(text)
        .and_then(OneLine::new)
        .ok_or("not a name on one line")
}

fn parse_digest(text: &str) -> Result<Text, &'static str> {
    Text::parse(text).ok_or("not a mark's digest")
}

fn parse_time(text: &str) -> Result<Moment, &'static str> {
    Moment::parse(text).ok_or("not a time with a timezone")
}

#[derive(Args, Debug)]
pub struct DecideArguments {
    #[command(flatten)]
    store: StoreArguments,

    /// The subject whose session it is.
    #[arg(long, value_parser = usage::parse_subject)]
    subject: Subject,

    /// The session's ID.
    #[arg(long, value_parser = parse_session)]
    session: Text,

    /// What the mark is for, if the session has several that stand.
    #[arg(long, value_parser = parse_reason)]
    reason: Option<Slug>,

    /// Who decides, for a program that passes on what a person did, such as press a button.
    /// Without it, stdin has to be a terminal.
    #[arg(long, value_parser = parse_person)]
    by: Option<OneLine>,

    /// Refuse unless the list of marks still gives this one this digest, so that the person has
    /// seen all that it's for.
    #[arg(long, value_name = "DIGEST", value_parser = parse_digest)]
    seen: Option<Text>,

    /// Refuse unless the list of marks still has this one with this time as its since. Only --seen
    /// also notices a stop that another machine recorded before then.
    #[arg(long, value_name = "TIME", value_parser = parse_time)]
    since: Option<Moment>,
}

/// Who decides.
fn person(arguments: &DecideArguments) -> Result<OneLine, UsageError> {
    let at_terminal = || {
        parse_person(TERMINAL)
            .ok()
            .filter(|_| io::stdin().is_terminal())
    };

    arguments.by.clone().or_else(at_terminal).ok_or_else(|| {
        UsageError(
            "a person decides on a mark: run this in a terminal, or say who with --by".to_owned(),
        )
    })
}

pub fn run(
    arguments: &DecideArguments,
    decision: Decision,
    environment: &Environment,
) -> anyhow::Result<ExitCode> {
    let by = person(arguments)?;
    let store = arguments.store.open(environment)?;

    let target = Target {
        subject: arguments.subject.clone(),
        session: arguments.session.clone(),
        reason: arguments.reason.clone(),
        seen: arguments.seen.clone(),
        since: arguments.since,
    };

    // Until the decision is in the store, nothing else can come in that it doesn't know of.
    let locked = store.lock()?;

    let subjects = store.subjects()?;
    let mut logs = store.logs(&subjects)?;
    let holding = usage::read_holding(environment, logs.values());
    let log = logs.remove(&target.subject).unwrap_or_default();

    // What's missing could be a mark.
    log.whole()?;

    let signature = Signature {
        by,
        branch: &store.branch()?,
        now: Moment::now(),
    };

    let marks = Marks::new(&log, &holding);
    let records = marks.decide(&target, decision, signature)?;
    let appended = locked.append(&records)?;

    if decision == Decision::Hold && marks.switched_on().is_none() {
        eprintln!("supercompactor: nothing is held yet, as no setting says since when to");
    }

    output::finish_append(&appended)
}
