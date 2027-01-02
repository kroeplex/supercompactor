//! How a mark stands by all of its records.

use chrono::DateTime;
use chrono::Utc;

use crate::marks::Entry;
use crate::marks::Hold;
use crate::marks::Standing;
use crate::marks::stops;
use crate::name::Slug;
use crate::record::Evidence;
use crate::record::OneLine;
use crate::record::State;
use crate::record::Text;
use crate::time;

/// What a record of a mark said, for a person to follow how it came to stand as it does.
#[derive(Clone, Debug)]
pub struct Step {
    /// When it was written, or the one before it if that can't be read.
    pub time: DateTime<Utc>,

    pub state: State,

    /// The person who decided it, if one did.
    pub by: Option<OneLine>,
}

/// How a mark stands.
#[derive(Clone, Debug)]
pub struct Overview {
    pub session: Text,
    pub reason: Slug,

    /// What the latest record has it in, except that it's only cleared once nothing of it stands.
    pub state: State,

    /// Whether it holds its session.
    pub is_held: bool,

    /// Whether something that nobody cleared can't be read, so that it may say more than this.
    pub is_unreadable: bool,

    /// Everything that was noticed so far, and each time that a person held the session.
    pub evidence: Vec<Evidence>,

    /// When its latest record was written. Another machine's can turn up later that's from before.
    pub since: DateTime<Utc>,

    /// What tells its records from any others. A mark without any has one too, which a clear can be
    /// held to: it's refused once there are some.
    pub digest: String,

    /// Each time over which it held its session, the earliest first.
    pub holds: Vec<Hold>,

    /// What each of its records said, in the log's order.
    pub history: Vec<Step>,
}

impl Overview {
    /// How the mark with these records stands, if marked sessions are held since `switched_on`. A
    /// mark has at least one record.
    pub(super) fn of(entries: &[Entry<'_>], switched_on: Option<DateTime<Utc>>) -> Option<Self> {
        let latest = entries.last()?;
        let standing = Standing::of(entries);

        let history = entries
            .iter()
            .map(|entry| Step {
                time: entry.written.unwrap_or(entry.time),
                state: entry.mark.state,
                by: entry.mark.by.clone(),
            })
            .collect();

        Some(Self {
            session: latest.mark.session.clone(),
            reason: latest.mark.reason.clone(),
            state: super::state(entries),
            is_held: standing.is_held(switched_on),
            is_unreadable: standing.holding.iter().any(|entry| !entry.is_readable),
            evidence: super::listed(entries),
            since: latest.time,
            digest: super::digest_all(entries),
            holds: super::holds(entries, switched_on),
            history,
        })
    }

    /// How a mark has to be taken of which nothing is known, not even whether there is one.
    pub fn unknown(session: Text) -> Self {
        Self {
            session,
            reason: Slug::REFUSAL,
            state: State::Contaminated,
            is_held: true,
            is_unreadable: true,
            evidence: Vec::new(),
            since: DateTime::UNIX_EPOCH,
            digest: super::digest_all(&[]),
            holds: vec![Hold::WHOLE],
            history: Vec::new(),
        }
    }

    /// The same mark, of which nothing is recorded yet.
    pub fn unrecorded(self) -> Self {
        Self {
            since: DateTime::UNIX_EPOCH,
            digest: super::digest_all(&[]),
            history: Vec::new(),
            ..self
        }
    }

    /// The same mark, which holds its session if `stopped` does. That's the mark as it will be once
    /// all stops are recorded.
    pub fn held_by(self, stopped: &Self) -> Self {
        let is_cleared = self.state == State::Cleared;

        if stopped.is_held {
            Self {
                state: if is_cleared {
                    stopped.state
                } else {
                    self.state
                },
                is_held: true,
                holds: stopped.holds.clone(),
                ..self
            }
        } else {
            self
        }
    }

    /// The same mark, on a session that `other` holds too, which is another subject's. It has the
    /// stops of both then.
    pub fn joined_with(self, other: &Self) -> Self {
        let more = stops::missing(&other.evidence, &self.evidence);
        let evidence = self.evidence.iter().chain(more).cloned().collect();

        let mut holds = [self.holds.as_slice(), &other.holds].concat();
        holds.sort_by_key(|hold| (hold.start, hold.end));
        holds.dedup();

        Self {
            evidence,
            holds,
            is_unreadable: self.is_unreadable || other.is_unreadable,
            ..self.held_by(other)
        }
    }

    /// The same mark, if there may be more to it than could be read.
    pub fn in_doubt(self) -> Self {
        Self {
            state: match self.state {
                State::Cleared => State::Contaminated,
                state => state,
            },
            is_held: true,
            is_unreadable: true,
            holds: vec![Hold::WHOLE],
            ..self
        }
    }

    /// What was noticed so far, which a person's hold isn't.
    pub fn noticed(&self) -> impl Iterator<Item = &Evidence> {
        self.evidence.iter().filter(|item| item.kind != Slug::HOLD)
    }

    /// The times of what was noticed, the earliest first, without those that can't be read.
    pub fn times(&self) -> Vec<&Text> {
        let mut times: Vec<(DateTime<Utc>, &Text)> = self
            .noticed()
            .filter_map(|noticed| Some((time::parse_as_utc(noticed.time.as_str())?, &noticed.time)))
            .collect();

        times.sort();
        times.into_iter().map(|(_, text)| text).collect()
    }
}
