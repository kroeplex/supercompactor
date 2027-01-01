//! What's wrong with how a command is used.

use std::path::PathBuf;

use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::name::Subject;
use supercompactor::store::Store;

/// The variable that says where the store is.
const STORE: &str = "SUPERCOMPACTOR_STORE";

/// The command line or the input is wrong, in a way that only shows once the command runs.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct UsageError(pub String);

pub fn parse_subject(text: &str) -> Result<Subject, &'static str> {
    Subject::parse(text).ok_or("not a subject's ID")
}

/// Which store.
#[derive(Args, Debug)]
pub struct StoreArguments {
    /// The store's directory [default: $SUPERCOMPACTOR_STORE].
    #[arg(long, value_name = "DIR")]
    store: Option<PathBuf>,
}

impl StoreArguments {
    pub fn open(&self) -> anyhow::Result<Store> {
        let path = self
            .store
            .clone()
            .or_else(|| Environment::current().path(STORE))
            .ok_or_else(|| UsageError(format!("no store: pass --store or set ${STORE}")))?;

        Ok(Store::open(&path)?)
    }
}
