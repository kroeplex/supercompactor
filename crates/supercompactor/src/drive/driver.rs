//! Drives every subject that has a state directory, each in a thread of its own.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::thread::Scope;
use std::thread::ScopedJoinHandle;
use std::time::Duration;

use crate::clock;
use crate::drive::follow::Followup;
use crate::drive::pace::Backoff;
use crate::drive::pace::Shutdown;
use crate::drive::shared::Options;
use crate::drive::shared::Shared;
use crate::drive::state;
use crate::drive::state::Locking;
use crate::drive::state::StateDirectory;
use crate::drive::state::StateError;
use crate::drive::wake;
use crate::drive::wake::Driven;
use crate::drive::wake::WakeError;
use crate::drive::wake::Woken;
use crate::files::Place;
use crate::files::Unreadable;
use crate::name::Subject;

/// Every this many failures in a row, one is an error and not just a warning.
const REPEATED: u32 = 5;

impl Driven<'_> {
    /// Waits after a failure, which is noted where `status` and people look for it.
    fn back_off(&self, error: &WakeError, backoff: &mut Backoff) -> Result<(), StateError> {
        log::warn!("{}: {}", self.state().subject(), wake::describe(error));

        match self.note_error(error) {
            Err(StateError::Gone(path)) => Err(StateError::Gone(path))?,
            Err(error) => log::warn!("{}: {}", self.state().subject(), wake::describe(&error)),
            Ok(()) => {}
        }

        let deadline = clock::now().saturating_add(backoff.take_delay());

        while !(self.is_over)()
            && let Some(left) = deadline.checked_sub(clock::now())
            && !left.is_zero()
        {
            self.shared.shutdown.sleep(left.min(Duration::from_secs(1)));
        }

        Ok(())
    }

    /// Wakes the subject again and again, until it isn't to be driven any longer.
    fn run(&self) -> Result<(), StateError> {
        let subject = self.state().subject();
        let mut backoff = self.shared.options.backoff();
        let mut failures = 0;

        loop {
            let followed = match self.wake() {
                Ok(Woken::Done(seen)) => {
                    self.clear_error()?;
                    backoff.reset();
                    failures = 0;

                    self.follow(seen)
                }
                Ok(Woken::Halted | Woken::Ended) => Ok(Followup::Ended),
                Err(error) => Err(error),
            };

            match followed {
                Ok(Followup::Wake) => {}
                Ok(Followup::Ended) => break Ok(()),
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

    let ended = state.lock().and_then(|locking| match locking {
        Locking::Locked(locked) => {
            shared.take_up(subject);

            Driven {
                shared,
                locked: &locked,
                is_over: &is_over,
            }
            .run()
        }
        Locking::Taken => {
            shared.leave_out(subject.as_str(), "another program drives it");

            Ok(())
        }

        // The next look says so.
        Locking::Stopped => Ok(()),
    });

    match ended {
        Ok(()) => {}
        Err(error @ StateError::Gone(_)) => log::info!("{subject}: {error}"),
        Err(error) => log::error!("{subject}: {}", wake::describe(&error)),
    }
}

/// A subject's thread.
struct Thread<'scope> {
    handle: ScopedJoinHandle<'scope, ()>,

    /// Set once the subject isn't to be driven any longer.
    is_dropped: Arc<AtomicBool>,
}

/// Why a subject that has settings isn't driven, or `None` if it is.
fn why_not(state: &StateDirectory) -> Result<Option<String>, StateError> {
    Ok(if state.has(state::SUMMARIZER)? {
        Some(format!(
            "a session summarizes it, by {}",
            state.path(state::SUMMARIZER).display()
        ))
    } else if state.has(state::STOPPED)? {
        Some(format!(
            "it's stopped; remove {} to go on",
            state.path(state::STOPPED).display()
        ))
    } else {
        None
    })
}

/// The state directories that have settings, or that can't be looked at. One without them counts too
/// for as long as it has what came of a call, which could be a stop. Any other directory with
/// settings is said to be left out.
fn find(shared: &Shared<'_>) -> Result<Vec<StateDirectory>, Unreadable> {
    let has = |place: &Place, name| !matches!(place.join(name).read(), Ok(None));
    let is_driven = |place: &&Place| has(place, state::CONFIG) || has(place, state::OUTCOME);
    let places = Place::new(&shared.options.states).inside()?;
    let mut states = Vec::new();

    for place in places.iter().filter(is_driven) {
        match StateDirectory::new(place.path()) {
            Some(state) => states.push(state),
            None => shared.leave_out(&place.name().to_string_lossy(), "that's not a subject's ID"),
        }
    }

    Ok(states)
}

/// Looks for the subjects that are to be driven, starts a thread for each new one, and ends those
/// of any other.
fn rescan<'scope, 'env>(
    scope: &'scope Scope<'scope, 'env>,
    shared: &'env Shared<'env>,
    threads: &mut BTreeMap<Subject, Thread<'scope>>,
) -> Result<(), Unreadable> {
    let mut driven = BTreeMap::new();

    for state in find(shared)? {
        let subject = state.subject().clone();
        let reason = why_not(&state).unwrap_or_else(|error| Some(wake::describe(&error)));

        match reason {
            Some(reason) => shared.leave_out(subject.as_str(), &reason),
            None => {
                driven.insert(subject, state);
            }
        }
    }

    for (subject, thread) in &*threads {
        let is_dropped = !driven.contains_key(subject);

        thread.is_dropped.store(is_dropped, Ordering::Relaxed);
    }

    threads.retain(|_, thread| !thread.handle.is_finished());

    for (subject, state) in driven {
        threads.entry(subject).or_insert_with(|| {
            let is_dropped = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&is_dropped);

            Thread {
                handle: scope.spawn(move || drive(shared, &state, &flag)),
                is_dropped,
            }
        });
    }

    Ok(())
}

