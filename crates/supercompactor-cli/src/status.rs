//! `status`: whether the records of each subject keep up with its session.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;

use chrono::TimeDelta;
use clap::Args;
use supercompactor::drive::state;
use supercompactor::drive::state::StateDirectory;
use supercompactor::environment::Environment;
use supercompactor::files::Place;
use supercompactor::files::Unreadable;
use supercompactor::index::cache::Cache;
use supercompactor::json::Json;
use supercompactor::log::AllLogs;
use supercompactor::name::Subject;
use supercompactor::origin::Origins;
use supercompactor::projects::Projects;
use supercompactor::secrets;
use supercompactor::session::Records;
use supercompactor::status;
use supercompactor::status::Sources;
use supercompactor::status::Status;
use supercompactor::store::Store;
use supercompactor::time::Moment;

use crate::output;
use crate::usage;
use crate::usage::StoreArguments;
use crate::usage::UsageError;

/// The variable that says where the state directories are.
const STATES: &str = "SUPERCOMPACTOR_STATES";

/// The length of time that `text` is, such as `15m`.
fn parse_duration(text: &str) -> Result<TimeDelta, &'static str> {
    let parse = || {
        let unit = text.chars().next_back()?;
        let number = text.strip_suffix(unit)?;
        let is_number = number.bytes().all(|byte| byte.is_ascii_digit());
        let number: i64 = number.parse().ok().filter(|_| is_number)?;

        match unit {
            's' => TimeDelta::try_seconds(number),
            'm' => TimeDelta::try_minutes(number),
            'h' => TimeDelta::try_hours(number),
            'd' => TimeDelta::try_days(number),
            _ => None,
        }
    };

    parse().ok_or("not a duration such as 15m")
}

/// Which state directories.
#[derive(Args, Debug)]
pub struct StatesArguments {
    /// The directory that holds a state directory for each subject
    /// [default: $SUPERCOMPACTOR_STATES].
    #[arg(long, value_name = "DIR")]
    states: Option<PathBuf>,
}

impl StatesArguments {
    fn find(&self, environment: &Environment) -> Result<PathBuf, UsageError> {
        let path = self
            .states
            .clone()
            .or_else(|| environment.path(STATES))
            .ok_or_else(|| UsageError(format!("no states: pass --states or set ${STATES}")))?;

        if path.is_dir() {
            Ok(path)
        } else {
            Err(UsageError(format!("{} is not a directory", path.display())))
        }
    }
}

#[derive(Args, Debug)]
pub struct StatusArguments {
    #[command(flatten)]
    store: StoreArguments,

    #[command(flatten)]
    states: StatesArguments,

    /// A subject to show (repeatable) [default: those with a state directory].
    #[arg(long, value_parser = usage::parse_subject, conflicts_with = "all")]
    subject: Vec<Subject>,

    /// Show the store's subjects without a state directory too.
    #[arg(long)]
    all: bool,

    /// How long a turn's end can go unread, such as 15m or 2h.
    #[arg(long, value_name = "DURATION", value_parser = parse_duration, default_value = "15m")]
    stale: TimeDelta,

    /// Does nothing. Earlier versions took it.
    #[arg(long, value_name = "TOKENS", hide = true)]
    roll_at: Option<String>,

    /// Print JSON.
    #[arg(long)]
    json: bool,
}

/// Each subject's directory in `states`. Says on stderr which ones can't be a subject's.
fn list(states: &Path) -> Result<BTreeMap<Subject, StateDirectory>, Unreadable> {
    let mut listed = BTreeMap::new();

    for place in Place::new(states).inside()? {
        let path = place.path();

        if let Some(state) = StateDirectory::new(path) {
            // One that can't be looked at isn't left out, as its session could be held.
            if path.metadata().map_or(true, |found| found.is_dir()) {
                listed.insert(state.subject().clone(), state);
            }
        } else if path.join(state::CONFIG).exists() {
            eprintln!(
                "supercompactor: {} is skipped, as its name can't be a subject's",
                path.display()
            );
        }
    }

    Ok(listed)
}

/// How each subject that's asked for stands, by its name. If the store can't be read, each says so.
fn check(arguments: &StatusArguments, environment: &Environment) -> anyhow::Result<Vec<Status>> {
    let store = Store::open(&arguments.store.find(environment)?);
    let states = list(&arguments.states.find(environment)?)?;

    let mut subjects: BTreeSet<Subject> = if arguments.subject.is_empty() {
        states.keys().cloned().collect()
    } else {
        arguments.subject.iter().cloned().collect()
    };

    let store = if arguments.all {
        // Without one of its branches, nothing would say that a subject is missing.
        let store = store?;
        subjects.extend(store.subjects()?);

        Ok(store)
    } else {
        store
    };

    let logs = store.and_then(|store| store.legible_logs(&subjects));
    let projects = Projects::of(environment)?;

    let sources = Sources {
        holding: usage::read_holding(environment, logs.as_ref().unwrap_or(&AllLogs::default())),
        origins: logs.as_ref().map(Origins::of).unwrap_or_default(),
        logs,
        sessions: Records::of(environment)?,
        listing: projects.list(),
        projects,
        cache: Cache::of(environment),
        now: Moment::now(),
        stale: arguments.stale,
    };

    Ok(subjects
        .iter()
        .map(|subject| sources.check(subject, states.get(subject)))
        .collect())
}

pub fn run(arguments: &StatusArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let statuses = check(arguments, environment)?;

    let output = if arguments.json {
        let json = Json::array(statuses.iter().map(Status::to_json));

        output::render_json(&json.to_indented())
    } else {
        secrets::blank(&status::to_table(&statuses))
    };

    let status = output::finish(output.as_bytes())?;

    let unknown: Vec<&str> = statuses
        .iter()
        .filter(|status| status.is_session_unknown())
        .map(|status| status.subject.as_str())
        .collect();

    if unknown.is_empty() {
        Ok(status)
    } else {
        Err(anyhow::anyhow!(
            "there's no telling which session is that of {}",
            unknown.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_duration_takes_a_number_and_a_unit() {
        let minutes = |text| parse_duration(text).map(|duration| duration.num_minutes());

        assert_eq!(minutes("900s"), Ok(15));
        assert_eq!(minutes("15m"), Ok(15));
        assert_eq!(minutes("2h"), Ok(120));
        assert_eq!(minutes("1d"), Ok(24 * 60));

        for text in [
            "",
            "15",
            "m",
            "-5m",
            "+5m",
            "1.5h",
            "15 m",
            "15µ",
            "9999999999999999999s",
        ] {
            assert!(minutes(text).is_err(), "{text:?}");
        }
    }
}
