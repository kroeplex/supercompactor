//! What `drive` was asked to do, and what the threads of all its subjects have in common.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use crate::command_line::CommandLine;
use crate::drive::pace::Backoff;
use crate::drive::pace::Calls;
use crate::drive::pace::Shutdown;
use crate::environment::Environment;
use crate::index::cache::Cache;
use crate::name::Subject;
use crate::notice::Listeners;
use crate::projects::Projects;
use crate::session::Records;
use crate::store::Store;

/// How to drive.
pub struct Options {
    pub store: Store,

    /// The directory that has a state directory for each subject.
    pub states: PathBuf,

    /// What makes a model call.
    pub call: CommandLine,

    /// Who's told of each new stop.
    pub listeners: Listeners,

    /// The most characters of a session that a call is given.
    pub max_chars: usize,

    /// The most calls that are made at once.
    pub concurrency: usize,

    /// How long a call may take.
    pub call_timeout: Duration,

    /// How often subjects are looked for that came or went.
    pub rescan: Duration,

    /// How long to wait after a failure, which doubles with each one that follows, and the longest
    /// that this gets.
    pub retry_delay: Duration,
    pub max_retry_delay: Duration,

    pub records: Records,
    pub projects: Projects,
    pub cache: Cache,
    pub environment: Environment,
}

impl Options {
    pub fn backoff(&self) -> Backoff {
        Backoff::new(self.retry_delay, self.max_retry_delay)
    }
}

/// What was last said of each subject, by its name, so that nothing that lasts is said again and
/// again.
#[derive(Debug, Default)]
pub struct Said(Mutex<BTreeMap<String, String>>);

impl Said {
    /// Takes in what there's to say of a subject now, if anything. Tells whether that's news.
    fn take_in(&self, name: &str, what: Option<&str>) -> bool {
        let mut said = self.0.lock().unwrap_or_else(PoisonError::into_inner);

        let last = match what {
            Some(what) => said.insert(name.to_owned(), what.to_owned()),
            None => said.remove(name),
        };

        what.is_some() && last.as_deref() != what
    }

    #[cfg(test)]
    pub fn get(&self, name: &str) -> Option<String> {
        let said = self.0.lock().unwrap_or_else(PoisonError::into_inner);

        said.get(name).cloned()
    }
}

/// What the threads of all subjects have in common.
pub struct Shared<'a> {
    pub options: &'a Options,
    pub calls: Calls,
    pub shutdown: &'a Shutdown,

    /// Why subjects are left out.
    pub left_out: Said,

    /// Why there's no telling since when the sessions of subjects are held.
    pub in_doubt: Said,

    /// Why the prompts of subjects lack records that may not be from a held session.
    pub lacking: Said,
}

impl<'a> Shared<'a> {
    pub fn new(options: &'a Options, shutdown: &'a Shutdown) -> Self {
        Self {
            options,
            calls: Calls::new(options.concurrency, options.backoff()),
            shutdown,
            left_out: Said::default(),
            in_doubt: Said::default(),
            lacking: Said::default(),
        }
    }

    /// Says why a subject is left out, unless that was the last thing that was said of it.
    pub fn leave_out(&self, name: &str, reason: &str) {
        if self.left_out.take_in(name, Some(reason)) {
            log::warn!("{name}: left out: {reason}");
        }
    }

    /// Takes in that a subject is driven again.
    pub fn take_up(&self, subject: &Subject) {
        self.left_out.take_in(subject.as_str(), None);

        log::info!("{subject}: driving");
    }

    /// Takes in whether there's telling since when a subject's sessions are held. If there isn't,
    /// it says so once for as long as that lasts.
    pub fn note_doubt(&self, subject: &Subject, doubt: Option<&str>) {
        if self.in_doubt.take_in(subject.as_str(), doubt)
            && let Some(doubt) = doubt
        {
            log::warn!("{subject}: {doubt}");
        }
    }

    /// Takes in why a subject's prompt lacks records that may not be from a held session, if it
    /// does. It says so once for as long as that lasts.
    pub fn note_lack(&self, subject: &Subject, doubt: Option<&str>) {
        if self.lacking.take_in(subject.as_str(), doubt)
            && let Some(doubt) = doubt
        {
            log::warn!("{subject}: the model isn't told of what could be from a hold: {doubt}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_in_tells_what_wasnt_said_last() {
        let said = Said::default();

        let news = [
            ("alpha", None, false),
            ("alpha", Some("one"), true),
            ("alpha", Some("one"), false),
            ("beta", Some("one"), true),
            ("alpha", Some("two"), true),
            ("alpha", Some("one"), true),
            ("alpha", None, false),
            ("alpha", Some("one"), true),
            ("beta", Some("one"), false),
        ];

        for (name, what, is_news) in news {
            assert_eq!(said.take_in(name, what), is_news, "{name} {what:?}");
        }
    }
}
