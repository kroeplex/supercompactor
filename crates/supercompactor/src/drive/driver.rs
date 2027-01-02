//! Drives every subject that has a state directory, each in a thread of its own.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::thread::Scope;
use std::thread::ScopedJoinHandle;
use std::time::Duration;

use crate::clock;
use crate::drive::config;
use crate::drive::config::Config;
use crate::drive::follow;
use crate::drive::follow::Followup;
use crate::drive::follow::Look;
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
use crate::files::Identity;
use crate::files::Place;
use crate::files::Unreadable;
use crate::name::Subject;
use crate::projects::Projects;
use crate::session::Records;

/// Every this many failures in a row, one is an error and not just a warning.
const REPEATED: u32 = 5;

/// What the files look like by which a subject is driven, and that a person mends: its settings, those
/// for all subjects, and its session.
type Given = [(Look, Option<Identity>); 3];

impl Driven<'_> {
    fn look_at_given(&self) -> Given {
        let [own, shared] = self.state().configs();

        [own, shared, self.state().path(state::SESSION)].map(|path| {
            // Who may read a file changes nothing but its identity.
            let identity = path.metadata().ok().as_ref().map(Identity::of);

            (follow::look(&path), identity)
        })
    }

    /// Waits after a failure, which is noted where `status` and people look for it. Once one of the
    /// files isn't as it was `before` that try, it's over.
    fn back_off(
        &self,
        error: &WakeError,
        backoff: &mut Backoff,
        before: &Given,
    ) -> Result<(), StateError> {
        log::warn!("{}: {}", self.state().subject(), wake::describe(error));

        match self.note_error(error) {
            Err(StateError::Gone(path)) => Err(StateError::Gone(path))?,
            Err(error) => log::warn!("{}: {}", self.state().subject(), wake::describe(&error)),
            Ok(()) => {}
        }

        let deadline = clock::now().saturating_add(backoff.take_delay());

        // A person who has mended one of them expects that it's looked at right away.
        while !(self.is_over)()
            && !self.state().is_stopped().unwrap_or_default()
            && self.look_at_given() == *before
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
            let given = self.look_at_given();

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

                    self.back_off(&error, &mut backoff, &given)?;
                }
            }
        }
    }
}

/// Drives one subject, unless another program does.
fn drive(shared: &Shared<'_>, state: &StateDirectory, is_dropped: &AtomicBool) {
    let subject = state.subject();
    let has_outcome = || state.has(state::OUTCOME).unwrap_or_default();

    // What came of its last call is carried out first, as another look would only take it
    // up again for that, after it was let go.
    let is_over =
        || shared.shutdown.is_asked() || is_dropped.load(Ordering::Relaxed) && !has_outcome();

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
    } else if state.is_stopped()? {
        let stop = state.stop()?.unwrap_or_default();

        Some(format!("it's stopped; {}", state.how_to_resume(&stop)))
    } else {
        None
    })
}

/// What has settings among the directories in `states`, or can't be looked at. One without them
/// counts too for as long as it has what came of a call, which could be a stop.
struct Found {
    subjects: Vec<StateDirectory>,

    /// The names that can't be a subject's.
    others: Vec<String>,
}

impl Found {
    /// What's wrong with those of `others`.
    const PROBLEM: &str = "that's not a subject's ID";

    fn read(states: &Path) -> Result<Self, Unreadable> {
        let has = |place: &Place, name| !matches!(place.join(name).read(), Ok(None));
        let is_driven = |place: &&Place| has(place, state::CONFIG) || has(place, state::OUTCOME);

        // That's the file for all subjects, and below a link to nowhere there's no telling.
        let is_directory = |place: &&Place| place.name() != state::CONFIG;
        let places = Place::new(states).inside()?;
        let mut found = Self {
            subjects: Vec::new(),
            others: Vec::new(),
        };

        for place in places.iter().filter(is_directory).filter(is_driven) {
            match StateDirectory::new(place.path()) {
                Some(state) => found.subjects.push(state),
                None => found
                    .others
                    .push(place.name().to_string_lossy().into_owned()),
            }
        }

        Ok(found)
    }
}

