//! How a subject is driven, as its state directory says.

use crate::drive::state;
use crate::drive::state::StateDirectory;
use crate::drive::state::StateError;
use crate::id::Id;

/// The session that a subject is about now.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum Current {
    /// None is named.
    #[default]
    None,

    Known(Id),

    /// There's no telling which one.
    Unknown,
}

impl Current {
    pub fn id(&self) -> Option<&Id> {
        match self {
            Self::Known(id) => Some(id),
            Self::None | Self::Unknown => None,
        }
    }
}

/// What a subject's state directory says.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Driving {
    /// The ID of the subject's session, as it's written.
    pub session: Option<String>,

    /// What that says.
    pub current: Current,

    /// The last message that was read.
    pub cursor: Option<String>,

    /// The session that summarizes the subject in place of `drive`.
    pub summarizer: Option<String>,

    /// Whether the subject is for `drive` to summarize.
    pub is_driven: bool,

    /// Whether a program drives it now.
    pub is_running: bool,

    /// Why `drive` stopped with it, or else what failed last, if that still does.
    pub error: Option<String>,
}

/// The ID of the subject's session, as it's written, if any is.
fn read_session(state: &StateDirectory) -> Result<Option<String>, StateError> {
    let written = match state.read(state::SESSION)? {
        // A file without one isn't the same as no file.
        None => state.has(state::SESSION)?.then(String::new),
        written => written,
    };

    Ok(written)
}

/// What a `session` file says. Adds to `notes` why it's not the ID of a session, if so.
fn parse_session(read: &Result<Option<String>, StateError>, notes: &mut Vec<String>) -> Current {
    let (current, note) = match read {
        Ok(Some(written)) => match Id::parse(written) {
            Ok(id) => (Current::Known(id), None),
            Err(error) => (Current::Unknown, Some(error.to_string())),
        },
        Ok(None) => (Current::None, Some("no session file".to_owned())),
        Err(error) => (Current::Unknown, Some(error.to_string())),
    };

    notes.extend(note);

    current
}

impl Driving {
    /// Reads what `state` says. Adds to `notes` why something of it can't be read, which then counts
    /// as missing.
    pub fn read(state: &StateDirectory, notes: &mut Vec<String>) -> Self {
        let session = read_session(state);
        let current = parse_session(&session, notes);

        let mut note = |error: StateError| notes.push(error.to_string());
        let mut read = |name| state.read(name).map_err(&mut note).ok().flatten();

        let [cursor, summarizer, failure, why] = [
            state::CURSOR,
            state::SUMMARIZER,
            state::ERROR,
            state::STOPPED,
        ]
        .map(&mut read);

        let is_running = state.is_driven().map_err(&mut note).unwrap_or_default();
        let mut has = |name| state.has(name).map_err(&mut note).unwrap_or_default();
        let is_driven = is_running || has(state::CONFIG);

        // The file counts even if nothing could be written to it.
        let stop = has(state::STOPPED).then(|| {
            format!(
                "stopped{}; remove {} to resume after its window",
                why.map(|why| format!(" {why}")).unwrap_or_default(),
                state.path(state::STOPPED).display()
            )
        });

        Self {
            session: session.ok().flatten().filter(|written| !written.is_empty()),
            current,
            cursor,
            summarizer,
            is_driven,
            is_running,
            error: stop.or(failure).filter(|_| is_driven),
        }
    }
}
