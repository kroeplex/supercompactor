//! Marks: what a subject's log says of the sessions that something was noticed in, such as a
//! reply that the model's safeguards stopped, and when that holds them.
//!
//! Whatever can't be read counts as what holds a session longer.

mod stops;
mod overview;
mod decision;

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::DateTime;
use chrono::TimeDelta;
use chrono::Utc;
use sha2::Digest;
use sha2::Sha256;

use crate::holding::Holding;
use crate::holding::Unsure;
use crate::log::Log;
use crate::log::LogLine;
use crate::log::UnreadableLog;
pub use crate::marks::decision::Decision;
pub use crate::marks::decision::Signature;
pub use crate::marks::decision::Target;
pub use crate::marks::decision::Undecided;
pub use crate::marks::overview::Overview;
pub use crate::marks::overview::Step;
use crate::marks::stops::Known;
use crate::marks::stops::Stop;
use crate::name::Slug;
use crate::record::Evidence;
use crate::record::Kind;
use crate::record::Mark;
use crate::record::OneLine;
use crate::record::Record;
use crate::record::State;
use crate::record::Text;
use crate::record::UnreadableRecord;
use crate::time;
use crate::time::Moment;

/// How long before its first stop a hold starts.
const LEAD: TimeDelta = TimeDelta::hours(1);

/// The least that one time can be after another.
const MOMENT: TimeDelta = TimeDelta::microseconds(1);

/// What a record of a mark says.
#[derive(Clone, Debug)]
struct Entry<'a> {
    /// The line that it's on, or `None` if it has yet to be written.
    line: Option<&'a LogLine>,

    /// When it says that it was written, if that can be read.
    written: Option<DateTime<Utc>>,

    /// When it was written. If that can't be read, or is before the last record of the same
    /// mark, it's when that one was.
    time: DateTime<Utc>,

    /// The mark. If the record can't be read, it's one that stands, with what can be.
    mark: Mark,
    is_readable: bool,

    /// A digest of its line, if it's one that holds the session whatever it lists: it can't be
    /// read, or a person made it and it doesn't list itself as a hold.
    holding: Option<Text>,
}

impl Entry<'_> {
    fn is_clear(&self) -> bool {
        self.mark.state == State::Cleared
    }

    /// What it lists. An earlier record is only of interest in a clear, and some versions carry it
    /// on.
    fn stops(&self) -> Vec<Stop<'_>> {
        let evidence = self.mark.evidence.iter();

        stops::read(evidence.filter(|item| self.is_clear() || item.kind != Slug::MARK))
    }

    /// Whether this came after `other`, which is before it in the subject's log: on the same
    /// branch, or by its time. Between branches, the log's order isn't enough, as a record whose
    /// clock was ahead takes the records after it along.
    fn is_after(&self, other: &Self) -> bool {
        let is_later = self
            .written
            .zip(other.written)
            .is_some_and(|(written, other)| written >= other);

        let log = |entry: &Self| entry.line.map(|line| Arc::clone(&line.place.log));

        is_later || log(self) == log(other)
    }
}

/// What tells this from any other: for a line, it's what a clear lists its record by.
fn digest(contents: &[u8]) -> Option<Text> {
    let digest: String = Sha256::digest(contents)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();

    Text::parse(&digest)
}

/// What tells these records of a mark from any others, whatever branches they're on, or `None` if
/// none of them has been written.
fn digest_all(entries: &[Entry<'_>]) -> Option<Text> {
    let lines: Vec<&[u8]> = entries
        .iter()
        .filter_map(|entry| Some(&entry.line?.text[..]))
        .collect();

    digest(&lines.join(&b'\n')).filter(|_| !lines.is_empty())
}

/// What a hold that was `written` then lists itself by. Another machine can have one from the same
/// second, also by the same person, but each has a branch of its own.
fn name_hold(written: Moment, by: &OneLine, branch: &str) -> String {
    format!("{written} {} on {branch}", by.as_str())
}

/// Whether `mark` is a person's hold that lists itself.
fn lists_itself(mark: &Mark, written: Option<DateTime<Utc>>) -> bool {
    let before_branch = written
        .and_then(Moment::new)
        .zip(mark.by.as_ref())
        .map(|(written, by)| name_hold(written, by, ""));

    // No branch has a space in its name, so what has one is somebody else's.
    let is_itself = |hold: &Evidence| {
        before_branch
            .as_deref()
            .and_then(|start| hold.message.as_str().strip_prefix(start))
            .is_some_and(|branch| !branch.contains(' '))
    };

    mark.evidence
        .iter()
        .filter(|item| item.kind == Slug::HOLD)
        .any(is_itself)
}

/// Every stop and hold that any of these records lists, the latest record's first.
fn listed(entries: &[Entry<'_>]) -> Vec<Evidence> {
    let mut stops: Vec<Evidence> = Vec::new();

    for entry in entries.iter().rev() {
        let more: Vec<Evidence> = stops::missing(&entry.mark.evidence, &stops)
            .into_iter()
            .filter(|item| item.kind != Slug::MARK)
            .cloned()
            .collect();

        stops.extend(more);
    }

    stops
}

/// The time in `found` of a line that `listed` is, if that's later. Whoever listed it may not have
/// known yet since when marked sessions are held. But no line is from after the first record of it.
fn later_time<'a>(listed: &Evidence, found: &'a [Evidence], entries: &[Entry]) -> Option<&'a Text> {
    let read = |stop: &Evidence| time::parse_as_utc(stop.time.as_str());
    let is_it = |stop: &Evidence| stop.message == listed.message;

    let found = found
        .iter()
        .find(|stop| stop.kind == Slug::LINE && is_it(stop))?;
    let first = entries
        .iter()
        .find(|entry| entry.mark.evidence.iter().any(is_it))?;

    let is_later = read(listed)
        .zip(read(found))
        .is_some_and(|(listed, found)| {
            listed < found && first.written.is_none_or(|written| found <= written)
        });

    is_later.then_some(&found.time)
}

/// What stands of a mark, by its records so far.
#[derive(Debug, Default)]
struct Standing<'a> {
    /// The stops and holds that nobody cleared. Writers can miss each other's records, so that a
    /// clear or a later record lacks one. It stands all the same.
    stops: BTreeSet<Stop<'a>>,

    /// The records that hold the session whatever they list, and that no clear came after.
    holding: Vec<&'a Entry<'a>>,

    /// Every stop that a person cleared, and whether anyone cleared anything.
    cleared: Known<'a>,
    has_clear: bool,

    /// When the latest record that isn't a clear was written, if that can be read.
    latest: Option<DateTime<Utc>>,
}

impl<'a> Standing<'a> {
    /// Takes in the next record, but not that it's a clear if it is one.
    fn notice(&mut self, entry: &'a Entry<'a>) {
        let stops = entry.stops().into_iter();
        let is_holding = entry
            .holding
            .as_ref()
            .is_some_and(|digest| !self.cleared.has_record(digest));

        self.stops
            .extend(stops.filter(|stop| !self.cleared.has(stop)));
        self.holding.extend(is_holding.then_some(entry));

        if !entry.is_clear() {
            self.latest = entry.written.map(|_| entry.time);
        }
    }

    /// Takes in that the record is a clear that was noticed last, if it is one.
    fn clear(&mut self, entry: &'a Entry<'a>) {
        if entry.is_clear() {
            self.cleared.add(&entry.stops(), entry.time);
            self.stops.retain(|stop| !self.cleared.has(stop));
            self.holding.retain(|earlier| {
                let is_listed = earlier
                    .holding
                    .as_ref()
                    .is_some_and(|digest| self.cleared.has_record(digest));

                // One that lists all that was known then can't be meant for a record that it
                // doesn't list.
                !is_listed && (entry.mark.lists_all || !entry.is_after(earlier))
            });
            self.has_clear = true;
        }
    }

