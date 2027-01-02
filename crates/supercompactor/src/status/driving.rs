//! How a subject is driven, as its state directory says.

use chrono::DateTime;
use chrono::Utc;

use crate::drive::state;
use crate::drive::state::StateDirectory;
use crate::drive::state::StateError;
use crate::id::Id;
use crate::time;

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

    /// Why it's stopped, and what failed last, if that's still tried.
    pub error: Option<String>,

    /// Whether what was tried last failed. One that's stopped isn't tried any more, also
    /// if a program has yet to let go of it, unless it has what came of a call.
    pub is_failing: bool,

    /// Since when nothing drives it, if nothing does and that's known.
    pub stopped_since: Option<DateTime<Utc>>,

    /// Since when it has failed, if it does and that's known.
    pub failing_since: Option<DateTime<Utc>>,
}

/// The time that `text` starts with, if it does.
fn parse_time(text: Option<&str>) -> Option<DateTime<Utc>> {
    text?.split_whitespace().next().and_then(time::parse)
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

        let [cursor, summarizer, failure, failing_since, why] = [
            state::CURSOR,
            state::SUMMARIZER,
            state::ERROR,
            state::FAILING_SINCE,
            state::STOPPED,
        ]
        .map(&mut read);

        // The time is in the same file, so only one of these can say what's wrong with it.
        let is_running = state.is_driven().map_err(&mut note);
        let released = matches!(is_running, Ok(false))
            .then(|| state.read(state::LOCK).map_err(&mut note).ok().flatten())
            .flatten();
        let is_running = is_running.unwrap_or_default();

        let mut has = |name| state.has(name).map_err(&mut note).unwrap_or_default();
        let is_driven = is_running || has(state::CONFIG);

        // A person who writes the file may leave the time out, or do so long after `drive` let the
        // subject go.
        let stopped_since = [&why, &released]
            .into_iter()
            .filter_map(|text| parse_time(text.as_deref()))
            .min()
            .filter(|_| !is_running);

        let failing_since = parse_time(failing_since.as_deref()).filter(|_| failure.is_some());

        // The file counts even if nothing could be written to it.
        let why = why.map_or_else(String::new, |why| format!(" {why}"));
        let stop = has(state::STOPPED)
            .then(|| format!("stopped{why}; {}", state.how_to_resume(why.trim_start())));

        // One that's stopped is still tried until what came of its last call is carried
        // out.
        let is_tried = stop.is_none() || has(state::OUTCOME);
        let failure = failure.filter(|_| is_tried);
        let is_failing = is_driven && failure.is_some();
        let errors: Vec<String> = stop.into_iter().chain(failure).collect();

        Self {
            session: session.ok().flatten().filter(|written| !written.is_empty()),
            current,
            cursor,
            summarizer,
            is_driven,
            is_running,
            is_failing,
            error: (is_driven && !errors.is_empty()).then(|| errors.join("; ")),
            stopped_since,
            failing_since,
        }
    }
}
