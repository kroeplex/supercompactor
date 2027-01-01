//! What commands take in common, and what's wrong with how one is used.

use std::path::PathBuf;

use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::holding;
use supercompactor::holding::Holding;
use supercompactor::holding::Setting;
use supercompactor::holding::Unsure;
use supercompactor::log::AllLogs;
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

/// Says on stderr what it means that there's no telling since when marked sessions are held.
pub fn warn(doubt: &Unsure) {
    eprintln!("supercompactor: every mark holds its session: {doubt}");
}

/// Reads since when marked sessions are held, as it's set on this machine.
pub fn read_setting(environment: &Environment) -> Setting {
    let setting = holding::setting(environment);

    if let Err(doubt) = &setting {
        warn(doubt);
    }

    setting
}

/// Reads since when marked sessions are held in the store that has these logs.
pub fn read_holding(environment: &Environment, logs: &AllLogs) -> Holding {
    let holding = Holding::in_store(&holding::setting(environment), logs);

    if let Some(doubt) = holding.doubt() {
        warn(doubt);
    }

    holding
}

/// Which store.
#[derive(Args, Debug)]
pub struct StoreArguments {
    /// The store's directory [default: $SUPERCOMPACTOR_STORE].
    #[arg(long, value_name = "DIR")]
    store: Option<PathBuf>,
}

impl StoreArguments {
    fn path(&self, environment: &Environment) -> Option<PathBuf> {
        self.store.clone().or_else(|| environment.path(STORE))
    }

    /// The store, if there's one to use.
    pub fn open_any(&self, environment: &Environment) -> anyhow::Result<Option<Store>> {
        let path = self.path(environment);

        Ok(path.map(|path| Store::open(&path)).transpose()?)
    }

    /// The path of the store to use, whether there's one there or not.
    pub fn find(&self, environment: &Environment) -> Result<PathBuf, UsageError> {
        self.path(environment)
            .ok_or_else(|| UsageError(format!("no store: pass --store or set ${STORE}")))
    }

    /// Runs `judge` on what sessions are judged by: the logs in the store, if there's one, and since
    /// when marked sessions are held.
    pub fn judge<T>(
        &self,
        environment: &Environment,
        judge: impl FnOnce(Option<&AllLogs>, &Holding) -> T,
    ) -> anyhow::Result<T> {
        Ok(if let Some(store) = self.open_any(environment)? {
            let logs = store.all_logs()?;

            judge(Some(&logs), &read_holding(environment, &logs))
        } else {
            let holding = Holding::without_store(&read_setting(environment));

            judge(None, &holding)
        })
    }

    pub fn open(&self, environment: &Environment) -> anyhow::Result<Store> {
        Ok(Store::open(&self.find(environment)?)?)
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
