//! What a session's transcripts say, as far as they're there and can be read.

use crate::files::Unreadable;
use crate::history::History;
use crate::history::times::Times;
use crate::history::work::Work;
use crate::id::Id;
use crate::index::Index;
use crate::index::message::MessageId;
use crate::projects::Listing;
use crate::projects::Transcript;
use crate::session::Session;
use crate::session::SessionError;
use crate::status::Sources;

/// Why there's no telling from a session's transcripts how far it has got.
#[derive(Clone, Debug)]
pub struct Gap {
    pub why: String,

    /// Whether some of them can't be read, so that they could have a stop.
    pub is_unreadable: bool,
}

impl From<SessionError> for Gap {
    fn from(error: SessionError) -> Self {
        Self {
            why: error.to_string(),
            is_unreadable: matches!(
                error,
                SessionError::BrokenRecord { .. } | SessionError::Unreadable(_)
            ),
        }
    }
}

impl From<&Unreadable> for Gap {
    fn from(error: &Unreadable) -> Self {
        Self {
            why: error.to_string(),
            is_unreadable: true,
        }
    }
}

impl From<Unreadable> for Gap {
    fn from(error: Unreadable) -> Self {
        Self::from(&error)
    }
}

/// What was found of a session's transcripts.
#[derive(Debug, Default)]
pub struct Traced {
    /// Their indexes, the oldest first.
    indexes: Vec<Index>,

    /// If the current one isn't among them, why not.
    gap: Option<Gap>,
}

/// How far a session has got, and what it left open.
#[derive(Debug, Default)]
pub struct Progress {
    /// When its turns ended, if that can be read.
    pub times: Option<Times>,

    pub work: Work,

    /// What isn't known of it, and why.
    pub notes: Vec<String>,

    /// Whether some of its transcripts can't be read, so that they could have a stop.
    pub is_unreadable: bool,
}

/// What's missing for `times` to tell whether a session has been read up to now.
fn describe_gaps(times: &Times, cursor: Option<&str>) -> Vec<String> {
    let gaps = [
        cursor.is_none().then_some("no cursor"),
        (cursor.is_some() && !times.found).then_some("cursor not found"),
        times.last_turn_end.is_none().then_some("no turn end yet"),
    ];

    gaps.into_iter().flatten().map(str::to_owned).collect()
}

impl Traced {
    pub fn history(&self) -> History<'_> {
        History::of(&self.indexes)
    }

    /// Why a stop could be missing from the history, if one could.
    pub fn doubt(&self) -> Option<&str> {
        let gap = self.gap.as_ref().filter(|gap| gap.is_unreadable);

        gap.map(|gap| gap.why.as_str())
    }

    /// How far the session, whose history this is, has got beyond `cursor`. There's no telling
    /// without its current transcript.
    pub fn progress(&self, history: &History<'_>, cursor: Option<&str>) -> Progress {
        let mut progress = Progress::default();

        if let Some(gap) = &self.gap {
            progress.notes.push(gap.why.clone());
            progress.is_unreadable = gap.is_unreadable;
        } else {
            let times = history.times(cursor.map(MessageId::of).as_ref());
            progress.notes = describe_gaps(&times, cursor);
            progress.times = Some(times);

            match history.work() {
                Ok(work) => progress.work = work,
                Err(error) => {
                    progress.notes.push(error.to_string());
                    progress.is_unreadable = true;
                }
            }
        }

        progress
    }
}

/// The transcripts of `session` that are in these projects, and why the current one isn't, if so.
fn find(
    session: &Session,
    projects: &Listing,
) -> Result<(Vec<Transcript>, Option<Gap>), Unreadable> {
    let gap = session.current_transcript(projects).err().map(Gap::from);

    Ok((session.remains(projects)?, gap))
}

impl Sources {
    fn index(&self, session: &Id) -> Result<Traced, Gap> {
        let record = self.sessions.find(session)?;
        let mut found = find(&record, self.listing.as_ref()?)?;

        // It may have started a new one since the projects were listed.
        if found.1.is_some() {
            found = find(&record, &self.projects.list()?)?;
        }

        let (transcripts, gap) = found;

        let indexes: Result<Vec<Index>, Unreadable> = transcripts
            .iter()
            .map(|transcript| self.cache.open(transcript))
            .collect();

        let mut indexes = indexes?;

        if gap.is_some() {
            // In place of the current one. Nothing writes to those before it any more, so a last
            // line that was cut off stays so.
            indexes.push(Index::new(session));
        }

        Ok(Traced { indexes, gap })
    }

    /// Brings up to date the indexes of a session's transcripts, as far as they're there.
    pub(super) fn trace(&self, session: &Id) -> Traced {
        self.index(session).unwrap_or_else(|gap| Traced {
            gap: Some(gap),
            ..Traced::default()
        })
    }
}