    /// What stands by all of these records.
    fn of(entries: &'a [Entry<'a>]) -> Self {
        let mut standing = Self::default();

        for entry in entries {
            standing.notice(entry);
            standing.clear(entry);
        }

        standing
    }

    /// Whether the mark holds its session, if marked sessions are held since `switched_on`. A stop
    /// from before that doesn't hold one, unless a person said so.
    fn is_held(&self, switched_on: Option<DateTime<Utc>>) -> bool {
        let is_after = |switched_on| {
            self.stops
                .iter()
                .any(|stop| stop.is_hold || stop.time.is_none_or(|time| time >= switched_on))
        };

        switched_on.is_some_and(|switched_on| !self.holding.is_empty() || is_after(switched_on))
    }

    /// The stops that say when a hold starts. If a line's time was corrected, so that it holds the
    /// session, the one from before that is left out.
    fn starting(&self, switched_on: Option<DateTime<Utc>>) -> impl Iterator<Item = &Stop<'a>> {
        let is_corrected = move |stop: &Stop<'_>| {
            stop.is_line
                && stop.time < switched_on
                && self.stops.iter().any(|other| {
                    other.is_line && other.message == stop.message && other.time >= switched_on
                })
        };

        self.stops.iter().filter(move |stop| !is_corrected(stop))
    }

    /// What `entry` lists that nobody cleared.
    fn news<'b>(&self, entry: &'b Entry<'_>) -> Vec<Stop<'b>> {
        let stops = entry.stops().into_iter();

        stops.filter(|stop| !self.cleared.has(stop)).collect()
    }

    /// When the hold starts that the latest record is part of, if marked sessions are held since
    /// `switched_on`: some time before its first stop, or before the record if that's earlier, as
    /// it is without a stop. If nothing says when its first stop was, that's the epoch.
    fn start(&self, switched_on: Option<DateTime<Utc>>) -> DateTime<Utc> {
        let is_unknown = self.stops.iter().any(|stop| stop.time.is_none())
            || self
                .holding
                .iter()
                .any(|entry| !entry.is_readable && self.news(entry).is_empty());

        self.starting(switched_on)
            .filter_map(|stop| stop.time)
            .chain(self.latest)
            .min()
            .filter(|_| !is_unknown)
            .map_or(DateTime::UNIX_EPOCH, |first| first - LEAD)
    }

    /// Whether a person cleared the mark, and nothing of it stands. One that missed a stop, or that
    /// came before a hold, leaves it standing.
    fn is_cleared(&self) -> bool {
        self.has_clear && self.stops.is_empty() && self.holding.is_empty()
    }
}

/// What the latest record of a mark has it in, except that it's only cleared once nothing of it
/// stands.
fn state(entries: &[Entry<'_>]) -> State {
    let is_cleared = Standing::of(entries).is_cleared();

    let state = entries
        .iter()
        .rev()
        .map(|entry| entry.mark.state)
        .find(|state| is_cleared == (*state == State::Cleared));

    state.unwrap_or(State::Contaminated)
}

/// When a session that's held was first stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Stopped {
    /// The time of its first stop, or of a line before that which could be one. A line has the
    /// time of another message, or the switch-on's.
    pub first: DateTime<Utc>,

    /// The time of the first that isn't such a line, if there's one.
    pub certain: Option<DateTime<Utc>>,
}

impl Stopped {
    fn at(stop: &Stop<'_>) -> Option<Self> {
        let first = stop.time?;

        Some(Self {
            first,
            certain: (!stop.is_line).then_some(first),
        })
    }

    /// The earlier times of both.
    pub fn or_earlier(self, other: Self) -> Self {
        Self {
            first: self.first.min(other.first),
            certain: self.certain.into_iter().chain(other.certain).min(),
        }
    }
}

/// A time over which a session is held. What was recorded of it then stays out of view for
/// good.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Hold {
    pub start: DateTime<Utc>,

    /// When a person cleared the mark, or `None` while it holds.
    pub end: Option<DateTime<Utc>>,
}

impl Hold {
    /// One over everything that a session ever did.
    pub const WHOLE: Self = Self {
        start: DateTime::UNIX_EPOCH,
        end: None,
    };

    /// Whether `time` is in it.
    pub fn covers(&self, time: DateTime<Utc>) -> bool {
        self.start <= time && self.end.is_none_or(|end| time < end)
    }
}

