//! Waits for the next time that a subject has to wake: once a turn of its session has ended, or
//! a reply was stopped.

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::SystemTime;

use crate::clock;
use crate::drive::config::Config;
use crate::drive::state;
use crate::drive::wake::Driven;
use crate::drive::wake::Seen;
use crate::drive::wake::WakeError;
use crate::history::History;
use crate::id::Id;
use crate::index::Index;
use crate::index::cache::Cache;
use crate::index::contents::Contents;
use crate::projects::Transcript;
use crate::turns::ReadError;
use crate::turns::routine;

/// How often it's looked whether anything has changed.
const INTERVAL: Duration = Duration::from_secs(1);

/// How long a turn that has ended is left to settle, as a line or two can still follow.
const SETTLING: Duration = Duration::from_secs(2);

/// How often the session is looked up again, in case that another record of it counts by now.
const LOOKUP: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    Duration::from_secs(60)
};

/// How long an index is kept in memory after the transcript last grew.
const KEPT: Duration = Duration::from_secs(60);

/// After how long a subject wakes that nothing has woken, to read what there is so far of a long
/// turn.
const QUIET: Duration = Duration::from_secs(6 * 60 * 60);

/// What a file looks like from outside, which changes whenever it's written to.
pub type Look = Option<(SystemTime, u64)>;

pub fn look(path: &Path) -> Look {
    let metadata = path.metadata().ok()?;

    Some((metadata.modified().ok()?, metadata.len()))
}

/// How much of a transcript was taken in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Taken {
    messages: usize,
    stops: usize,
}

impl Taken {
    fn of(contents: &Contents) -> Self {
        Self {
            messages: contents.messages.len(),
            stops: contents.stops.stops.len(),
        }
    }

    /// Whether a turn has ended since, or a reply was stopped. If there's less than before, it's
    /// another file, so anything can have happened.
    fn has_news(self, contents: &Contents) -> bool {
        let now = Self::of(contents);
        let is_less = now.messages < self.messages || now.stops < self.stops;

        is_less || now.stops > self.stops || {
            let new = contents.messages.iter().skip(self.messages);

            new.into_iter().any(|message| message.is_final_reply)
        }
    }
}

/// The transcript that a session is writing, and the record that says so.
struct Followed {
    session: Id,
    record: PathBuf,
    record_look: Look,

    transcript: Transcript,
    transcript_look: Look,

    /// What the last wake took in.
    seen: Seen,

    /// The transcript's index, while it's growing.
    index: Option<Index>,
    taken: Taken,

    /// When what's new will have settled, if that's something to wake for.
    settled: Option<Duration>,

    looked_up: Duration,
    grew: Duration,
}

impl Followed {
    /// Whether the transcript was written to since the last time that this was asked.
    fn has_grown(&mut self) -> bool {
        let now = self.transcript.path.as_deref().and_then(look);
        let has_grown = now != self.transcript_look;
        self.transcript_look = now;

        has_grown
    }

    /// Saves the index, and keeps it in memory no longer.
    fn let_go(&mut self, cache: &Cache) {
        if let Some(mut index) = self.index.take() {
            cache.save(&mut index);
        }
    }
}

/// Whether a subject is to wake, or isn't to be driven any longer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Followup {
    Wake,
    Ended,
}

