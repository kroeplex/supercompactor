//! Where records were read from: which transcripts are a session's. What came from one while the
//! session was held stays out of view.

use std::collections::BTreeSet;

use chrono::DateTime;
use chrono::Utc;

use crate::id::Id;
use crate::json::Object;
use crate::log::LogLine;
use crate::marks::Hold;
use crate::marks::Marks;
use crate::record::Text;
use crate::session::Records;
use crate::session::SessionError;
use crate::time;

/// Where a line's record says that it was read from.
pub struct Origin {
    /// The line's number among those of the log.
    pub index: usize,

    pub transcript: Text,
    pub session: Option<Text>,

    /// When the record was written, if that can be read.
    pub written: Option<DateTime<Utc>>,
}

impl Origin {
    /// Where the line at `index` was read from, if its record says so, even one that isn't valid.
    pub fn of_line(index: usize, line: &LogLine) -> Option<Self> {
        let record = Object::parse(&line.text)?;
        let source = record.get("source")?.object()?;
        let text = |name| Text::parse(&source.get(name)?.text()?);

        Some(Self {
            index,
            transcript: text("transcript")?,
            session: text("session"),
            written: record
                .get("time")
                .and_then(|time| time::parse(&time.text()?)),
        })
    }

    /// Where the records on these lines of a log were read from, as far as they say.
    pub fn of(lines: &[LogLine]) -> Vec<Self> {
        lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| Self::of_line(index, line))
            .collect()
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

        Origin::of_line(0, line).is_none_or(|origin| {
            origin.written.is_none() || (session.is_some() && origin.session.is_none())
        })
    })
}

/// The IDs of a session's transcripts, as its marks and the records that were read from it name
/// them.
pub fn named(session: &Text, origins: &[Origin], marks: &Marks<'_>) -> BTreeSet<Text> {
    let of_records = origins
        .iter()
        .filter(|origin| origin.session.as_ref() == Some(session))
        .map(|origin| &origin.transcript);

    marks
        .transcripts(session)
        .chain(of_records)
        .cloned()
        .collect()
}

/// The IDs of a session's transcripts, as the app's records of it on this computer have them.
pub fn recorded(sessions: &Records, session: &Text) -> Result<Vec<Text>, SessionError> {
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

/// The IDs of the transcripts that a record from one of these holds was read from, unless some line
/// says whose transcript it is.
fn unclaimed(origins: &[Origin], holds: &[Hold]) -> BTreeSet<Text> {
    let claimed: BTreeSet<&Text> = origins
        .iter()
        .filter(|origin| origin.session.is_some())
        .map(|origin| &origin.transcript)
        .collect();

    origins
        .iter()
        .filter(|origin| origin.is_during(holds))
        .map(|origin| &origin.transcript)
        .filter(|transcript| !claimed.contains(transcript))
        .cloned()
        .collect()
}

/// The IDs of the transcripts that are a session's, or could be. If the app has no record of it,
/// as on a computer that it never ran on, that goes for any that something was read from during
/// one of its `holds`, unless a line says whose it is. If the app's records can't be read, there can
/// be more, and the error comes with them.
pub fn possible(
    session: &Text,
    holds: &[Hold],
    origins: &[Origin],
    marks: &Marks<'_>,
    sessions: &Records,
) -> (BTreeSet<Text>, Option<SessionError>) {
    let (recorded, error) = match recorded(sessions, session) {
        Ok(recorded) => (recorded, None),
        Err(error) => (Vec::new(), Some(error)),
    };

    let mut transcripts = named(session, origins, marks);

    if recorded.is_empty() {
        transcripts.extend(unclaimed(origins, holds));
    }

    transcripts.extend(recorded);

    (transcripts, error)
}