/// What keeps the subjects with a directory in `states` from being driven as their files are, each
/// with the subject's name if it's only one's. That leaves out what a person wanted, such as a stop.
pub fn check(
    states: &Path,
    records: &Records,
    projects: &Projects,
) -> Result<Vec<String>, WakeError> {
    let found = Found::read(states)?;
    let listing = projects.list()?;

    let of_all = config::Shared::read(&states.join(state::CONFIG))
        .err()
        .map(|error| wake::describe(&error));

    let others = found
        .others
        .iter()
        .map(|name| format!("{name}: {}", Found::PROBLEM));

    let has_settings = |state: &&StateDirectory| !matches!(state.has(state::CONFIG), Ok(false));

    let of_subjects = found
        .subjects
        .iter()
        .filter(has_settings)
        .flat_map(|state| {
            let config = Config::read(state).err().map(WakeError::from);
            let session = wake::session(state)
                .and_then(|session| Ok(records.find(&session)?.transcripts(&listing)?))
                .err();

            // What's wrong for all is said once.
            config
                .into_iter()
                .chain(session)
                .map(|error| wake::describe(&error))
                .filter(|problem| Some(problem) != of_all.as_ref())
                .map(|problem| format!("{}: {problem}", state.subject()))
        });

    Ok(of_all
        .iter()
        .cloned()
        .chain(others)
        .chain(of_subjects)
        .collect())
}

