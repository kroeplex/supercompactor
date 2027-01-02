//! The directory that holds a state directory for each subject.

use std::path::PathBuf;

use anyhow::Context as _;
use clap::Args;
use supercompactor::drive::state;
use supercompactor::drive::state::StateDirectory;
use supercompactor::environment::Environment;
use supercompactor::files::Place;
use supercompactor::id::Id;
use supercompactor::name::Subject;

use crate::usage::UsageError;

/// The variable that says where the state directories are.
const STATES: &str = "SUPERCOMPACTOR_STATES";

/// Which state directories.
#[derive(Args, Debug)]
pub struct StatesArguments {
    /// The directory that holds a state directory for each subject
    /// [default: $SUPERCOMPACTOR_STATES].
    #[arg(long, value_name = "DIR")]
    states: Option<PathBuf>,
}

impl StatesArguments {
    pub fn find(&self, environment: &Environment) -> Result<PathBuf, UsageError> {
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

    /// The session that the subject's state directory names.
    pub fn read_session(&self, environment: &Environment, subject: &Subject) -> anyhow::Result<Id> {
        let states = self.find(environment)?;

        // By the names that the directory has, as some systems open one in other letter case, and
        // that's another subject.
        let places = Place::new(&states).inside()?;
        let state = places
            .iter()
            .filter_map(|place| StateDirectory::new(place.path()))
            .find(|state| state.subject() == subject)
            .ok_or_else(|| {
                anyhow::anyhow!("{subject} has no state directory in {}", states.display())
            })?;

        let session = state.read(state::SESSION)?.ok_or_else(|| {
            anyhow::anyhow!("{} names no session", state.path(state::SESSION).display())
        })?;

        Id::parse(&session)
            .with_context(|| format!("reading {}", state.path(state::SESSION).display()))
    }
}
