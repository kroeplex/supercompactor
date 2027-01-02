//! Where records were read from: which transcripts are a session's. What came from one while the
//! session was held stays out of view.

use std::collections::BTreeMap;
use std::collections::BTreeSet;

use chrono::DateTime;
use chrono::Utc;

use crate::holding::Holding;
use crate::id::Id;
use crate::json::Object;
use crate::log::AllLogs;
use crate::log::LogLine;
use crate::marks::Hold;
use crate::marks::Marks;
use crate::record::Text;
use crate::session::Records;
use crate::session::SessionError;
use crate::time;

/// Where a line's record says that it was read from.
#[derive(Debug)]
pub struct Origin {
    pub transcript: Text,
    pub session: Option<Text>,

    /// When the record was written, if that can be read.
    pub written: Option<DateTime<Utc>>,
}

impl Origin {
    /// Where a line's record was read from, if it says so, even one that isn't valid.
    pub fn of_line(line: &LogLine) -> Option<Self> {
        let record = Object::parse(&line.text)?;
        let source = record.get("source")?.object()?;
        let text = |name| Text::parse(&source.get(name)?.text()?);

        Some(Self {
            transcript: text("transcript")?,
            session: text("session"),
            written: record
                .get("time")
                .and_then(|time| time::parse(&time.text()?)),
        })
    }

    /// Where the records on these lines of a log were read from, as far as they say.
    pub fn of(lines: &[LogLine]) -> Vec<Self> {
        lines.iter().filter_map(Self::of_line).collect()
    }

    /// Whether the record was written during one of these holds.
    pub fn is_during(&self, holds: &[Hold]) -> bool {
        self.written
            .is_some_and(|time| holds.iter().any(|hold| hold.covers(time)))
    }
}

/// Whether a line's record says that it was read from somewhere, but not where or when in a way that
/// can be read.
pub fn is_unclear(line: &LogLine) -> bool {
    let record = Object::parse(&line.text);
    let source = record
        .as_ref()
        .and_then(|record| record.get("source"))
        .filter(|source| !source.is_null());

    source.is_some_and(|source| {
        let session = source
            .object()
            .and_then(|source| source.get("session"))
            .filter(|session| !session.is_null());

        Origin::of_line(line).is_none_or(|origin| {
            origin.written.is_none() || (session.is_some() && origin.session.is_none())
        })
    })
}

/// The IDs of a session's transcripts, as the app's records of it on this computer have them.
fn recorded(sessions: &Records, session: &Text) -> Result<Vec<Text>, SessionError> {
    // The app never made one with a name that isn't an ID.
    let records = match Id::parse(session.as_str()) {
        Ok(id) => sessions.all(&id)?,
        Err(_) => Vec::new(),
    };

    Ok(records
        .iter()
        .flat_map(|record| record.transcript_ids())
        .filter_map(|id| Text::parse(id.as_str()))
        .collect())
}

/// What a store's logs say of whose a transcript is. It takes all of them, as subjects can follow
/// the same session.
#[derive(Debug, Default)]
pub struct Origins {
    /// Where each record was read from, as far as it says.
    records: Vec<Origin>,

    /// The transcripts of each session, as its marks and the records that were read from it name
    /// them.
    named: BTreeMap<Text, BTreeSet<Text>>,

    /// The transcripts of which some record says whose they are.
    claimed: BTreeSet<Text>,
}

impl Origins {
    /// What can be read of these logs says.
    pub fn of(logs: &AllLogs) -> Self {
        // Which transcripts a mark names doesn't depend on whether it holds anything.
        let never = Holding::NEVER;
        let mut origins = Self::default();

        for log in logs.iter() {
            let marks = Marks::new(log, &never);

            for session in marks.sessions() {
                origins.name(session, marks.transcripts(session).cloned());
            }

            let (lines, _) = log.legible();

            for origin in lines.iter().filter_map(Origin::of_line) {
                if let Some(session) = &origin.session {
                    origins.name(session, [origin.transcript.clone()]);
                    origins.claimed.insert(origin.transcript.clone());
                }

                origins.records.push(origin);
            }
        }

        origins
    }

    /// Takes in that these transcripts are the session's.
    fn name(&mut self, session: &Text, transcripts: impl IntoIterator<Item = Text>) {
        self.named
            .entry(session.clone())
            .or_default()
            .extend(transcripts);
    }

    /// The IDs of a session's transcripts, as its marks and the records that were read from it name
    /// them.
    pub fn named(&self, session: &Text) -> BTreeSet<Text> {
        self.named.get(session).cloned().unwrap_or_default()
    }

    /// The IDs of the transcripts that a record from one of these holds was read from, unless some
    /// record says whose transcript it is.
    fn unclaimed(&self, holds: &[Hold]) -> impl Iterator<Item = &Text> {
        self.records
            .iter()
            .filter(|origin| origin.is_during(holds))
            .map(|origin| &origin.transcript)
            .filter(|transcript| !self.claimed.contains(transcript))
    }

    /// The IDs of the transcripts that are a session's, or could be. If the app has no record of it,
    /// as on a computer that it never ran on, that goes for any that something was read from during
    /// one of its `holds`, unless a record says whose it is. If the app's records can't be read,
    /// there can be more, and the error comes with them.
    pub fn possible(
        &self,
        session: &Text,
        holds: &[Hold],
        sessions: &Records,
    ) -> (BTreeSet<Text>, Option<SessionError>) {
        let (recorded, error) = match recorded(sessions, session) {
            Ok(recorded) => (recorded, None),
            Err(error) => (Vec::new(), Some(error)),
        };

        let mut transcripts = self.named(session);

        if recorded.is_empty() {
            transcripts.extend(self.unclaimed(holds).cloned());
        }

        transcripts.extend(recorded);

        (transcripts, error)
    }
}