/// Drives every subject, those that come later too, until it's asked to end.
pub fn run(options: &Options, shutdown: &Shutdown) {
    let shared = Shared::new(options, shutdown);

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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    use crate::drive::testing::World;
    use crate::testing::last_reply;
    use crate::testing::prompt;
    use crate::testing::write;

    /// Answers a call with no records.
    const NOTHING: &str = r#"echo '{"records": []}'"#;

    /// Long enough to look for subjects more than once.
    const A_WHILE: Duration = Duration::from_millis(500);

    fn world(answer: &str) -> World {
        World::new(&[prompt("m1", 1), last_reply("m2", 1)], answer)
    }

    fn wait_until(what: &str, is_so: impl Fn() -> bool) {
        let started = clock::now();

        while !is_so() {
            assert!(
                clock::now() - started < Duration::from_secs(20),
                "never: {what}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Drives the subjects while `act` goes on.
    fn run_while(world: &World, act: impl FnOnce()) {
        /// Asks it to end, even if `act` panics.
        struct End<'a>(&'a Shutdown);

        impl Drop for End<'_> {
            fn drop(&mut self) {
                self.0.ask();
            }
        }

        std::thread::scope(|scope| {
            let _end = End(&world.shutdown);
            scope.spawn(|| run(&world.options, &world.shutdown));
            act();
        });
    }

    fn is_read(world: &World, subject: &str) -> bool {
        world
            .path(&format!("states/{subject}/{}", state::CURSOR))
            .exists()
    }

    #[test]
    fn run_drives_each_subject_that_has_a_configuration() {
        let world = world(NOTHING);
        write(&world.path("states/beta/session"), "local_1");

        run_while(&world, || {
            wait_until("alpha is read", || is_read(&world, "alpha"));
            std::thread::sleep(A_WHILE);
            assert!(!is_read(&world, "beta"));

            write(
                &world.path("states/beta/driver.yaml"),
                "audience: {team: The team}",
            );
            wait_until("beta is read", || is_read(&world, "beta"));
        });

        assert!(!world.state().is_driven().unwrap());
    }

    #[test]
    fn run_leaves_a_subject_out_that_is_stopped_or_someone_elses() {
        for name in [state::STOPPED, state::SUMMARIZER] {
            let world = world(NOTHING);
            world.write(name, "for a reason");

            run_while(&world, || {
                std::thread::sleep(A_WHILE);

                // Nobody has even tried to lock it.
                assert!(!world.has("driver"), "{name}");

                world.remove(name);
                wait_until("it's read", || is_read(&world, "alpha"));
            });
        }
    }

    #[test]
    fn run_leaves_a_subject_to_the_program_that_drives_it() {
        let world = world(NOTHING);
        let lock = world.state().lock().unwrap();

        run_while(&world, || {
            std::thread::sleep(Duration::from_millis(1500));
            assert!(!is_read(&world, "alpha"));

            drop(lock);
            wait_until("it's read", || is_read(&world, "alpha"));
        });
    }

    #[test]
    fn leave_out_is_said_of_whatever_isnt_driven() {
        let world = world(NOTHING);
        let shared = Shared::new(&world.options, &world.shutdown);
        let left_out = |name: &str| shared.left_out.get(name);

        // Only one of these has settings.
        write(&world.path("states/docs.site/driver.yaml"), "");
        write(&world.path("states/some.notes/readme"), "");

        let found = find(&shared).unwrap();

        assert_eq!(found, [world.state()]);
        assert_eq!(
            left_out("docs.site").as_deref(),
            Some("that's not a subject's ID")
        );
        assert_eq!(left_out("some.notes"), None);

        let lock = world.state().lock().unwrap();
        drive(&shared, &world.state(), &AtomicBool::new(false));

        assert_eq!(
            left_out("alpha").as_deref(),
            Some("another program drives it")
        );

        // It's forgotten once it's driven, so that the next time is said again.
        drop(lock);
        world.shutdown.ask();
        drive(&shared, &world.state(), &AtomicBool::new(false));

        assert_eq!(left_out("alpha"), None);
    }

    #[test]
    fn run_tries_again_after_a_failure_and_says_so_meanwhile() {
        let world = world(NOTHING);
        world.write(state::SESSION, "local_2");

        run_while(&world, || {
            wait_until("it's noted", || world.has(state::ERROR));
            std::thread::sleep(A_WHILE);
            assert!(world.read(state::ERROR).unwrap().contains("local_2"));

            world.write(state::SESSION, "local_1");
            wait_until("it's read", || is_read(&world, "alpha"));
            wait_until("nothing's wrong", || {
                !world.has(state::ERROR) && !world.has(state::FAILING_SINCE)
            });
        });
    }

    #[test]
    fn run_lets_others_call_while_ones_answer_cant_be_stored() {
        let record = concat!(
            r#"{"type":"summary","topic":"notes","title":"Notes","text":"All is well.""#,
            r#","audience":"team","last":"2026-12-01T12:00:00Z"}"#
        );
        let world = world(&format!(r#"echo '{{"records": [{record}]}}'"#));
        write(&world.path("states/beta/session"), "local_1");
        write(
            &world.path("states/beta/driver.yaml"),
            "audience: {team: The team}",
        );

        // This is in the way of its log.
        write(&world.options.store.directory().with_file_name("alpha"), "");

        run_while(&world, || {
            wait_until("alpha has an answer", || world.has(state::OUTCOME));
            wait_until("beta is read", || is_read(&world, "beta"));
            std::thread::sleep(A_WHILE);
        });

        assert!(!is_read(&world, "alpha"));
        assert_eq!(world.prompts().len(), 2);
    }

    #[test]
    fn run_carries_out_what_came_of_a_call_on_a_subject_without_settings() {
        let world = world(NOTHING);
        world.write(state::CALLING, "m4");
        world.write(state::OUTCOME, "{");
        world.remove(state::CONFIG);

        run_while(&world, || {
            wait_until("it's carried out", || !world.has(state::OUTCOME));
        });

        assert_eq!(world.marked(), [["call"]]);
        assert_eq!(world.prompts(), [""; 0]);
    }

    #[test]
    fn run_makes_no_call_after_one_that_failed() {
        let world = world("exit 1");

        run_while(&world, || {
            wait_until("it's stopped", || world.has(state::STOPPED));
            std::thread::sleep(A_WHILE);
        });

        assert_eq!(world.prompts().len(), 1);
    }

    #[test]
    fn run_lets_go_of_a_subject_thats_not_to_be_driven_any_more() {
        for act in [
            |world: &World| {
                let config = world.state().path(state::CONFIG);
                std::fs::rename(config, world.path("removed")).unwrap();
            },
            |world: &World| world.write(state::STOPPED, "by a person"),
            |world: &World| {
                let states = world.options.states.clone();
                std::fs::rename(states.join("alpha"), states.join("not.a-subject")).unwrap();
            },
        ] {
            let world = world(NOTHING);

            run_while(&world, || {
                wait_until("it's read", || is_read(&world, "alpha"));
                assert!(world.state().is_driven().unwrap());

                let lock = world.state().path("driver");
                let lock = std::fs::File::open(lock).unwrap();
                act(&world);
                wait_until("it's let go", || lock.try_lock_shared().is_ok());
            });
        }
    }

    #[test]
    fn run_ends_once_the_call_has_that_is_being_made() {
        let world = world(&format!("sleep 0.5; {NOTHING}"));

        run_while(&world, || {
            wait_until("it's called", || world.has(state::CALLING));
        });

        assert!(is_read(&world, "alpha"));
        assert!(!world.has(state::CALLING));
        assert!(!world.has(state::STOPPED));
    }
}