/// Looks for the subjects that are to be driven, starts a thread for each new one, and ends those
/// of any other.
fn rescan<'scope, 'env>(
    scope: &'scope Scope<'scope, 'env>,
    shared: &'env Shared<'env>,
    threads: &mut BTreeMap<Subject, Thread<'scope>>,
) -> Result<(), Unreadable> {
    let found = Found::read(&shared.options.states)?;
    let mut driven = BTreeMap::new();

    for name in &found.others {
        shared.leave_out(name, Found::PROBLEM);
    }

    for state in found.subjects {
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

    use crate::command_line::CommandLine;
    use crate::drive::testing::World;
    use crate::notice::Listeners;
    use crate::testing::last_reply;
    use crate::testing::prompt;
    use crate::testing::set_mode;
    use crate::testing::stopped_reply;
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

        std::thread::scope(|scope| {
            // It's over before the thread of `alpha` can start.
            world.shutdown.ask();
            rescan(scope, &shared, &mut BTreeMap::new()).unwrap();
        });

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
        drive(&shared, &world.state(), &AtomicBool::new(false));

        assert_eq!(left_out("alpha"), None);
    }

    #[test]
    fn check_says_what_is_wrong_with_any_subject() {
        let world = world(NOTHING);
        let Options {
            states,
            records,
            projects,
            ..
        } = &world.options;
        let in_states = format!("{}/", states.display());
        let check = || {
            let problems = check(states, records, projects).unwrap();

            problems.join("\n").replace(&in_states, "")
        };

        // One that a person has stopped is as it has to be, and so is one that they took out.
        world.write(state::STOPPED, "by a person");
        write(&world.path("states/delta/driver-outcome"), "{");

        assert_eq!(check(), "");

        write(&world.path("states/beta/driver.yaml"), "skips: OK");
        write(&world.path("states/docs.site/driver.yaml"), "");
        write(&world.path("states/gamma/session"), "local_1");
        write(
            &world.path("states/zeta/driver.yaml"),
            "audience: {team: The team}",
        );
        write(&world.path("states/zeta/session"), "local_7");

        let problems = check();
        let lines: Vec<&str> = problems.lines().collect();

        assert_eq!(lines.len(), 4, "{problems}");

        for (line, start) in lines.iter().zip([
            "docs.site: that's not a subject's ID",
            "beta: beta/driver.yaml can't be used: \"skips\" isn't a setting",
            "beta: there's no session: session is missing",
            "zeta: no session record for local_7 in ",
        ]) {
            assert!(line.starts_with(start), "{line}");
        }
    }

    #[test]
    fn check_says_once_what_is_wrong_for_all() {
        let world = world(NOTHING);
        let check = || {
            check(
                &world.options.states,
                &world.options.records,
                &world.options.projects,
            )
            .unwrap()
        };
        write(&world.path("states/driver.yaml"), "audiences: {team: All}");

        // Also if it keeps no subject from being driven yet.
        for name in ["alpha", "nobody"] {
            if name == "nobody" {
                world.remove(state::CONFIG);
            }

            let problems = check();

            assert_eq!(problems.len(), 1, "{problems:?}");
            assert!(problems[0].contains("\"audiences\" isn't a setting"));
        }
    }

    /// What a person does to the files of a subject.
    type Act = fn(&World);

    /// The settings for all subjects.
    fn all(world: &World) -> std::path::PathBuf {
        world.path("states/driver.yaml")
    }

    /// Has a failure be followed by a wait that no test outlasts.
    fn wait_long(world: &mut World) {
        world.options.retry_delay = Duration::from_secs(3600);
        world.options.max_retry_delay = Duration::from_secs(3600);
    }

    #[test]
    fn run_looks_again_once_its_settings_or_session_are_mended() {
        let cases: [(Act, Act); 3] = [
            (
                |world| world.write(state::CONFIG, "audience: shared"),
                |world| {
                    write(&all(world), "audience: {team: All}");
                },
            ),
            (
                |world| world.write(state::SESSION, "local_2"),
                |world| world.write(state::SESSION, "local_1"),
            ),
            (
                |world| {
                    write(&all(world), "audience: {team: All}");
                    set_mode(&all(world), 0o000);
                },
                |world| set_mode(&all(world), 0o644),
            ),
        ];

        for (spoil, mend) in cases {
            let mut world = world(NOTHING);
            wait_long(&mut world);
            spoil(&world);

            run_while(&world, || {
                wait_until("it fails", || world.has(state::ERROR));
                mend(&world);
                wait_until("it's read", || is_read(&world, "alpha"));
            });
        }
    }

    #[test]
    fn run_lets_go_of_a_subject_thats_paused_while_it_fails() {
        let mut world = world(NOTHING);
        wait_long(&mut world);
        world.options.rescan = Duration::from_secs(3600);
        world.write(state::CONFIG, "audience: shared");

        run_while(&world, || {
            wait_until("it fails", || world.has(state::ERROR));
            world.state().pause(None).unwrap();
            wait_until("it's let go", || !world.state().is_driven().unwrap());
        });
    }

    #[test]
    fn run_looks_again_if_the_settings_were_mended_during_the_try() {
        let lines = [prompt("m1", 1), last_reply("m2", 1), stopped_reply("m3", 2)];
        let mut world = World::new(&lines, NOTHING);
        wait_long(&mut world);
        world.write(state::CONFIG, "audience: shared");
        world.options.listeners =
            Listeners::new(Some(CommandLine::parse("sleep 2").unwrap()), None);

        run_while(&world, || {
            wait_until("it's told of the stop", || !world.marked().is_empty());
            write(&world.path("states/driver.yaml"), "audience: {team: All}");
            wait_until("it's read", || {
                world.read(state::CURSOR).as_deref() == Some("m3")
            });
        });
    }

    #[test]
    fn check_says_of_a_link_to_nowhere_only_what_it_is() {
        let world = world(NOTHING);
        std::os::unix::fs::symlink("nowhere/driver.yaml", world.path("states/driver.yaml"))
            .unwrap();

        let Options {
            states,
            records,
            projects,
            ..
        } = &world.options;
        let problems = check(states, records, projects).unwrap();

        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(!problems[0].contains(Found::PROBLEM), "{problems:?}");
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
    fn run_carries_out_what_came_of_a_call_on_a_paused_subject() {
        let world = world(NOTHING);
        world.write(state::CALLING, "m4");
        world.write(state::OUTCOME, "{");
        world.state().pause(Some("A move")).unwrap();

        run_while(&world, || {
            wait_until("it's carried out", || !world.has(state::OUTCOME));
        });

        assert_eq!(world.marked(), [["call"]]);
        assert!(world.is_stopped_for("paused: A move"));
        assert_eq!(world.prompts(), [""; 0]);
    }

    #[test]
    fn run_lets_go_of_a_paused_subject_only_once_its_call_is_carried_out() {
        let world = world("sleep 2; exit 77");

        // This is in the way of its log.
        let in_the_way = world.options.store.directory().with_file_name("alpha");

        run_while(&world, || {
            wait_until("it's called", || !world.prompts().is_empty());
            world.state().pause(None).unwrap();
            write(&in_the_way, "");
            wait_until("the call has ended", || world.has(state::OUTCOME));

            // It was dropped during the call, and isn't let go of for that.
            let lock = std::fs::File::open(world.state().path("driver")).unwrap();
            let started = std::time::Instant::now();

            while started.elapsed() < 3 * A_WHILE {
                assert!(lock.try_lock_shared().is_err());
                std::thread::sleep(Duration::from_millis(5));
            }

            std::fs::remove_file(&in_the_way).unwrap();
            wait_until("it's let go", || lock.try_lock_shared().is_ok());

            assert!(!world.has(state::OUTCOME));
        });

        assert_eq!(world.marked(), [["call"]]);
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
