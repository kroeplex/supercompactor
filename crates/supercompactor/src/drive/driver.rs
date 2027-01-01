//! Drives every subject that has a state directory, each in a thread of its own.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::thread::Scope;
use std::thread::ScopedJoinHandle;
use std::time::Duration;

use crate::command_line::CommandLine;
use crate::environment::Environment;
use crate::files::Place;
use crate::files::Unreadable;
use crate::index::cache::Cache;
use crate::name::Subject;
use crate::notice::Listeners;
use crate::projects::Projects;
use crate::session::Records;
use crate::store::Store;

use super::follow::Followup;
use super::pace::Backoff;
use super::pace::Calls;
use super::pace::Shutdown;
use super::state;
use super::state::StateDirectory;
use super::state::StateError;
use super::wake;
use super::wake::Driven;
use super::wake::WakeError;
use super::wake::Woken;

/// Every this many failures in a row, one is an error and not just a warning.
const REPEATED: u32 = 5;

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
    fn backoff(&self) -> Backoff {
        Backoff::new(self.retry_delay, self.max_retry_delay)
    }
}

/// What the threads of all subjects have in common.
pub struct Shared<'a> {
    pub options: &'a Options,
    pub calls: Calls,
    pub shutdown: &'a Shutdown,

    /// The subjects that are stopped for a failed call, though nothing in their directories says
    /// so, as that couldn't be written.
    halted: Mutex<BTreeSet<Subject>>,

    /// Why each subject was last left out, to say so only once.
    left_out: Mutex<BTreeMap<Subject, String>>,
}

impl Shared<'_> {
    /// Keeps a subject from being driven for as long as this runs.
    pub fn keep_halted(&self, subject: &Subject) {
        self.halted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(subject.clone());
    }

    fn is_halted(&self, subject: &Subject) -> bool {
        self.halted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(subject)
    }

    /// Says why a subject is left out, unless that was the last thing that was said of it.
    fn leave_out(&self, subject: &Subject, reason: Option<String>) {
        let mut left_out = self.left_out.lock().unwrap_or_else(PoisonError::into_inner);

        match reason {
            Some(reason) if left_out.get(subject) != Some(&reason) => {
                log::warn!("{subject}: left out: {reason}");
                left_out.insert(subject.clone(), reason);
            }
            Some(_) => {}
            None => {
                left_out.remove(subject);
            }
        }
    }
}

impl Driven<'_> {
    /// Waits after a failure, which is noted where `status` and people look for it.
    fn back_off(&self, error: &WakeError, backoff: &mut Backoff) -> Result<(), StateError> {
        log::warn!("{}: {}", self.state.subject(), wake::describe(error));

        if let Err(StateError::Gone(path)) = self.note_error(error) {
            Err(StateError::Gone(path))?;
        }

        let deadline = crate::clock::now() + backoff.take_delay();

        while !(self.is_over)()
            && let Some(left) = deadline.checked_sub(crate::clock::now())
            && !left.is_zero()
        {
            self.shared.shutdown.sleep(left.min(Duration::from_secs(1)));
        }

        Ok(())
    }

    /// Wakes the subject again and again, until it isn't to be driven any longer.
    fn run(&self) -> Result<(), StateError> {
        let subject = self.state.subject();
        let mut backoff = self.shared.options.backoff();
        let mut failures = 0;

        loop {
            let followed = match self.wake() {
                Ok(Woken::Done(seen)) => {
                    self.state.remove(state::ERROR)?;
                    backoff.reset();
                    failures = 0;

                    self.follow(seen)
                }
                Ok(Woken::Halted | Woken::Ended) => return Ok(()),
                Err(error) => Err(error),
            };

            match followed {
                Ok(Followup::Wake) => {}
                Ok(Followup::Ended) => return Ok(()),
                Err(WakeError::State(StateError::Gone(path))) => Err(StateError::Gone(path))?,

                Err(error) => {
                    failures += 1;

                    if failures % REPEATED == 0 {
                        log::error!("{subject}: failed {failures} times in a row");
                    }

                    self.back_off(&error, &mut backoff)?;
                }
            }
        }
    }
}

/// Drives one subject, unless another program does.
fn drive(shared: &Shared<'_>, state: &StateDirectory, is_dropped: &AtomicBool) {
    let subject = state.subject();
    let is_over = || shared.shutdown.is_asked() || is_dropped.load(Ordering::Relaxed);

    let driven = Driven {
        shared,
        state,
        is_over: &is_over,
    };

    let ended = state.lock().and_then(|lock| match lock {
        Some(_lock) => {
            shared.leave_out(subject, None);
            log::info!("{subject}: driving");

            driven.run()
        }
        None => {
            let reason = "another program drives it".to_owned();
            shared.leave_out(subject, Some(reason));

            Ok(())
        }
    });

    match ended {
        Ok(()) => {}
        Err(StateError::Gone(_)) => log::info!("{subject}: its state directory is gone"),
        Err(error) => log::error!("{subject}: {}", wake::describe(&error)),
    }
}

/// A subject's thread.
struct Thread<'scope> {
    handle: ScopedJoinHandle<'scope, ()>,

    /// Set once the subject isn't to be driven any longer.
    is_dropped: Arc<AtomicBool>,
}

/// Looks for the subjects that are to be driven, and starts a thread for each new one.
fn rescan<'scope, 'env>(
    scope: &'scope Scope<'scope, 'env>,
    shared: &'env Shared<'env>,
    threads: &mut BTreeMap<Subject, Thread<'scope>>,
) -> Result<(), Unreadable> {
    let states: BTreeMap<Subject, StateDirectory> = Place::new(&shared.options.states)
        .inside()?
        .iter()
        .filter_map(|place| StateDirectory::new(place.path()))
        .filter(|state| state.has(state::CONFIG))
        .map(|state| (state.subject().clone(), state))
        .collect();

    for (subject, thread) in &*threads {
        let is_dropped = !states.contains_key(subject);

        thread.is_dropped.store(is_dropped, Ordering::Relaxed);
    }

    threads.retain(|_, thread| !thread.handle.is_finished());

    for (subject, state) in states {
        let reason = if state.has(state::SUMMARIZER) {
            Some(format!(
                "a session summarizes it, by {}",
                state.path(state::SUMMARIZER).display()
            ))
        } else if state.has(state::STOPPED) {
            Some(format!(
                "it's stopped; remove {} to go on",
                state.path(state::STOPPED).display()
            ))
        } else if shared.is_halted(&subject) {
            Some("it's stopped, though that couldn't be noted".to_owned())
        } else {
            None
        };

        if reason.is_some() {
            shared.leave_out(&subject, reason);
        } else {
            threads.entry(subject).or_insert_with(|| {
                let is_dropped = Arc::new(AtomicBool::new(false));
                let flag = Arc::clone(&is_dropped);

                Thread {
                    handle: scope.spawn(move || drive(shared, &state, &flag)),
                    is_dropped,
                }
            });
        }
    }

    Ok(())
}

/// Drives every subject, those that come later too, until it's asked to end.
pub fn run(options: &Options, shutdown: &Shutdown) {
    let shared = Shared {
        options,
        calls: Calls::new(options.concurrency, options.backoff()),
        shutdown,
        halted: Mutex::default(),
        left_out: Mutex::default(),
    };

    std::thread::scope(|scope| {
        let mut threads = BTreeMap::new();

        while !shutdown.is_asked() {
            if let Err(error) = rescan(scope, &shared, &mut threads) {
                log::warn!("can't look for subjects: {error}");
            }

            shutdown.sleep(options.rescan);
        }
    });
}