impl Driven<'_> {
    /// Looks up the session's transcript, to follow it from here on. Gives `None` if there's news
    /// already since `seen`.
    fn look_up(&self, seen: Seen) -> Result<Option<Followed>, WakeError> {
        let options = self.shared.options;
        let id = self.session()?;
        let session = options.records.find(&id)?;
        let record_look = look(&session.record);
        let listing = options.projects.list()?;
        let transcripts = session.transcripts(&listing)?;

        // Looked at before they're read, so that what's added meanwhile shows.
        let transcript_look = transcripts
            .last()
            .and_then(|transcript| look(transcript.path.as_deref()?));

        let mut indexes: Vec<Index> = transcripts
            .iter()
            .map(|transcript| options.cache.open(transcript))
            .collect::<Result<_, _>>()?;

        let history = History::of(&indexes);
        let cursor = self.cursor()?;
        let has_news = history.stops().stops.len() != seen.stops
            || history.times(cursor.as_ref()).oldest_unread.is_some();

        let now = clock::now();

        Ok(transcripts
            .last()
            .cloned()
            .zip(indexes.pop())
            .filter(|_| !has_news)
            .map(|(transcript, index)| Followed {
                session: id,
                record: session.record,
                record_look,
                transcript,
                transcript_look,
                seen,
                taken: Taken::of(index.contents()),
                index: Some(index),
                settled: None,
                looked_up: now,
                grew: now,
            }))
    }

    /// Whether the subject is another session by now, or its session writes another transcript.
    fn has_moved(&self, followed: &mut Followed) -> Result<bool, WakeError> {
        let is_other = self.session()? != followed.session;
        let record_look = look(&followed.record);
        let now = clock::now();

        let is_due =
            record_look != followed.record_look || now.saturating_sub(followed.looked_up) >= LOOKUP;

        Ok(if is_other || !is_due {
            is_other
        } else {
            let session = self.shared.options.records.find(&followed.session)?;
            let listing = self.shared.options.projects.list()?;
            let transcripts = session.transcripts(&listing)?;
            let current = transcripts.last();

            followed.record_look = look(&session.record);
            followed.record = session.record;
            followed.looked_up = now;

            // It can go on in another copy of the same one, as in another project's directory.
            let place = |transcript: &Transcript| (transcript.id.clone(), transcript.path.clone());

            current.map(place) != Some(place(&followed.transcript))
        })
    }

    /// Moves the cursor if all that's new is routine, so that no model has to read it. A stopped reply
    /// is no part of a routine, and neither is a subagent's.
    fn pass_over_routine(&self, session: &Id, seen: Seen) -> Result<bool, WakeError> {
        let config = Config::read(self.state())?;

        let end = if let Some(routine) = &config.routine
            && let Some(cursor) = self.cursor()?
        {
            let indexes = self.read_indexes(session)?;
            let history = History::of(&indexes);
            let has_new_stop = history.stops().stops.len() != seen.stops;

            match routine::end(&history, &cursor, routine) {
                Ok(end) => end.filter(|_| !has_new_stop),
                Err(ReadError::UnknownMessage(_)) => None,
                Err(ReadError::Unreadable(error)) => Err(error)?,
            }
        } else {
            None
        };

        if let Some(end) = &end {
            self.move_cursor(session, &end.to_string(), "a routine turn")?;
        }

        Ok(end.is_some())
    }

    /// Takes in what was added to the transcript since the last look. Tells whether that's
    /// something to wake for.
    fn look_again(&self, followed: &mut Followed, now: Duration) -> Result<bool, WakeError> {
        let cache = &self.shared.options.cache;

        if followed.has_grown() {
            let index = match followed.index.take() {
                Some(index) => index.update(&followed.transcript)?,
                None => cache.open(&followed.transcript)?,
            };

            if followed.taken.has_news(index.contents()) {
                followed.settled = followed.settled.or(Some(now + SETTLING));
            }

            followed.index = Some(index);
            followed.grew = now;
        }

        let taken = followed
            .index
            .as_ref()
            .filter(|_| followed.settled.is_some_and(|settled| now >= settled))
            .map(|index| Taken::of(index.contents()));

        let is_time = match taken {
            Some(taken) if self.pass_over_routine(&followed.session, followed.seen)? => {
                followed.taken = taken;
                followed.settled = None;

                false
            }
            taken => taken.is_some(),
        };

        // It's read again once the transcript grows.
        if followed.settled.is_none() && now.saturating_sub(followed.grew) >= KEPT {
            followed.let_go(cache);
        }

        Ok(is_time)
    }

    /// Waits for the next thing to wake for.
    fn watch(&self, followed: &mut Followed) -> Result<Followup, WakeError> {
        let started = clock::now();

        loop {
            if (self.is_over)() {
                break Ok(Followup::Ended);
            }

            self.shared.shutdown.sleep(INTERVAL);
            self.locked.check()?;

            if self.state().has(state::STOPPED)? {
                break Ok(Followup::Ended);
            }

            let now = clock::now();
            let is_quiet = now.saturating_sub(started) >= QUIET;

            if is_quiet || self.has_moved(followed)? || self.look_again(followed, now)? {
                break Ok(Followup::Wake);
            }
        }
    }

    /// Waits for the next thing to wake for, after a wake that took in `seen`.
    pub fn follow(&self, seen: Seen) -> Result<Followup, WakeError> {
        Ok(match self.look_up(seen)? {
            Some(mut followed) => {
                let followup = self.watch(&mut followed)?;
                followed.let_go(&self.shared.options.cache);

                followup
            }
            None => Followup::Wake,
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    use crate::drive::state::StateError;
    use crate::drive::testing::World;
    use crate::testing::last_reply;
    use crate::testing::prompt;
    use crate::testing::stopped_reply;

    /// Longer than it takes to wake for what's new.
    const A_WHILE: Duration = Duration::from_secs(5);

    fn turn() -> Vec<String> {
        vec![prompt("m1", 1), last_reply("m2", 1)]
    }

    fn turn_and(more: &[String]) -> Vec<String> {
        [&turn(), more].concat()
    }

    /// A world where all of this turn has been read.
    fn world() -> World {
        let world = World::new(&turn(), "");
        world.write(state::CURSOR, "m2");

        world
    }

    /// Follows the subject while this is done to it, and asks it to end after a while.
    fn follow(world: &World, act: impl FnOnce() + Send) -> Result<Followup, WakeError> {
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(INTERVAL / 2);
                act();
                std::thread::sleep(A_WHILE);
                world.shutdown.ask();
            });

            world.with(|driven| driven.follow(Seen { stops: 0 }))
        })
    }

    #[test]
    fn follow_wakes_once_a_turn_has_ended() {
        for more in [
            vec![prompt("m3", 2), last_reply("m4", 2)],
            vec![stopped_reply("m3", 2)],
        ] {
            let world = world();
            let followup = follow(&world, || world.write_session("t1", &turn_and(&more)));

            assert!(matches!(followup, Ok(Followup::Wake)), "{more:?}");
        }
    }

    #[test]
    fn follow_lets_a_turn_settle_before_it_wakes() {
        let world = world();
        let started = clock::now();

        // As it's written while this goes on, it's seen at the first look, and no earlier.
        let followup = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(INTERVAL / 2);
                world.write_session("t1", &turn_and(&[prompt("m3", 2), last_reply("m4", 2)]));
            });

            world.with(|driven| driven.follow(Seen { stops: 0 }))
        });

        assert!(matches!(followup, Ok(Followup::Wake)));
        assert!(clock::now() - started >= INTERVAL + SETTLING);
    }

    #[test]
    fn follow_sleeps_while_a_turn_goes_on() {
        let world = world();
        let followup = follow(&world, || {
            world.write_session("t1", &turn_and(&[prompt("m3", 2)]));
        });

        assert!(matches!(followup, Ok(Followup::Ended)));
    }

    #[test]
    fn follow_wakes_at_once_for_what_it_missed() {
        for more in [
            vec![prompt("m3", 2), last_reply("m4", 2)],
            vec![stopped_reply("m3", 2)],
        ] {
            let world = world();
            world.write_session("t1", &turn_and(&more));

            let started = clock::now();
            let followup = world.with(|driven| driven.follow(Seen { stops: 0 }));

            assert!(matches!(followup, Ok(Followup::Wake)), "{more:?}");
            assert!(clock::now() - started < INTERVAL);
        }
    }

    #[test]
    fn follow_passes_over_what_is_routine() {
        let world = world();
        let config = world.state().path(state::CONFIG);
        crate::testing::write(&config, "audience: {team: The team}\nskip: Waiting");

        // Nobody asked for anything, and it says nothing.
        let followup = follow(&world, || {
            world.write_session("t1", &turn_and(&[last_reply("m3", 2)]));
        });

        assert!(matches!(followup, Ok(Followup::Ended)));
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m3"));
    }

    #[test]
    fn follow_wakes_for_a_stop_whatever_is_routine() {
        let world = world();
        let followup = follow(&world, || {
            world.write_session(
                "t1",
                &turn_and(&[stopped_reply("m3", 2), last_reply("m4", 2)]),
            );
        });

        assert!(matches!(followup, Ok(Followup::Wake)));
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m2"));
    }

    #[test]
    fn follow_wakes_for_another_transcript_or_session() {
        let world = world();
        let followup = follow(&world, || world.write_session("t2", &turn()));

        assert!(matches!(followup, Ok(Followup::Wake)));

        let other = self::world();
        let followup = follow(&other, || {
            other.write(state::SESSION, "local_2");
        });

        assert!(matches!(followup, Ok(Followup::Wake)));
    }

    #[test]
    fn follow_wakes_if_the_transcript_goes_on_in_another_copy() {
        let world = world();
        let copy = world.path("projects/q/t1.jsonl");
        let more = turn_and(&[prompt("m3", 2), last_reply("m4", 2)]).join("\n") + "\n";
        let followup = follow(&world, || {
            crate::testing::write(&copy, &more);
        });

        assert!(matches!(followup, Ok(Followup::Wake)));
    }

    #[test]
    fn follow_wakes_for_a_subagents_stop_whatever_is_routine() {
        let world = world();
        let subagent = world.path("projects/p/t1/subagents/agent-a1.jsonl");
        let followup = follow(&world, || {
            crate::testing::write(&subagent, &(stopped_reply("s1", 2) + "\n"));
            world.write_session("t1", &turn_and(&[last_reply("m3", 2)]));
        });

        assert!(matches!(followup, Ok(Followup::Wake)));
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m2"));
    }

    #[test]
    fn follow_ends_once_the_subject_is_paused() {
        let world = world();

        world.with(|driven| {
            world.state().pause(None).unwrap();

            std::thread::scope(|scope| {
                scope.spawn(|| {
                    std::thread::sleep(A_WHILE);
                    world.shutdown.ask();
                });

                let followup = driven.follow(Seen { stops: 0 });

                assert!(matches!(followup, Ok(Followup::Ended)));
                assert!(!world.shutdown.is_asked());
            });
        });
    }

    #[test]
    fn follow_ends_with_the_state_directory() {
        let world = world();
        let state = world.options.states.join("alpha");
        let followup = follow(&world, || {
            std::fs::rename(&state, world.path("removed")).unwrap();
        });

        assert!(matches!(
            followup,
            Err(WakeError::State(StateError::Gone(_)))
        ));
    }
}
