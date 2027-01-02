//! `contamination clear` and `contamination hold`: what a person decides on a mark.

use std::io;
use std::io::IsTerminal as _;
use std::process::ExitCode;

use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::id::Id;
use supercompactor::marks::Decision;
use supercompactor::marks::Marks;
use supercompactor::marks::Signature;
use supercompactor::marks::Target;
use supercompactor::name::Slug;
use supercompactor::name::Subject;
use supercompactor::record::OneLine;
use supercompactor::record::Text;
use supercompactor::scan;
use supercompactor::session::Records;
use supercompactor::session::SessionError;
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

    /// The session's ID as the list of marks has it, or that of one of its transcripts.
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

/// The session whose mark names the transcript `given`, as it does if a reply was stopped there.
/// What was stopped elsewhere has a word in place of a transcript, which is nobody's ID.
fn find_by_transcript(subject: &Subject, given: &Text, marks: &Marks<'_>) -> anyhow::Result<Text> {
    let sessions: Vec<&Text> = marks
        .sessions()
        .into_iter()
        .filter(|session| {
            marks
                .transcripts(session)
                .any(|named| named == given && !named.is_unknown())
        })
        .collect();
    let given = given.as_str();

    match sessions[..] {
        [session] => Ok(session.clone()),
        [] => Err(anyhow::anyhow!(
            "{subject} has no mark on {given}, and this computer knows no session by that ID: if \
             it's a transcript's, pass the session's own"
        )),
        _ => {
            let sessions: Vec<&str> = sessions.into_iter().map(Text::as_str).collect();

            Err(anyhow::anyhow!(
                "{given} is a transcript of several sessions, so say which one: {}",
                sessions.join(", ")
            ))
        }
    }
}

/// The name that the session's mark has for it. That's the one given if there's such a mark, as the
/// session can be another computer's.
fn name(
    environment: &Environment,
    subject: &Subject,
    given: &Text,
    marks: &Marks<'_>,
) -> anyhow::Result<Text> {
    let is_name = marks.is_marked(given);
    let id = Id::parse(given.as_str()).ok().filter(|_| !is_name);

    // Without a home directory, there are no records.
    let records = Records::of(environment).ok();

    match id
        .zip(records)
        .map(|(id, records)| records.list().identify(&id))
    {
        Some(Ok(session)) => Ok(scan::name(&session.id)),
        Some(Err(error)) if !matches!(error, SessionError::NoRecord { .. }) => Err(error)?,
        _ if is_name => Ok(given.clone()),
        _ => find_by_transcript(subject, given, marks),
    }
}

pub fn run(
    arguments: &DecideArguments,
    decision: Decision,
    environment: &Environment,
) -> anyhow::Result<ExitCode> {
    let by = person(arguments)?;
    let store = arguments.store.open(environment)?;

    // Until the decision is in the store, nothing else can come in that it doesn't know of.
    let locked = store.lock()?;

    let logs = store.all_logs()?;
    let holding = usage::read_holding(environment, &logs);
    let log = logs.log(&arguments.subject);

    // What's missing could be a mark.
    log.whole()?;

    let signature = Signature {
        by,
        branch: &store.branch()?,
        now: Moment::now(),
    };

    let marks = Marks::new(&log, &holding);

    let target = Target {
        subject: arguments.subject.clone(),
        session: name(environment, &arguments.subject, &arguments.session, &marks)?,
        reason: arguments.reason.clone(),
        seen: arguments.seen.clone(),
        since: arguments.since,
    };

    let records = marks.decide(&target, decision, signature)?;
    let appended = locked.append(&records)?;

    if decision == Decision::Hold && marks.switched_on().is_none() {
        eprintln!("supercompactor: nothing is held yet, as no setting says since when to");
    }

    output::finish_append(&appended)
}
