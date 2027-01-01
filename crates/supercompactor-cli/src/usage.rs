//! What commands take in common, and what's wrong with how one is used.

use std::path::PathBuf;

use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::holding;
use supercompactor::holding::Setting;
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

/// Reads since when marked sessions are held on this computer. If there's no telling, it says on
/// stderr what that means.
pub fn read_setting(environment: &Environment) -> Setting {
    let setting = holding::setting(environment);

    if let Err(error) = &setting {
        eprintln!("supercompactor: every mark holds its session: {error}");
    }

    setting
}

/// Which store.
#[derive(Args, Debug)]
pub struct StoreArguments {
    /// The store's directory [default: $SUPERCOMPACTOR_STORE].
    #[arg(long, value_name = "DIR")]
    store: Option<PathBuf>,
}

impl StoreArguments {
    /// The store, if there's one to use.
    pub fn open_any(&self, environment: &Environment) -> anyhow::Result<Option<Store>> {
        let path = self.store.clone().or_else(|| environment.path(STORE));

        Ok(path.map(|path| Store::open(&path)).transpose()?)
    }

    pub fn open(&self, environment: &Environment) -> anyhow::Result<Store> {
        let store = self.open_any(environment)?;

        Ok(store.ok_or_else(|| UsageError(format!("no store: pass --store or set ${STORE}")))?)
    }
}

/// Which subjects.
#[derive(Args, Debug)]
pub struct SubjectArguments {
    /// A subject to show (repeatable) [default: all].
    #[arg(long, value_parser = parse_subject)]
    subject: Vec<Subject>,
}

impl SubjectArguments {
    /// The subjects that were asked for, or else all of `store`'s.
    pub fn of(&self, store: &Store) -> anyhow::Result<Vec<Subject>> {
        Ok(if self.subject.is_empty() {
            store.subjects()?.into_iter().collect()
        } else {
            self.subject.clone()
        })
    }
}