/// When `clear` came into effect. That was after each stop that it lists, and after that was first
/// `recorded`, whatever the clocks say.
fn cleared_at(
    clear: &Entry<'_>,
    recorded: impl Fn(&Stop<'_>) -> Option<DateTime<Utc>>,
) -> DateTime<Utc> {
    clear
        .stops()
        .iter()
        .flat_map(|stop| [stop.time.map(|time| time + MOMENT), recorded(stop)])
        .flatten()
        .fold(clear.time, DateTime::max)
}

/// For each of these records of a mark, when it came into effect if it's a clear.
fn clears(entries: &[Entry<'_>]) -> Vec<Option<DateTime<Utc>>> {
    let mut noticed = Known::default();
    let mut repeated = Known::default();

    for entry in entries.iter().filter(|entry| !entry.is_clear()) {
        let (held, stopped): (Vec<Stop<'_>>, Vec<Stop<'_>>) =
            entry.stops().into_iter().partition(|stop| stop.is_hold);

        noticed.add(&held, entry.time);

        // Besides holds, a person's record repeats what another one has, even if the log has it
        // first.
        let known = match entry.mark.by {
            Some(_) => &mut repeated,
            None => &mut noticed,
        };

        known.add(&stopped, entry.time);
    }

    let recorded = |stop: &Stop<'_>| noticed.recorded(stop).or_else(|| repeated.recorded(stop));

    entries
        .iter()
        .map(|entry| entry.is_clear().then(|| cleared_at(entry, recorded)))
        .collect()
}

/// Each time over which a mark with these records held its session. A clear ends one for every
/// stop that it lists, even one that no record before it has.
fn holds(entries: &[Entry<'_>], switched_on: Option<DateTime<Utc>>) -> Vec<Hold> {
    let mut holds: Vec<Hold> = Vec::new();
    let mut standing = Standing::default();

    // When every clear so far had taken effect.
    let mut cleared = None;

    for (entry, clear) in entries.iter().zip(clears(entries)) {
        cleared = cleared.max(clear);
        standing.notice(entry);

        if standing.is_held(switched_on) {
            let start = standing.start(switched_on);

            match holds.last_mut().filter(|hold| hold.end.is_none()) {
                Some(hold) => hold.start = hold.start.min(start),
                None => holds.push(Hold { start, end: None }),
            }
        }

        standing.clear(entry);

        if !standing.is_held(switched_on)
            && let Some(hold) = holds.last_mut().filter(|hold| hold.end.is_none())
        {
            hold.end = cleared;
        }
    }

    holds
}

/// From when on a session may be read that has a mark with these records but isn't held, or
/// `None` if nobody cleared it, so that all of it may be. What came before a clear stays unread.
fn readable_from(entries: &[Entry<'_>]) -> Option<DateTime<Utc>> {
    clears(entries).into_iter().flatten().max()
}

/// Why a session that's held may turn out not to be. Nothing that can't be made up for may come
/// of the verdict then, such as passing over what was said in the session.
#[derive(Clone, Copy, Debug)]
pub enum Doubt<'a> {
    /// There's no telling since when marked sessions are held, and the session is only held if
    /// that's early enough.
    Holding(&'a Unsure),

    /// The log can't be read in full, so there could be a mark on any session, or a clear.
    Log(&'a UnreadableLog),
}

/// Whether a session is held.
#[derive(Clone, Copy, Debug)]
#[must_use]
pub enum Verdict<'a> {
    Free {
        /// From when on it may be read, or `None` if all of it may be.
        from: Option<DateTime<Utc>>,
    },

    Held {
        doubt: Option<Doubt<'a>>,
    },
}

/// What changed about a mark.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Change {
    /// The mark to record.
    pub mark: Mark,

    /// The message of each stop that it lists and that no record of it did.
    pub new_stops: Vec<Text>,
}

/// The marks in a subject's log, and since when marked sessions are held.
#[derive(Debug)]
pub struct Marks<'a> {
    /// Each mark's records, by its session and its reason.
    histories: BTreeMap<(Text, Slug), Vec<Entry<'a>>>,

    /// Why the log may have more marks than these, if so.
    unreadable: Option<&'a UnreadableLog>,

    /// Since when they're held, as the log has it in a way that can be read.
    recorded: Option<DateTime<Utc>>,

    /// Since when they're held, as the whole store and the machine have it.
    holding: &'a Holding,
}

impl<'a> Marks<'a> {
    /// Adds what the next record of a mark says, which is in `line`, if it has been written yet,
    /// and is from `written`, if that can be read.
    fn add(
        &mut self,
        line: Option<&'a LogLine>,
        written: Option<DateTime<Utc>>,
        mark: Mark,
        is_readable: bool,
    ) {
        let entries = self
            .histories
            .entry((mark.session.clone(), mark.reason.clone()))
            .or_default();

        let latest = entries.last().map(|entry| entry.time);
        let time = written.into_iter().chain(latest).max();

        let is_holding = !is_readable
            || (mark.by.is_some() && mark.state != State::Cleared && !lists_itself(&mark, written));

        entries.push(Entry {
            line,
            written,
            time: time.unwrap_or(DateTime::UNIX_EPOCH),
            mark,
            is_readable,
            holding: line
                .filter(|_| is_holding)
                .and_then(|line| digest(&line.text)),
        });
    }

    /// The marks in `log`. If more than what can be read of it may be there, each session counts
    /// as held, as the mark that's missing could be on any.
    pub fn new(log: &'a Log, holding: &'a Holding) -> Self {
        let (lines, unreadable) = log.legible();

        let mut marks = Self {
            histories: BTreeMap::new(),
            unreadable,
            recorded: log.switched_on(),
            holding,
        };

        for line in lines {
            match &line.record {
                Ok(Record {
                    time,
                    kind: Kind::Contaminated(mark),
                    ..
                }) => marks.add(Some(line), Some(time.time()), mark.clone(), true),

                Err(UnreadableRecord::Mark { legible, .. }) => {
                    marks.add(Some(line), legible.time, legible.mark.clone(), false);
                }

                // The log has no line for the first two, but counts as one that can't be read in
                // full.
                Err(
                    UnreadableRecord::Line
                    | UnreadableRecord::Nameless(_)
                    | UnreadableRecord::Holding(_)
                    | UnreadableRecord::Other(_),
                )
                | Ok(_) => {}
            }
        }

        marks
    }

    /// The records of each mark on `session`, whatever its reason.
    fn of(&self, session: &Text) -> impl Iterator<Item = &[Entry<'a>]> {
        self.histories
            .iter()
            .filter(move |((marked, _), _)| marked == session)
            .map(|(_, entries)| entries.as_slice())
    }

    /// Every session that has a mark.
    pub fn sessions(&self) -> BTreeSet<&Text> {
        self.histories.keys().map(|(session, _)| session).collect()
    }

    /// The transcripts that `session`'s marks name.
    pub fn transcripts(&self, session: &Text) -> impl Iterator<Item = &Text> {
        self.of(session)
            .flatten()
            .flat_map(|entry| &entry.mark.evidence)
            .map(|stop| &stop.transcript)
    }

    /// The marks that a person cleared and that nothing stands of, by their session and reason.
    pub fn cleared(&self) -> BTreeSet<&(Text, Slug)> {
        self.histories
            .iter()
            .filter(|(_, entries)| Standing::of(entries).is_cleared())
            .map(|(mark, _)| mark)
            .collect()
    }

    /// Whether `session` has a mark, whatever its state.
    pub fn is_marked(&self, session: &Text) -> bool {
        self.of(session).next().is_some()
    }

    /// What the latest record of the mark on `session` for a stopped reply says.
    pub fn latest(&self, session: &Text) -> Option<&Mark> {
        let entries = self.histories.get(&(session.clone(), Slug::REFUSAL))?;

        entries.last().map(|entry| &entry.mark)
    }

    /// The earliest time that's known to be one since when marked sessions are held.
    pub fn known(&self) -> Option<DateTime<Utc>> {
        self.recorded.into_iter().chain(self.holding.since()).min()
    }

    /// Since when marked sessions are held. If that could be earlier than anything that's known,
    /// it's before every stop.
    pub fn switched_on(&self) -> Option<DateTime<Utc>> {
        match self.holding.doubt() {
            Some(_) => Some(DateTime::<Utc>::MIN_UTC),
            None => self.known(),
        }
    }

    /// Whether `session` is held.
    pub fn judge(&self, session: &Text) -> Verdict<'a> {
        let is_held = |switched_on| {
            self.of(session)
                .any(|entries| Standing::of(entries).is_held(switched_on))
        };

        let doubt = self.unreadable.map(Doubt::Log);

        if doubt.is_some() || is_held(self.known()) {
            Verdict::Held { doubt }
        } else if is_held(self.switched_on()) {
            Verdict::Held {
                doubt: self.holding.doubt().map(|doubt| Doubt::Holding(doubt)),
            }
        } else {
            Verdict::Free {
                from: self
                    .of(session)
                    .filter_map(readable_from)
                    .max()
                    .filter(|_| self.switched_on().is_some()),
            }
        }
    }

    /// Each time over which `session` was held, by when it started. There's one for each of its
    /// marks that held it, so they can overlap.
    pub fn holds(&self, session: &Text) -> Vec<Hold> {
        let mut holds: Vec<Hold> = if self.unreadable.is_none() {
            self.of(session)
                .flat_map(|entries| holds(entries, self.switched_on()))
                .collect()
        } else {
            vec![Hold::WHOLE]
        };

        holds.sort_by_key(|hold| hold.start);
        holds
    }

    /// How each mark stands, the one with the latest record first.
    pub fn overviews(&self) -> Vec<Overview> {
        let mut overviews: Vec<Overview> = self
            .histories
            .values()
            .filter_map(|entries| Overview::of(entries, self.switched_on()))
            .map(|overview| match self.unreadable {
                Some(_) => overview.in_doubt(),
                None => overview,
            })
            .collect();

        overviews.sort_by(|left, right| {
            let by_name = || (&left.session, &left.reason).cmp(&(&right.session, &right.reason));

            right.since.cmp(&left.since).then_with(by_name)
        });
        overviews
    }

    /// When `session` was first stopped, by the stops that nobody cleared and whose time can be
    /// read.
    pub fn stopped(&self, session: &Text) -> Option<Stopped> {
        self.of(session)
            .filter_map(|entries| {
                let standing = Standing::of(entries);
                let stops = standing.starting(self.switched_on());

                stops
                    .filter(|stop| !stop.is_hold)
                    .filter_map(Stopped::at)
                    .reduce(Stopped::or_earlier)
            })
            .reduce(Stopped::or_earlier)
    }

    /// Since when marked sessions are held, if the log has to be told so that every machine holds
    /// the subject's sessions, also with version 0.1.0, which goes by this log alone.
    pub fn unrecorded_switch_on(&self) -> Option<Moment> {
        let since = self.holding.since()?;
        let is_news = self.recorded.is_none_or(|recorded| since < recorded);

        Moment::new(since).filter(|_| is_news)
    }

    /// Takes in that `found` are the stops in `session`'s transcripts, or one that isn't in any.
    /// Returns the mark to record at `now`, or `None` if there's no news. A mark keeps every
    /// stop that it ever had, and only a person ends it.
    ///
    /// `is_live` is whether one of them is a reply that's still in what the session works with,
    /// rather than undone by a rewind.
    pub fn update(
        &mut self,
        session: &Text,
        found: &[Evidence],
        is_live: bool,
        now: Moment,
    ) -> Option<Change> {
        let entries = self
            .histories
            .get(&(session.clone(), Slug::REFUSAL))
            .map_or(&[][..], Vec::as_slice);

        let mut known = listed(entries);
        let mut is_corrected = false;

        for stop in &mut known {
            if let Some(time) = later_time(stop, found, entries) {
                stop.time = time.clone();
                is_corrected = true;
            }
        }

        let new = stops::missing(found, &known);
        let new_stops: Vec<Text> = new.iter().map(|stop| stop.message.clone()).collect();
        let latest = entries.last().map(|entry| &entry.mark);

        // Nothing in the transcripts undoes the stop of a call, as it isn't in them.
        let has_call = known
            .iter()
            .chain(found)
            .any(|stop| stop.kind == Slug::CALL);

        let is_line = |stop: &Evidence| stop.kind == Slug::LINE;
        let is_any_line_new = new.iter().any(|stop| is_line(stop));

        // Older versions don't know of lines, so one that's listed already leaves the mark as they
        // have it.
        let is_line_live = found.iter().any(is_line)
            && latest.is_none_or(|latest| latest.state != State::LooksClean);

        let is_live = has_call || is_live || is_any_line_new || is_line_live;

        let state = if is_live || found.is_empty() {
            State::Contaminated
        } else {
            State::LooksClean
        };

        // Older versions go by the latest record alone, so it has to have every stop, and a line's
        // right time.
        let is_behind = latest.is_some_and(|latest| match latest.state {
            State::Cleared => !Standing::of(entries).stops.is_empty(),
            _ => is_corrected || !stops::missing(&known, &latest.evidence).is_empty(),
        });

        let is_changed = latest.is_some_and(|latest| {
            latest.state != State::Cleared
                && latest.state != state
                && (has_call || !found.is_empty())
        });

        let mark = (is_behind || is_changed || !new.is_empty()).then(|| Mark {
            session: session.clone(),
            reason: Slug::REFUSAL,
            state,
            evidence: known.iter().chain(new).cloned().collect(),
            by: None,
            lists_all: false,
        });

        if let Some(mark) = &mark {
            self.add(None, Some(now.time()), mark.clone(), true);
        }

        mark.map(|mark| Change { mark, new_stops })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::log::OfBranch;
    use crate::testing;
    use crate::time;

    /// That marked sessions are never held, as far as anything but the log says.
    static NEVER: Holding = Holding::NEVER;

    /// A time on the first day, as a log has it.
    fn at(hour: u32) -> String {
        format!("2026-12-01T{hour:02}:00:00Z")
    }

    fn moment(hour: u32) -> DateTime<Utc> {
        time::parse(&at(hour)).unwrap()
    }

    fn text(text: &str) -> Text {
        Text::parse(text).unwrap()
    }

    /// The JSON of a stopped reply at this time.
    fn stop(message: &str, time: &str) -> String {
        format!(r#"{{"message":"{message}","time":"{time}","transcript":"t-1","kind":"reply"}}"#)
    }

    /// The JSON of a mark's record, with the rest of its fields.
    fn mark(hour: u32, state: &str, stops: &[&String], more: &str) -> String {
        let stops: Vec<&str> = stops.iter().map(|stop| stop.as_str()).collect();

        format!(
            concat!(
                r#"{{"time":"{}","subject":"alpha","type":"contaminated","topic":"stopped""#,
                r#","title":"Stopped","text":"A reply.","audience":"team","session":"local_1""#,
                r#","reason":"refusal","state":"{}","evidence":[{}]{}}}"#
            ),
            at(hour),
            state,
            stops.join(","),
            more,
        )
    }

    /// The JSON of a mark that a person made, for no stop.
    fn by_hand(hour: u32) -> String {
        mark(hour, "contaminated", &[], r#","by":"Ada""#)
    }

    /// The JSON of a record that holding was switched on.
    fn switch_on(time: &str) -> String {
        format!(
            concat!(
                r#"{{"time":"2026-12-01T00:00:00Z","subject":"alpha","type":"holding""#,
                r#","topic":"holding","title":"On","text":"On.","audience":"team""#,
                r#","enforce_from":"{}"}}"#
            ),
            time
        )
    }

    /// The marks in a log that has these lines on each branch, if it's otherwise held since then.
    fn marks_on<'a>(branches: &[&[String]], holding: &'a Holding) -> Marks<'a> {
        let of_branches = branches
            .iter()
            .enumerate()
            .map(|(i, lines)| OfBranch {
                name: format!("branch {i}").into(),
                contents: Ok(lines.join("\n").into_bytes()),
            })
            .collect();

        // The marks borrow the log, and a test can do without getting its memory back.
        Marks::new(Box::leak(Box::new(Log::new(of_branches))), holding)
    }

    /// The marks in a log with these lines, if it's otherwise held since then.
    fn marks_with<'a>(lines: &[String], holding: &'a Holding) -> Marks<'a> {
        marks_on(&[lines], holding)
    }

    /// The marks in a log in which holding was switched on at `hour`, and then these lines.
    fn marks_from(hour: u32, lines: &[String]) -> Marks<'static> {
        marks_with(&[&[switch_on(&at(hour))], lines].concat(), &NEVER)
    }

    /// The verdict on a session, in words.
    fn verdict(marks: &Marks<'_>, session: &str) -> &'static str {
        match marks.judge(&text(session)) {
            Verdict::Free { .. } => "free",
            Verdict::Held { doubt: None } => "held",
            Verdict::Held {
                doubt: Some(Doubt::Holding(_)),
            } => "held for when",
            Verdict::Held {
                doubt: Some(Doubt::Log(_)),
            } => "held for the log",
        }
    }

    /// From when on a session that isn't held may be read.
    fn readable_from(marks: &Marks<'_>, session: &str) -> Option<DateTime<Utc>> {
        match marks.judge(&text(session)) {
            Verdict::Free { from } => from,
            Verdict::Held { .. } => None,
        }
    }

    /// Whether these records hold their session, if holding was switched on at noon.
    fn is_held(lines: &[String]) -> bool {
        verdict(&marks_from(12, lines), "local_1") == "held"
    }

    /// When these records hold their session, if holding was switched on at midnight.
    fn holds(lines: &[String]) -> Vec<Hold> {
        marks_from(0, lines).holds(&text("local_1"))
    }

    /// A hold's start, and its end if it has one.
    fn hold(start: u32, end: Option<u32>) -> Hold {
        Hold {
            start: moment(start),
            end: end.map(moment),
        }
    }

    /// The evidence that a stop's JSON is.
    fn evidence(stop: &String) -> Evidence {
        let record = Record::read_stored(mark(20, "contaminated", &[stop], "").as_bytes());

        match record.unwrap().kind {
            Kind::Contaminated(mark) => mark.evidence.into_iter().next(),
            _ => None,
        }
        .unwrap()
    }

    /// The mark to record on `local_1` after these records, once `found` are its stops.
    fn update(lines: &[String], found: &[&String], is_live: bool) -> Option<Mark> {
        let found: Vec<Evidence> = found.iter().map(|stop| evidence(stop)).collect();
        let now = Moment::new(moment(23)).unwrap();

        marks_from(0, lines)
            .update(&text("local_1"), &found, is_live, now)
            .map(|change| change.mark)
    }

    /// The state of that mark, if there's news.
    fn updated(lines: &[String], found: &[&String], is_live: bool) -> Option<State> {
        update(lines, found, is_live).map(|mark| mark.state)
    }

    #[test]
    fn judge_goes_by_a_stop_from_the_switch_on() {
        for (state, time, is_held) in [
            ("contaminated", at(11), false),
            ("contaminated", at(12), true),
            ("contaminated", "2026-12-01T12:00:00".to_owned(), true),
            (
                "contaminated",
                "2026-12-01T12:30:00+01:00".to_owned(),
                false,
            ),
            ("contaminated", "?".to_owned(), true),
            ("looks_clean", at(13), true),
        ] {
            let marked = [mark(20, state, &[&stop("m-1", &time)], "")];

            assert_eq!(self::is_held(&marked), is_held, "{state} {time}");
            assert_eq!(verdict(&marks_with(&marked, &NEVER), "local_1"), "free");
        }

        assert!(!is_held(&[]));
    }

    #[test]
    fn judge_holds_for_a_person_whenever_it_stopped() {
        let old = stop("m-1", &at(3));
        let marked = mark(4, "contaminated", &[&old], r#","by":"Ada""#);
        let later = mark(21, "looks_clean", &[&old], "");
        let cleared = mark(22, "cleared", &[&old], r#","by":"Ada""#);

        assert!(is_held(std::slice::from_ref(&marked)));
        assert!(is_held(&[marked.clone(), later.clone()]));
        assert!(!is_held(&[marked, later, cleared]));
    }

    #[test]
    fn judge_holds_until_a_clear_lists_every_stop() {
        let one = stop("m-1", &at(13));
        let two = stop("m-2", &at(14));
        let marked = |stops: &[&String]| mark(15, "contaminated", stops, "");
        let cleared = |stops: &[&String]| mark(16, "cleared", stops, "");

        for (lines, is_held) in [
            (vec![marked(&[&one]), cleared(&[&one])], false),
            (
                vec![marked(&[&one]), cleared(&[&one]), marked(&[&one])],
                false,
            ),
            (
                vec![marked(&[&one]), cleared(&[&one]), marked(&[&one, &two])],
                true,
            ),
            // Two machines each found a stop, and the clear had only seen one of them.
            (
                vec![marked(&[&one]), marked(&[&two]), cleared(&[&two])],
                true,
            ),
            (
                vec![
                    marked(&[&one]),
                    marked(&[&two]),
                    cleared(&[&two]),
                    cleared(&[&one]),
                ],
                false,
            ),
            // The other machine's record came after the clear, which had seen the stop.
            (vec![cleared(&[&one, &two]), marked(&[&two])], false),
            (vec![marked(&[&one]), cleared(&[])], true),
        ] {
            assert_eq!(self::is_held(&lines), is_held, "{lines:#?}");
        }
    }

    #[test]
    fn judge_goes_by_the_logs_own_order() {
        let cleared = mark(17, "cleared", &[], "");

        // The clock of the machine that wrote the second one was behind.
        assert!(is_held(&[cleared.clone(), by_hand(16)]));
        assert!(!is_held(&[by_hand(18), cleared]));
    }

    /// Between two branches, a record from the future takes those after it along, so that the
    /// log has them after what was written later on the other branch.
    #[test]
    fn judge_holds_for_a_person_if_no_clear_came_later() {
        let holding = testing::holding(Some(moment(0)));
        let future = switch_on(&at(0)).replace("2026", "2030");
        let clear = |hour| mark(hour, "cleared", &[], "");
        let broken = mark(15, "contaminated", &[], r#","by":7"#);

        for hold in [by_hand(15), broken] {
            for (cleared, hold, expected) in [
                (clear(14), hold.clone(), "held"),
                (clear(15), hold.clone(), "free"),
                (clear(16), hold.clone(), "free"),
                (clear(16), hold.replace(&at(15), "?"), "held"),
            ] {
                let cleared = [future.clone(), cleared];
                let marks = marks_on(&[&cleared, &[hold]], &holding);

                assert_eq!(verdict(&marks, "local_1"), expected, "{cleared:#?}");
            }
        }
    }

    #[test]
    fn judge_knows_a_stop_without_a_message_by_its_time_and_transcript() {
        let known = stop("m-1", &at(13));
        let same = stop("unknown", "2026-12-01T14:00:00+01:00");
        let later = stop("unknown", &at(14));
        let elsewhere = same.replace("t-1", "t-2");
        let timeless = stop("m-2", "?");

        let is_covered = |cleared: &String, stopped: &String| {
            !is_held(&[
                mark(16, "cleared", &[cleared], ""),
                mark(17, "contaminated", &[stopped], ""),
            ])
        };

        assert!(is_covered(&known, &same));
        assert!(is_covered(&same, &known));
        assert!(!is_covered(&known, &later));
        assert!(!is_covered(&known, &elsewhere));
        assert!(!is_covered(&same, &timeless));
    }

    #[test]
    fn judge_counts_the_stops_that_nothing_tells_apart() {
        let one = stop("unknown", "?");
        let elsewhere = one.replace("t-1", "t-2");
        let timed = stop("unknown", &at(13));

        let is_covered = |cleared: &[&String], stops: &[&String]| {
            !is_held(&[
                mark(16, "cleared", cleared, ""),
                mark(17, "contaminated", stops, ""),
            ])
        };

        assert!(is_covered(&[&one], &[&one]));
        assert!(!is_covered(&[&one], &[&one, &one]));
        assert!(!is_covered(&[&one], &[&elsewhere]));
        assert!(!is_covered(&[&timed], &[&one]));
        assert!(!is_covered(&[&stop("m-1", "?")], &[&one]));
        assert!(is_covered(&[&one, &elsewhere, &one], &[&one, &one]));
    }

    #[test]
    fn judge_keeps_sessions_and_reasons_apart() {
        let stopped = stop("m-1", &at(13));
        let marked = mark(14, "contaminated", &[&stopped], "");
        let cleared = mark(15, "cleared", &[&stopped], "");
        let other_session = marked.replace("local_1", "local_2");
        let other_reason = marked.replace("refusal", "leak");

        let marks = marks_from(0, &[marked, other_session, cleared.clone()]);

        assert_eq!(verdict(&marks, "local_1"), "free");
        assert_eq!(verdict(&marks, "local_2"), "held");
        assert_eq!(verdict(&marks, "local_3"), "free");
        assert!(is_held(&[other_reason, cleared]));
    }

    #[test]
    fn judge_lets_a_mark_stand_that_cant_be_read() {
        let old = stop("m-1", &at(3));
        let broken = mark(14, "cleared", &[&old], r#","by":7"#);

        assert!(is_held(std::slice::from_ref(&broken)));
        assert!(is_held(&[mark(13, "cleared", &[&old], ""), broken.clone()]));
        assert!(!is_held(&[broken, mark(15, "cleared", &[&old], "")]));
    }

    #[test]
    fn judge_takes_a_mark_from_before_reasons() {
        let stopped = stop("m-1", &at(13));
        let as_before = |record: String| {
            record
                .replace("contaminated", "flagged")
                .replace(r#""reason":"refusal","#, "")
                .replace("evidence", "refusals")
        };

        let flagged = as_before(mark(14, "contaminated", &[&stopped], ""));
        let cleared = mark(15, "cleared", &[&stopped], "");

        assert!(is_held(std::slice::from_ref(&flagged)));
        assert!(!is_held(&[flagged, cleared]));
    }

    #[test]
    fn judge_holds_every_session_if_the_log_may_have_more() {
        let marked = by_hand(14);
        let nameless = marked.replace("local_1", " ");
        let (cut, _) = marked.split_at(marked.len() - 1);

        for line in [&nameless, cut] {
            let marks = marks_with(&[marked.clone(), line.to_owned()], &NEVER);

            let whole_time = Hold {
                start: DateTime::UNIX_EPOCH,
                end: None,
            };

            for session in ["local_1", "local_2"] {
                assert_eq!(verdict(&marks, session), "held for the log", "{line}");
                assert_eq!(marks.holds(&text(session)), [whole_time], "{line}");
            }
        }

        // What a newer version writes isn't a mark.
        let newer = r#"{"type":"newer"}"#.to_owned();

        assert!(!is_held(&[newer]));
    }

    #[test]
    fn judge_goes_by_the_first_switch_on_in_the_log() {
        let marked = mark(20, "contaminated", &[&stop("m-1", &at(12))], "");

        let verdict = |hours: &[u32]| {
            let switches = hours.iter().map(|hour| switch_on(&at(*hour)));
            let lines: Vec<String> = switches.chain([marked.clone()]).collect();

            verdict(&marks_with(&lines, &NEVER), "local_1")
        };

        assert_eq!(verdict(&[13, 12, 14]), "held");
        assert_eq!(verdict(&[13, 14]), "free");
    }

    #[test]
    fn judge_goes_by_the_earlier_of_the_log_and_the_setting() {
        let marked = mark(20, "contaminated", &[&stop("m-1", &at(12))], "");
        let (before, after) = (Some(11), Some(13));

        for (recorded, set, expected) in [
            (None, Ok(None), "free"),
            (None, Ok(before), "held"),
            (None, Ok(after), "free"),
            (after, Ok(before), "held"),
            (before, Ok(after), "held"),
            (after, Ok(after), "free"),
            // Only the setting holds the session, and nobody can tell what it is.
            (None, Err(()), "held for when"),
            (after, Err(()), "held for when"),
            (before, Err(()), "held"),
        ] {
            let holding = set.map_or_else(
                |()| testing::unsure(),
                |hour| testing::holding(hour.map(moment)),
            );
            let switch = recorded.map(|hour| switch_on(&at(hour)));
            let lines: Vec<String> = switch.into_iter().chain([marked.clone()]).collect();
            let marks = marks_with(&lines, &holding);

            assert_eq!(
                verdict(&marks, "local_1"),
                expected,
                "recorded {recorded:?}, set {set:?}"
            );
            assert_eq!(verdict(&marks, "local_2"), "free");
        }
    }

    #[test]
    fn judge_keeps_what_came_before_the_last_clear_out_of_view() {
        let old = stop("m-1", &at(13));
        let lines = [
            mark(14, "cleared", &[&old], ""),
            mark(15, "cleared", &[&old], "").replace("refusal", "leak"),
            mark(16, "cleared", &[&old], ""),
            mark(18, "contaminated", &[], "").replace("local_1", "local_2"),
        ];

        let marks = marks_from(0, &lines);

        assert_eq!(readable_from(&marks, "local_1"), Some(moment(16)));
        assert_eq!(readable_from(&marks, "local_2"), None);

        // Without holding, nothing was ever out of view.
        let never = marks_with(&lines, &NEVER);

        assert_eq!(readable_from(&never, "local_1"), None);
    }

    /// As when the clock of the machine that wrote the clear was behind.
    #[test]
    fn judge_keeps_what_came_before_the_mark_out_of_view() {
        let marks = marks_from(0, &[by_hand(16), mark(14, "cleared", &[], "")]);

        assert_eq!(readable_from(&marks, "local_1"), Some(moment(16)));
    }

    /// As when the clock of the machine that wrote the clear was behind.
    #[test]
    fn judge_keeps_a_stop_out_of_view_that_says_it_came_after_its_clear() {
        let stops = [stop("m-1", &at(17)), stop("m-2", &at(13))];
        let cleared = mark(14, "cleared", &stops.each_ref(), "");

        assert_eq!(
            readable_from(&marks_from(0, &[cleared]), "local_1"),
            Some(moment(17) + TimeDelta::microseconds(1))
        );
    }

    #[test]
    fn holds_start_an_hour_before_the_first_stop_and_end_at_the_clear() {
        let one = stop("m-1", &at(13));
        let two = stop("m-2", &at(18));
        let three = stop("m-4", &at(19));
        let earlier = stop("m-3", "2026-12-01T12:00:00");

        let lines = [
            mark(14, "contaminated", &[&one], ""),
            mark(15, "looks_clean", &[&one, &earlier], ""),
            mark(16, "cleared", &[&one, &earlier], ""),
            mark(20, "contaminated", &[&one, &earlier, &three, &two], ""),
        ];

        let second = marks_from(14, &lines).holds(&text("local_1"));
        let never = marks_with(&lines, &NEVER).holds(&text("local_1"));

        assert_eq!(holds(&lines), [hold(11, Some(16)), hold(17, None)]);
        assert_eq!(second, [hold(17, None)]);
        assert_eq!(never, []);
    }

    #[test]
    fn holds_go_by_the_earlier_of_the_log_and_the_setting() {
        let marked = mark(14, "contaminated", &[&stop("m-1", &at(13))], "");

        for (recorded, set) in [(None, 12), (Some(12), 15), (Some(15), 12)] {
            let holding = testing::holding(Some(moment(set)));
            let switch = recorded.map(|hour| switch_on(&at(hour)));
            let lines: Vec<String> = switch.into_iter().chain([marked.clone()]).collect();

            assert_eq!(
                marks_with(&lines, &holding).holds(&text("local_1")),
                [hold(12, None)],
                "recorded {recorded:?}, set {set}"
            );
        }
    }

    /// As when the clock of the machine that wrote the clear was behind. What was noticed
    /// before the mark was made may not come into view.
    #[test]
    fn holds_end_no_earlier_than_the_mark_was_made() {
        let lines = [by_hand(16), mark(14, "cleared", &[], "")];

        assert_eq!(holds(&lines), [hold(15, Some(16))]);
    }

    #[test]
    fn holds_go_on_if_a_clear_missed_a_stop() {
        let one = stop("m-1", &at(13));
        let two = stop("m-2", &at(14));

        let lines = [
            mark(15, "contaminated", &[&one], ""),
            mark(15, "contaminated", &[&two], ""),
            mark(16, "cleared", &[&one], ""),
            mark(18, "cleared", &[&one, &two], ""),
        ];

        assert_eq!(holds(&lines), [hold(12, Some(18))]);
    }

    #[test]
    fn holds_start_at_the_record_without_a_stop_and_at_the_epoch_without_a_time() {
        let timed = stop("m-1", &at(13));
        let timeless = stop("m-2", "?");
        let broken = mark(14, "newer", &[], "");

        let start = |line: String| holds(&[line])[0].start;

        assert_eq!(start(by_hand(14)), moment(13));
        assert_eq!(
            start(mark(14, "contaminated", &[&timed, &timeless], "")),
            DateTime::UNIX_EPOCH
        );
        assert_eq!(start(broken), DateTime::UNIX_EPOCH);
    }

    #[test]
    fn holds_start_at_the_epoch_if_a_broken_mark_has_no_new_stop() {
        let one = stop("m-1", &at(13));
        let timeless = mark(14, "newer", &[], "").replace(&at(14), "?");
        let cleared = mark(15, "cleared", &[&one], "");

        let since_ever = |end| Hold {
            start: DateTime::UNIX_EPOCH,
            end,
        };

        assert_eq!(
            holds(&[timeless, cleared.clone()]),
            [since_ever(Some(moment(15)))]
        );
        assert_eq!(
            holds(&[cleared, mark(16, "newer", &[&one], "")]),
            [since_ever(None), hold(12, Some(16))]
        );
    }

    /// As when the clock of the machine with the transcript was ahead.
    #[test]
    fn holds_start_before_the_record_of_a_later_stop() {
        let stopped = stop("m-1", &at(18));

        let lines = [
            mark(14, "contaminated", &[&stopped], ""),
            mark(15, "cleared", &[&stopped], ""),
        ];

        let expected = Hold {
            start: moment(13),
            end: Some(moment(18) + MOMENT),
        };

        assert_eq!(holds(&lines), [expected]);
    }

    /// As when the clock of the machine with the clear was behind, which then seems to be from
    /// before the mark, or even before the stop.
    #[test]
    fn holds_end_after_the_first_record_of_each_stop() {
        let one = stop("m-1", &at(13));
        let two = stop("m-2", &at(13));
        let cleared = |hour| mark(hour, "cleared", &[&one, &two], "");
        let first = mark(14, "contaminated", &[&one], "");
        let both = mark(16, "contaminated", &[&one, &two], "");
        let nameless = stop("unknown", &at(13));
        let again = mark(18, "looks_clean", &[&one, &two, &nameless], "");

        let before_the_stop = [cleared(12), first.clone(), both.clone(), again.clone()];
        let before_the_mark = [first, cleared(15), both, again];

        for lines in [before_the_stop, before_the_mark] {
            assert_eq!(holds(&lines), [hold(12, Some(16))]);

            let marks = marks_from(0, &lines);

            assert_eq!(readable_from(&marks, "local_1"), Some(moment(16)));
        }
    }

    /// Whatever there is to tell the stop by.
    #[test]
    fn holds_end_at_the_first_record_of_a_stop_rather_than_the_last() {
        let whole = stop("m-1", &at(13));
        let nameless = stop("unknown", &at(13));
        let neither = stop("unknown", "unknown");

        for (listed, recorded) in [
            (&whole, &whole),
            (&whole, &nameless),
            (&nameless, &whole),
            (&neither, &neither),
        ] {
            let lines = [
                mark(13, "cleared", &[listed], ""),
                mark(14, "contaminated", &[recorded], ""),
                mark(18, "looks_clean", &[recorded], ""),
            ];

            assert_eq!(
                holds(&lines)[0].end,
                Some(moment(14)),
                "{listed}, {recorded}"
            );
        }
    }

    /// As when a person holds a session before clearing it, both on a machine whose clock is
    /// behind.
    #[test]
    fn holds_end_after_the_mark_that_a_persons_record_repeats() {
        let whole = stop("m-1", &at(13));
        let nameless = stop("unknown", &at(13));

        for noticed in [&whole, &nameless] {
            let lines = [
                mark(12, "contaminated", &[&whole], r#","by":"Ada""#),
                mark(13, "cleared", &[&whole], r#","by":"Ada""#),
                mark(15, "contaminated", &[noticed], ""),
            ];

            assert_eq!(holds(&lines), [hold(11, Some(15))], "{noticed}");
            assert_eq!(
                readable_from(&marks_from(0, &lines), "local_1"),
                Some(moment(15)),
                "{noticed}"
            );
        }
    }

    /// As when that record is a newer version's.
    #[test]
    fn holds_end_after_the_mark_that_a_persons_broken_record_repeats() {
        let one = stop("m-1", &at(13));

        let lines = [
            mark(12, "newer", &[&one], r#","by":"Ada""#),
            mark(13, "cleared", &[&one], r#","by":"Ada""#),
            mark(15, "contaminated", &[&one], ""),
        ];

        assert_eq!(holds(&lines), [hold(11, Some(15))]);
    }

    #[test]
    fn holds_end_at_the_clear_though_a_person_holds_the_session_again() {
        let one = stop("m-1", &at(13));

        let lines = [
            mark(14, "contaminated", &[&one], ""),
            mark(15, "cleared", &[&one], ""),
            mark(18, "contaminated", &[&one], r#","by":"Ada""#),
        ];

        assert_eq!(holds(&lines), [hold(12, Some(15)), hold(17, None)]);
    }

    /// As when a person held a session of which nothing else was recorded.
    #[test]
    fn holds_end_after_a_persons_own_record_if_there_is_no_other() {
        let one = stop("m-1", &at(13));

        let lines = [
            mark(13, "cleared", &[&one], r#","by":"Ada""#),
            mark(15, "contaminated", &[&one], r#","by":"Ada""#),
        ];

        assert_eq!(holds(&lines)[0], hold(12, Some(15)));
    }

    /// As when that clear missed a stop, so that it took a second one to end the hold.
    #[test]
    fn holds_end_after_every_clear_has_taken_effect() {
        let one = stop("m-1", &at(15));
        let two = stop("m-2", &at(11));

        let lines = [
            mark(12, "contaminated", &[&two], ""),
            mark(13, "cleared", &[&one], ""),
            mark(14, "cleared", &[&two], ""),
            mark(16, "contaminated", &[&one], ""),
        ];

        assert_eq!(holds(&lines), [hold(10, Some(16))]);
        assert_eq!(
            readable_from(&marks_from(0, &lines), "local_1"),
            Some(moment(16))
        );
    }

    /// As when the clock of the machine that wrote the mark was ahead, so that the log has it
    /// after the clear.
    #[test]
    fn holds_end_at_a_clear_for_a_stop_that_no_record_before_it_has() {
        let one = stop("m-1", &at(13));
        let two = stop("m-2", &at(11));
        let cleared = mark(16, "cleared", &[&one, &two], "");

        let marked = mark(17, "contaminated", &[&one, &two], "");
        let known = mark(14, "contaminated", &[&one], "");
        let again = mark(18, "cleared", &[&one, &two], "");

        assert_eq!(holds(&[cleared.clone(), marked]), [hold(10, Some(17))]);
        assert_eq!(holds(&[known, cleared, again]), [hold(10, Some(16))]);
        assert_eq!(holds(&[mark(16, "cleared", &[], r#","by":"Ada""#)]), []);
    }

    #[test]
    fn holds_keep_the_earliest_start() {
        let later = mark(19, "contaminated", &[&stop("m-1", &at(18))], "");

        assert_eq!(holds(&[by_hand(14), later]), [hold(13, None)]);
    }

    #[test]
    fn holds_have_what_each_reason_covers() {
        let leak = by_hand(19).replace("refusal", "leak");
        let other = by_hand(14).replace("refusal", "other");
        let cleared = mark(16, "cleared", &[], "").replace("refusal", "other");

        assert_eq!(
            holds(&[leak, other, cleared]),
            [hold(13, Some(16)), hold(18, None)]
        );
    }

    #[test]
    fn holds_end_at_the_clear_of_a_mark_that_cant_be_read() {
        let stopped = stop("m-1", &at(13));

        let lines = [
            mark(14, "newer", &[&stopped], ""),
            mark(15, "cleared", &[&stopped], ""),
        ];

        assert_eq!(holds(&lines), [hold(12, Some(15))]);
    }

    #[test]
    fn stopped_gives_the_earliest_stop_that_nobody_cleared() {
        let one = stop("m-1", &at(13));
        let two = stop("m-2", &at(18));
        let three = stop("m-3", &at(17));
        let timeless = stop("m-4", "?");

        let lines = [
            mark(14, "contaminated", &[&one], ""),
            mark(15, "cleared", &[&one], ""),
            mark(20, "contaminated", &[&one, &two, &timeless, &three], ""),
        ];

        let stopped = |lines: &[String]| marks_from(0, lines).stopped(&text("local_1"));
        let times = |first, certain: Option<u32>| {
            Some(Stopped {
                first: moment(first),
                certain: certain.map(moment),
            })
        };

        assert_eq!(stopped(&lines[..1]), times(13, Some(13)));
        assert_eq!(stopped(&lines[..2]), None);
        assert_eq!(stopped(&lines), times(17, Some(17)));

        // A line could be one, and so comes first, but isn't certain.
        let line = stop("t-1:104", &at(16)).replace("reply", "line");
        let lines = [mark(20, "contaminated", &[&two, &line], "")];

        assert_eq!(stopped(&lines), times(16, Some(18)));

        // A person's hold isn't a stop.
        let hold = [stop("m-5", &at(13)).replace('}', r#","kind":"hold"}"#)];

        assert_eq!(stopped(&[mark(13, "contaminated", &[&hold[0]], "")]), None);
    }

    #[test]
    fn unrecorded_switch_on_is_news_to_the_log() {
        for (recorded, set, expected) in [
            (None, Ok(None), None),
            (Some(12), Ok(None), None),
            (None, Ok(Some(12)), Some(12)),
            (Some(13), Ok(Some(12)), Some(12)),
            (Some(12), Ok(Some(12)), None),
            (Some(11), Ok(Some(12)), None),
            (None, Err(()), None),
        ] {
            let holding = set.map_or_else(
                |()| testing::unsure(),
                |hour| testing::holding(hour.map(moment)),
            );
            let switch = recorded.map(|hour| switch_on(&at(hour)));
            let lines: Vec<String> = switch.into_iter().collect();

            assert_eq!(
                marks_with(&lines, &holding)
                    .unrecorded_switch_on()
                    .map(|moment| moment.time()),
                expected.map(moment),
                "recorded {recorded:?}, set {set:?}"
            );
        }
    }

    #[test]
    fn update_knows_a_line_by_its_name_and_not_by_its_time() {
        let nameless = stop("unknown", &at(12));
        let line = stop("t-1:104", &at(12)).replace("reply", "line");
        let cleared = |listed: &String| {
            [
                mark(14, "contaminated", &[listed], ""),
                mark(15, "cleared", &[listed], ""),
            ]
        };

        assert_eq!(update(&cleared(&line), &[&line], false), None);

        // A new one is news, even where a rewind undid everything else.
        let undone = stop("m-1", &at(11));
        let marked = [mark(14, "looks_clean", &[&undone], "")];

        assert_eq!(
            updated(&marked, &[&undone, &line], false),
            Some(State::Contaminated)
        );

        // Its time is another message's, so a clear of that doesn't cover it.
        let after = update(&cleared(&nameless), &[&line], false).unwrap();

        assert_eq!(after.state, State::Contaminated);
        assert_eq!(after.evidence.len(), 2);

        // Nor does a clear of the line cover a reply whose message can't be read.
        assert!(is_held(
            &[
                &cleared(&line)[..],
                &[mark(16, "contaminated", &[&line, &nameless], "")]
            ]
            .concat()
        ));
    }

    #[test]
    fn holds_start_at_a_lines_corrected_time() {
        let line = |hour| stop("t-1:104", &at(hour)).replace("reply", "line");
        let corrected = [
            mark(14, "contaminated", &[&line(10)], ""),
            mark(15, "contaminated", &[&line(12)], ""),
        ];
        let stopped = |hour| marks_from(hour, &corrected).stopped(&text("local_1"));
        let uncertain = |hour| {
            Some(Stopped {
                first: moment(hour),
                certain: None,
            })
        };
        let holds = |hour| marks_from(hour, &corrected).holds(&text("local_1"));

        assert_eq!(holds(12), [hold(11, None)]);
        assert_eq!(stopped(12), uncertain(12));

        // For a machine that has holding on for longer, both times count.
        assert_eq!(holds(9), [hold(9, None)]);
        assert_eq!(stopped(9), uncertain(10));
    }

    #[test]
    fn update_knows_a_line_without_a_name_by_its_time() {
        let nameless = stop("unknown", &at(12));
        let line = nameless.replace("reply", "line");
        let marked = [mark(14, "contaminated", &[&line], "")];

        assert_eq!(update(&marked, &[], false), None);
        assert!(is_held(&marked));

        for clear in [&line, &nameless] {
            let cleared = [&marked[..], &[mark(15, "cleared", &[clear], "")]].concat();

            assert!(!is_held(&cleared), "{clear}");
        }
    }

    #[test]
    fn update_tells_a_new_stop_from_any_other_change() {
        let (one, two) = (stop("m-1", &at(12)), stop("m-2", &at(13)));
        let marked = [mark(14, "contaminated", &[&one], "")];
        let cleared = [&marked[..], &[mark(15, "cleared", &[&one], "")]].concat();

        let new_stops = |lines: &[String], found: &[&String], is_live| {
            let found: Vec<Evidence> = found.iter().map(|stop| evidence(stop)).collect();

            marks_from(0, lines)
                .update(&text("local_1"), &found, is_live, Moment::now())
                .map(|change| change.new_stops)
        };

        assert_eq!(new_stops(&[], &[&one], true), Some(vec![text("m-1")]));
        assert_eq!(
            new_stops(&marked, &[&one, &two], true),
            Some(vec![text("m-2")])
        );
        assert_eq!(
            new_stops(&cleared, &[&one, &two], true),
            Some(vec![text("m-2")])
        );

        // A rewind undid it.
        assert_eq!(new_stops(&marked, &[&one], false), Some(Vec::new()));
        assert_eq!(new_stops(&marked, &[&one], true), None);
    }

    #[test]
    fn update_marks_a_session_by_whether_a_stop_is_live() {
        let one = stop("m-1", &at(13));

        assert_eq!(
            update(&[], &[&one], true),
            Some(Mark {
                session: text("local_1"),
                reason: Slug::REFUSAL,
                state: State::Contaminated,
                evidence: vec![evidence(&one)],
                by: None,
                lists_all: false,
            })
        );
        assert_eq!(updated(&[], &[&one], false), Some(State::LooksClean));
        assert_eq!(updated(&[], &[], false), None);

        // A call's stop isn't in the transcripts, so it's never live in them.
        let call = one.replace("reply", "call");

        assert_eq!(updated(&[], &[&call], false), Some(State::Contaminated));
    }

    #[test]
    fn update_says_only_what_is_news() {
        let one = stop("m-1", &at(13));
        let two = stop("m-2", &at(14));
        let marked = [mark(15, "contaminated", &[&one], "")];
        let cleared = [marked[0].clone(), mark(16, "cleared", &[&one], "")];
        let clean = [marked[0].clone(), mark(16, "looks_clean", &[&one], "")];

        assert_eq!(updated(&marked, &[&one], true), None);
        assert_eq!(updated(&marked, &[], false), None);
        assert_eq!(updated(&marked, &[&one], false), Some(State::LooksClean));
        assert_eq!(updated(&clean, &[], false), None);
        assert_eq!(updated(&cleared, &[&one], true), None);
        assert_eq!(updated(&cleared, &[&one], false), None);

        // The first stop's transcript may be gone, but it stays listed.
        let after = update(&cleared, &[&two], true).unwrap();

        assert_eq!(after.evidence, [evidence(&one), evidence(&two)]);
    }

    #[test]
    fn update_lists_every_stop_that_a_clear_or_a_record_missed() {
        let one = stop("m-1", &at(13));
        let two = stop("m-2", &at(14));
        let apart = [
            mark(15, "contaminated", &[&one], ""),
            mark(15, "contaminated", &[&two], ""),
        ];

        let cleared = [&apart[..], &[mark(16, "cleared", &[&two], "")]].concat();

        for lines in [&cleared[..], &apart] {
            let after = update(lines, &[&one], true).unwrap();

            assert_eq!(after.state, State::Contaminated);
            assert_eq!(after.evidence, [evidence(&two), evidence(&one)]);
        }

        // With no transcript left, nothing says that the stops were undone.
        assert_eq!(updated(&cleared, &[], false), Some(State::Contaminated));

        // Each clear covers one of them.
        let covered = [&cleared[..], &[mark(17, "cleared", &[&one], "")]].concat();

        assert_eq!(update(&covered, &[&one, &two], true), None);
    }

    #[test]
    fn update_lists_each_stop_that_nothing_names_once() {
        let nameless = stop("unknown", "?");
        let marked = [mark(15, "contaminated", &[&nameless], "")];

        let after = update(&marked, &[&nameless, &nameless], true).unwrap();

        assert_eq!(after.evidence.len(), 2);
    }

    #[test]
    fn update_says_it_once() {
        let timeless = stop("unknown", "?");
        let nameless = stop("unknown", &at(13));

        for lines in [
            vec![mark(15, "contaminated", &[&timeless, &timeless], "")],
            vec![
                mark(15, "contaminated", &[&timeless], ""),
                mark(16, "contaminated", &[&nameless, &stop("m-1", &at(13))], ""),
            ],
        ] {
            let found = [evidence(&stop("m-2", &at(14)))];
            let now = Moment::new(moment(23)).unwrap();
            let mut marks = marks_from(0, &lines);

            let mut update = || marks.update(&text("local_1"), &found, true, now);

            assert!(update().is_some(), "{lines:#?}");
            assert_eq!(update(), None, "{lines:#?}");
        }
    }

    #[test]
    fn update_knows_a_stop_whose_message_cant_be_read() {
        let known = stop("m-1", &at(13));
        let broken = mark(15, "contaminated", &[&known.replace(r#""m-1""#, "7")], "");

        assert_eq!(update(&[broken], &[&known], true), None);
    }

    #[test]
    fn update_never_takes_a_stopped_call_for_undone() {
        let call = stop("m-1", &at(13)).replace("reply", "call");
        let reply = stop("m-2", &at(14));
        let marked = [mark(15, "contaminated", &[&call], "")];
        let clean = [mark(16, "looks_clean", &[&call], "")];

        // Something else of the call's can't be read.
        let broken = [marked[0].replace(r#""t-1""#, "7")];

        assert_eq!(
            updated(&marked, &[&reply], false),
            Some(State::Contaminated)
        );
        assert_eq!(updated(&marked, &[], false), None);
        assert_eq!(updated(&clean, &[], false), Some(State::Contaminated));
        assert_eq!(
            updated(&broken, &[&reply], false),
            Some(State::Contaminated)
        );
    }

    #[test]
    fn update_takes_the_new_mark_in() {
        let found = [evidence(&stop("m-1", &at(13)))];
        let now = Moment::new(moment(23)).unwrap();
        let mut marks = marks_from(0, &[]);

        marks.update(&text("local_1"), &found, true, now);

        assert_eq!(verdict(&marks, "local_1"), "held");
        assert_eq!(marks.holds(&text("local_1")), [hold(12, None)]);
    }
}
