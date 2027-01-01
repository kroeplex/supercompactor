//! Waits for the next time that a subject has to wake: once a turn of its session has ended, or
//! a reply was stopped.

use std::path::Path;
use std::time::Duration;
use std::time::SystemTime;

use crate::clock;
use crate::history::History;
use crate::id::Id;
use crate::index::Index;
use crate::index::contents::Contents;
use crate::projects::Transcript;
use crate::turns::ReadError;
use crate::turns::routine;

use super::config::Config;
use super::state;
use super::wake::Driven;
use super::wake::Seen;
use super::wake::WakeError;

/// How often it's looked whether anything has changed.
const INTERVAL: Duration = Duration::from_secs(1);

/// How long a turn that has ended is left to settle, as a line or two can still follow.
const SETTLING: Duration = Duration::from_secs(2);

/// How often the session is looked up again, in case that another record of it counts by now.
const LOOKUP: Duration = Duration::from_secs(60);

/// How long an index is kept in memory after the transcript last grew.
const KEPT: Duration = Duration::from_secs(60);

/// After how long a subject wakes that nothing has woken, to read what there is so far of a long
/// turn.
const QUIET: Duration = Duration::from_secs(6 * 60 * 60);

/// What a file looks like from outside, which changes whenever it's written to.
type Look = Option<(SystemTime, u64)>;

fn look(path: &Path) -> Look {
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
    record: std::path::PathBuf,
    record_look: Look,

    transcript: Transcript,
    transcript_look: Look,

    /// The transcript's index, while it's growing.
    index: Option<Index>,
    taken: Taken,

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
                taken: Taken::of(index.contents()),
                index: Some(index),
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

        if is_other || !is_due {
            return Ok(is_other);
        }

        let session = self.shared.options.records.find(&followed.session)?;
        followed.record_look = look(&session.record);
        followed.record = session.record;
        followed.looked_up = now;

        Ok(session.current.as_ref() != Some(&followed.transcript.id))
    }

    /// Moves the cursor if all that's new is routine, so that no model has to read it.
    fn pass_over_routine(&self, session: &Id) -> Result<bool, WakeError> {
        let config = self.state.read(state::CONFIG)?.unwrap_or_default();
        let config = Config::parse(&config)?;

        let (Some(routine), Some(cursor)) = (&config.routine, self.cursor()?) else {
            return Ok(false);
        };

        let indexes = self.read_indexes(session)?;

        let end = match routine::end(&History::of(&indexes), &cursor, routine) {
            Ok(end) => end,
            Err(ReadError::UnknownMessage(_)) => None,
            Err(ReadError::Unreadable(error)) => Err(error)?,
        };

        if let Some(end) = &end {
            self.state.write(state::CURSOR, &end.to_string())?;
        }

        Ok(end.is_some())
    }

    /// Waits for the next thing to wake for, after a wake that took in `seen`.
    pub fn follow(&self, seen: Seen) -> Result<Followup, WakeError> {
        let cache = &self.shared.options.cache;
        let started = clock::now();

        let Some(mut followed) = self.look_up(seen)? else {
            return Ok(Followup::Wake);
        };

        // When what's new will have settled.
        let mut settled: Option<Duration> = None;

        while !(self.is_over)() {
            self.shared.shutdown.sleep(INTERVAL);
            self.state.check()?;

            let now = clock::now();

            if self.has_moved(&mut followed)? || now.saturating_sub(started) >= QUIET {
                return Ok(Followup::Wake);
            }

            if followed.has_grown() {
                let index = match followed.index.take() {
                    Some(index) => index.update(&followed.transcript)?,
                    None => cache.open(&followed.transcript)?,
                };

                if followed.taken.has_news(index.contents()) {
                    settled = settled.or(Some(now + SETTLING));
                }

                followed.index = Some(index);
                followed.grew = now;
            }

            if settled.is_some_and(|settled| now >= settled)
                && let Some(index) = &followed.index
            {
                let taken = Taken::of(index.contents());

                // A stopped reply is no part of a routine.
                if taken.stops != followed.taken.stops
                    || !self.pass_over_routine(&followed.session)?
                {
                    return Ok(Followup::Wake);
                }

                followed.taken = taken;
                settled = None;
            }

            if settled.is_none() && now.saturating_sub(followed.grew) >= KEPT {
                // It's read again once the transcript grows.
                if let Some(mut index) = followed.index.take() {
                    cache.save(&mut index);
                }
            }
        }

        if let Some(mut index) = followed.index.take() {
            cache.save(&mut index);
        }

        Ok(Followup::Ended)
    }
}
