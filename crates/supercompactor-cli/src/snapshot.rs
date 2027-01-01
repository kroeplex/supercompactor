//! `snapshot`: how each subject stands, for a person or for a model's prompt.

use std::collections::BTreeSet;
use std::process::ExitCode;

use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::json::Json;
use supercompactor::name::Subject;
use supercompactor::record::Kind;
use supercompactor::record::Text;
use supercompactor::secrets;
use supercompactor::session::Records;
use supercompactor::snapshot::Snapshot;
use supercompactor::snapshot::TopicState;
use supercompactor::store::Store;
use supercompactor::view::View;

use crate::output;
use crate::usage;
use crate::usage::StoreArguments;

fn parse_audience(text: &str) -> Result<Text, &'static str> {
    Text::parse(text).ok_or("not an audience")
}

#[derive(Args, Debug)]
pub struct SnapshotArguments {
    #[command(flatten)]
    store: StoreArguments,

    /// A subject to show (repeatable) [default: all].
    #[arg(long, value_parser = usage::parse_subject)]
    subject: Vec<Subject>,

    /// Count only records for this audience (repeatable) [default: all].
    #[arg(long, value_parser = parse_audience)]
    audience: Vec<Text>,

    /// Print JSON.
    #[arg(long)]
    json: bool,
}

/// Reads what may be shown of each of these subjects, or else of all.
fn read_views(
    store: &Store,
    subjects: &[Subject],
    environment: &Environment,
) -> anyhow::Result<Vec<View>> {
    let subjects = if subjects.is_empty() {
        store.subjects()?.into_iter().collect()
    } else {
        subjects.to_vec()
    };

    let names = subjects.iter().cloned().collect();
    let logs = store.logs(&names)?;
    let setting = usage::read_setting(environment);
    let sessions = Records::of(environment)?;

    subjects
        .into_iter()
        .filter_map(|subject| Some((logs.get(&subject)?, subject)))
        .map(|(log, subject)| Ok(View::new(subject, log, &setting, &sessions)?))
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
    let views = read_views(&store, &arguments.subject, environment)?;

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
