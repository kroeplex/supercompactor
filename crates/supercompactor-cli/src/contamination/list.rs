//! `contamination list`: how each mark stands, for programs that leave held sessions alone.

use std::process::ExitCode;

use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::json::Json;
use supercompactor::listing;
use supercompactor::listing::ListedMark;
use supercompactor::listing::Names;
use supercompactor::name::Slug;
use supercompactor::name::Subject;
use supercompactor::origin::Origins;
use supercompactor::secrets;
use supercompactor::session::Records;
use supercompactor::store::Store;

use crate::output;
use crate::usage;
use crate::usage::StoreArguments;
use crate::usage::SubjectArguments;

#[derive(Args, Debug)]
pub struct ListArguments {
    #[command(flatten)]
    store: StoreArguments,

    #[command(flatten)]
    subjects: SubjectArguments,

    /// Print JSON.
    #[arg(long)]
    json: bool,
}

/// The marks on these subjects' sessions, each with its subject.
fn read_marks(
    store: &Store,
    subjects: Vec<Subject>,
    environment: &Environment,
) -> anyhow::Result<Vec<(Subject, ListedMark)>> {
    let logs = store.all_logs()?;

    for log in logs.iter() {
        // What's missing could be a mark, or say whose a transcript is.
        log.whole()?;
    }

    let holding = usage::read_holding(environment, &logs);
    let origins = Origins::of(&logs);
    let sessions = Records::of(environment)?.list();
    let mut marks = Vec::new();

    for subject in subjects {
        if let Some(log) = logs.get(&subject) {
            let of_subject = listing::list(log, &holding, &origins, &sessions)?;
            marks.extend(of_subject.into_iter().map(|mark| (subject.clone(), mark)));
        }
    }

    Ok(marks)
}

pub fn run(
    arguments: &ListArguments,
    names: Names,
    environment: &Environment,
) -> anyhow::Result<ExitCode> {
    let store = arguments.store.open(environment)?;
    let subjects = arguments.subjects.of(&store)?;
    let mut marks = read_marks(&store, subjects, environment)?;

    // There were no others then.
    marks.retain(|(_, mark)| names == Names::Current || mark.overview.reason == Slug::REFUSAL);

    let output = if arguments.json {
        let marks = marks
            .iter()
            .map(|(subject, mark)| mark.to_json(Some(subject), names));

        output::render_json(&Json::array(marks).to_indented())
    } else {
        let lines = marks.iter().map(|(subject, mark)| {
            format!(
                "{subject}: {}: {}, {}\n",
                mark.overview.session.as_str(),
                mark.describe(names),
                mark.describe_evidence(),
            )
        });

        secrets::blank(&lines.collect::<String>())
    };

    output::finish(output.as_bytes())
}
