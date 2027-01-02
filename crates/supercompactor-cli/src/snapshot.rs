//! `snapshot`: how each subject stands, for a person or for a model's prompt.

use std::collections::BTreeSet;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::json::Json;
use supercompactor::log::Log;
use supercompactor::name::Subject;
use supercompactor::record::Kind;
use supercompactor::record::Text;
use supercompactor::secrets;
use supercompactor::session::Records;
use supercompactor::snapshot::Snapshot;
use supercompactor::snapshot::TopicState;
use supercompactor::store::Store;
use supercompactor::view::HeldSessions;
use supercompactor::view::View;

use crate::output;
use crate::usage;
use crate::usage::StoreArguments;
use crate::usage::SubjectArguments;

fn parse_audience(text: &str) -> Result<Text, &'static str> {
    Text::parse(text).ok_or("not an audience")
}

#[derive(Args, Debug)]
pub struct SnapshotArguments {
    #[command(flatten)]
    store: StoreArguments,

    #[command(flatten)]
    subjects: SubjectArguments,

    /// Count only records for this audience (repeatable) [default: all].
    #[arg(long, value_parser = parse_audience)]
    audience: Vec<Text>,

    /// Print JSON.
    #[arg(long)]
    json: bool,
}

/// Reads what may be shown of a subject. It fails if something is only left out in case, as
/// nobody could tell from a snapshot that it's missing.
fn read_view(subject: Subject, log: &Log, held: &HeldSessions) -> anyhow::Result<View> {
    let view = View::new(subject, log, held)?;

    match &view.doubt {
        Some(doubt) => Err(Arc::clone(doubt).into()),
        None => Ok(view),
    }
}

/// Reads what may be shown of each of these subjects.
fn read_views(
    store: &Store,
    subjects: Vec<Subject>,
    environment: &Environment,
) -> anyhow::Result<Vec<View>> {
    let logs = store.all_logs()?;
    let holding = usage::read_holding(environment, &logs);
    let held = HeldSessions::of(&logs, &holding, &Records::of(environment)?.list())?;

    subjects
        .into_iter()
        .filter_map(|subject| Some((logs.get(&subject)?, subject)))
        .map(|(log, subject)| read_view(subject, log, &held))
        .collect()
}

/// Says what a snapshot for `audiences` leaves out of `view` without a word.
fn warn(view: &View, snapshot: Option<&Snapshot<'_>>, audiences: Option<&BTreeSet<Text>>) {
    let View {
        subject, skipped, ..
    } = view;

    if snapshot.is_none() && *skipped > 0 {
        eprintln!("supercompactor: {subject}: skipped {skipped} unknown or invalid records");
    }

    let whole = Snapshot::new(view, None);

    for topic in whole.iter().flat_map(|whole| &whole.topics) {
        let audience = &topic.latest.audience;

        let is_missing = topic.state == TopicState::NeedsUser
            && audience.is_unknown()
            && audiences.is_some_and(|audiences| !audiences.contains(audience));

        if let Kind::Contaminated(mark) = &topic.latest.kind
            && is_missing
        {
            eprintln!(
                "supercompactor: {subject}: the mark on {} isn't shown, as its audience can't be \
                 read",
                secrets::blank(mark.session.as_str())
            );
        }
    }
}

pub fn run(arguments: &SnapshotArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let store = arguments.store.open(environment)?;
    let subjects = arguments.subjects.of(&store)?;
    let views = read_views(&store, subjects, environment)?;

    let audiences: BTreeSet<Text> = arguments.audience.iter().cloned().collect();
    let audiences = Some(&audiences).filter(|audiences| !audiences.is_empty());
    let mut snapshots = Vec::new();

    for view in &views {
        let snapshot = Snapshot::new(view, audiences);

        warn(view, snapshot.as_ref(), audiences);

        snapshots.extend(snapshot);
    }

    let output = if arguments.json {
        let json = Json::array(snapshots.iter().map(Snapshot::to_json));

        output::render_json(&json.to_indented())
    } else {
        let texts = snapshots
            .iter()
            .map(|snapshot| snapshot.to_markdown() + "\n");

        secrets::blank(&texts.collect::<String>())
    };

    output::finish(output.as_bytes())
}
