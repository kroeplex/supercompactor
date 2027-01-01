//! Marks: what a subject's log says of the sessions that something was noticed in, such as a
//! reply that the model's safeguards stopped, and since when that holds them.
//!
//! Whatever can't be read counts as what holds a session longer.

use std::collections::BTreeMap;

use chrono::DateTime;
use chrono::TimeDelta;
use chrono::Utc;

use crate::name::Slug;
use crate::record::Evidence;
use crate::record::Kind;
use crate::record::Mark;
use crate::record::Record;
use crate::record::State;
use crate::record::Text;
use crate::record::UnreadableRecord;
use crate::time;

/// How long before its first stop a hold starts.
const LEAD: TimeDelta = TimeDelta::hours(1);

/// Why there's no telling what a log's marks hold.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum UnreadableLog {
    #[error("line {line} isn't a JSON object")]
    Line { line: usize },

    #[error("the contaminated record on line {line} doesn't name its session")]
    Nameless { line: usize },
}

/// A time over which a session is held, and its records from then stay out of view for good.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Hold {
    pub start: DateTime<Utc>,

    /// When a person cleared the mark, or `None` while it holds.
    pub end: Option<DateTime<Utc>>,
}

/// What a record of a mark says.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    /// When it was written. Without a readable time, it's when the one before it was.
    pub time: DateTime<Utc>,

    /// The mark. If the record can't be read, it's one that stands, with what can be.
    pub mark: Mark,
    pub is_readable: bool,
}

/// Whether two stops are the same one. If a message can't be read, it takes the same time in
/// the same transcript, and without a time there's no telling, so they're two.
fn is_same(one: &Evidence, other: &Evidence) -> bool {
    if one.message.is_unknown() || other.message.is_unknown() {
        one.transcript == other.transcript
            && time::parse_as_utc(one.time.as_str())
                .is_some_and(|time| Some(time) == time::parse_as_utc(other.time.as_str()))
    } else {
        one.message == other.message
    }
}

/// The records up to the last that cleared the mark, and those since.
fn split(entries: &[Entry]) -> (&[Entry], &[Entry]) {
    let cleared = entries
        .iter()
        .rposition(|entry| entry.mark.state == State::Cleared)
        .map_or(0, |last| last + 1);

    entries.split_at(cleared)
}

/// The times of the stops in the latest record that the last clear before it doesn't have, each
/// `None` if it can't be read.
fn uncovered(entries: &[Entry]) -> Vec<Option<DateTime<Utc>>> {
    let (latest, before) = match entries.split_last() {
        Some((latest, before)) => (latest.mark.evidence.as_slice(), before),
        None => (&[][..], &[][..]),
    };

    let covered = split(before)
        .0
        .last()
        .map_or(&[][..], |clear| clear.mark.evidence.as_slice());

    latest
        .iter()
        .filter(|stop| !covered.iter().any(|other| is_same(stop, other)))
        .map(|stop| time::parse_as_utc(stop.time.as_str()))
        .collect()
}

/// Whether the mark holds its session as of the latest of these records.
fn is_held(entries: &[Entry], switched_on: Option<DateTime<Utc>>) -> bool {
    let (_, since) = split(entries);

    let is_certain = since
        .iter()
        .any(|entry| !entry.is_readable || entry.mark.by.is_some());

    let is_after = |switched_on| {
        uncovered(entries)
            .into_iter()
            .any(|stop| stop.is_none_or(|stop| stop >= switched_on))
    };

    !since.is_empty() && switched_on.is_some_and(|switched_on| is_certain || is_after(switched_on))
}

/// When a hold that the latest of these records is part of starts: some time before its first
/// stop, or before the record if it has none. If there's no telling when its first stop was,
/// that's the epoch.
fn start(entries: &[Entry]) -> DateTime<Utc> {
    let stops = uncovered(entries);
    let latest = entries.last();
    let is_unknown = stops.iter().any(Option::is_none)
        || (stops.is_empty() && latest.is_some_and(|latest| !latest.is_readable));

    stops
        .into_iter()
        .flatten()
        .min()
        .or(latest.map(|latest| latest.time))
        .filter(|_| !is_unknown)
        .map_or(DateTime::UNIX_EPOCH, |first| first - LEAD)
}

/// What a log says of a session's mark for one reason: its records, by when they were written.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct History(Vec<Entry>);

impl History {
    /// What the latest record says.
    pub fn latest(&self) -> Option<&Entry> {
        self.0.last()
    }

    /// When a person last cleared the mark.
    pub fn cleared(&self) -> Option<DateTime<Utc>> {
        split(&self.0).0.last().map(|clear| clear.time)
    }

    /// Whether a record since the last clear can't be read.
    pub fn has_unreadable(&self) -> bool {
        split(&self.0).1.iter().any(|entry| !entry.is_readable)
    }

    /// When the first stop was that the clears before the latest record don't cover, as far as
    /// that can be read.
    pub fn first_stop(&self) -> Option<DateTime<Utc>> {
        uncovered(&self.0).into_iter().flatten().min()
    }

    /// Whether the mark holds its session, if holding was switched on. A stop from before that
    /// doesn't, unless a person held the session.
    pub fn is_held(&self, switched_on: Option<DateTime<Utc>>) -> bool {
        is_held(&self.0, switched_on)
    }

    /// Each time over which the mark held its session, the first one first.
    pub fn holds(&self, switched_on: Option<DateTime<Utc>>) -> Vec<Hold> {
        let mut holds: Vec<Hold> = Vec::new();

        for (i, entry) in self.0.iter().enumerate() {
            let (entries, _) = self.0.split_at(i + 1);
            let is_held = is_held(entries, switched_on);

            match holds.last_mut().filter(|hold| hold.end.is_none()) {
                Some(hold) if is_held => hold.start = hold.start.min(start(entries)),
                Some(hold) => hold.end = Some(entry.time),
                None if is_held => holds.push(Hold {
                    start: start(entries),
                    end: None,
                }),
                None => {}
            }
        }

        holds
    }

    /// The mark to record on `session`, now that `found` are the stops in its transcripts, or
    /// `None` if there's no news. `is_live` is whether one is still in what the session works
    /// with, as after no rewind. A mark keeps every stop that it ever had, and only a person
    /// ends it.
    pub fn update(&self, session: &Text, found: &[Evidence], is_live: bool) -> Option<Mark> {
        let latest = self.latest().map(|entry| &entry.mark);
        let known = latest.map_or(&[][..], |mark| mark.evidence.as_slice());

        // A call isn't in the session's transcripts, so nothing there undoes its stop.
        let has_call = known.iter().any(|stop| stop.kind == Slug::CALL);

        let state = if has_call || is_live {
            State::Contaminated
        } else {
            State::LooksClean
        };

        let new: Vec<&Evidence> = found
            .iter()
            .filter(|stop| !known.iter().any(|other| is_same(stop, other)))
            .collect();

        let is_changed =
            latest.is_some_and(|mark| mark.state != State::Cleared && mark.state != state);
        let is_news = !new.is_empty() || (is_changed && (has_call || !found.is_empty()));

        is_news.then(|| Mark {
            session: session.clone(),
            reason: Slug::REFUSAL,
            state,
            evidence: known.iter().chain(new).cloned().collect(),
            by: None,
        })
    }

    /// Adds what a record written at `time`, after all the others, says.
    pub fn push(&mut self, time: DateTime<Utc>, mark: Mark) {
        self.0.push(Entry {
            time,
            mark,
            is_readable: true,
        });
    }
}

/// The marks in a subject's log.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Marks {
    /// By the session, and the reason for the mark.
    pub histories: BTreeMap<(Text, Slug), History>,

    /// When holding was first switched on, as the log has it. If a record of that can't be
    /// read, it's before every stop.
    pub switched_on: Option<DateTime<Utc>>,
}

impl Marks {
    /// Adds what a record says of its mark.
    fn add(&mut self, entry: Entry) {
        self.histories
            .entry((entry.mark.session.clone(), entry.mark.reason.clone()))
            .or_default()
            .0
            .push(entry);
    }

    /// Takes in that holding was switched on at `time`.
    fn switch_on(&mut self, time: DateTime<Utc>) {
        self.switched_on = self.switched_on.into_iter().chain([time]).min();
    }

    /// When the latest record of a mark so far was written.
    fn latest(&self) -> Option<DateTime<Utc>> {
        self.histories
            .values()
            .flat_map(|history| &history.0)
            .map(|entry| entry.time)
            .max()
    }

    /// The marks in these lines of a log.
    pub fn read<'a>(lines: impl IntoIterator<Item = &'a [u8]>) -> Result<Self, UnreadableLog> {
        let mut marks = Self::default();

        for (i, line) in lines.into_iter().enumerate() {
            match Record::read_stored(line) {
                Ok(Record {
                    time,
                    kind: Kind::Contaminated(mark),
                    ..
                }) => marks.add(Entry {
                    time: time.time(),
                    mark,
                    is_readable: true,
                }),

                Ok(Record {
                    kind: Kind::Holding { enforce_from },
                    ..
                }) => marks.switch_on(enforce_from.time()),

                Err(UnreadableRecord::Mark { legible, .. }) => {
                    let legible = legible.ok_or(UnreadableLog::Nameless { line: i + 1 })?;

                    marks.add(Entry {
                        time: legible
                            .time
                            .or(marks.latest())
                            .unwrap_or(DateTime::UNIX_EPOCH),
                        mark: legible.mark,
                        is_readable: false,
                    });
                }

                Err(UnreadableRecord::Holding(_)) => marks.switch_on(DateTime::<Utc>::MIN_UTC),
                Err(UnreadableRecord::Line) => Err(UnreadableLog::Line { line: i + 1 })?,
                Ok(_) | Err(UnreadableRecord::Other(_)) => {}
            }
        }

        for history in marks.histories.values_mut() {
            history.0.sort_by_key(|entry| entry.time);
        }

        Ok(marks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A time on the first day, as a log has it.
    fn at(hour: u32) -> String {
        format!("2026-12-01T{hour:02}:00:00Z")
    }

    fn moment(hour: u32) -> DateTime<Utc> {
        time::parse(&at(hour)).unwrap()
    }

    /// A stop's JSON.
    fn stop(message: &str, time: &str) -> String {
        format!(r#"{{"message":"{message}","time":"{time}","transcript":"t-1"}}"#)
    }

    /// The JSON of a mark's record, with the rest of its fields.
    fn mark(hour: u32, state: &str, stops: &[String], more: &str) -> String {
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

    fn read(lines: &[String]) -> Result<Marks, UnreadableLog> {
        Marks::read(lines.iter().map(String::as_bytes))
    }

    /// The only history there is.
    fn history(lines: &[String]) -> History {
        let histories = read(lines).unwrap().histories;

        assert_eq!(histories.len(), 1);

        histories.into_values().next().unwrap()
    }

    /// Whether these records hold their session, if holding was switched on at noon.
    fn is_held(lines: &[String]) -> bool {
        history(lines).is_held(Some(moment(12)))
    }

    /// A hold's start, and its end if it has one.
    fn hold(start: u32, end: Option<u32>) -> Hold {
        Hold {
            start: moment(start),
            end: end.map(moment),
        }
    }

    #[test]
    fn is_held_by_a_stop_from_the_switch_on() {
        let before = [mark(20, "contaminated", &[stop("m-1", &at(11))], "")];
        let after = [mark(20, "contaminated", &[stop("m-1", &at(12))], "")];
        let unknown = [mark(20, "contaminated", &[stop("m-1", "?")], "")];
        let rewound = [mark(20, "looks_clean", &[stop("m-1", &at(13))], "")];

        assert!(!is_held(&before));
        assert!(is_held(&after));
        assert!(is_held(&unknown));
        assert!(is_held(&rewound));
        assert!(!history(&after).is_held(None));
        assert!(!History::default().is_held(Some(moment(12))));
    }

    #[test]
    fn is_held_by_a_person_whenever_it_stopped() {
        let by = r#","by":"Ada""#;
        let held = mark(20, "contaminated", &[], by);
        let later = mark(21, "looks_clean", &[], "");
        let cleared = mark(22, "cleared", &[], by);

        assert!(is_held(std::slice::from_ref(&held)));
        assert!(is_held(&[held.clone(), later.clone()]));
        assert!(!is_held(&[held, later, cleared]));
    }

    #[test]
    fn is_held_by_a_stop_that_the_last_clear_lacks() {
        let one = stop("m-1", &at(13));
        let two = stop("m-2", &at(14));
        let marked = mark(15, "contaminated", std::slice::from_ref(&one), "");
        let cleared = mark(16, "cleared", std::slice::from_ref(&one), "");
        let again = mark(17, "contaminated", std::slice::from_ref(&one), "");
        let new = mark(18, "contaminated", &[one.clone(), two.clone()], "");
        let cleared_again = mark(19, "cleared", &[one, two], "");

        assert!(!is_held(&[marked.clone(), cleared.clone()]));
        assert!(!is_held(&[marked.clone(), cleared.clone(), again]));
        assert!(is_held(&[marked.clone(), cleared.clone(), new.clone()]));
        assert!(!is_held(&[marked, cleared, new, cleared_again]));
    }

    #[test]
    fn is_same_goes_by_time_and_transcript_without_a_message() {
        let known = stop("m-1", &at(13));
        let same = stop("unknown", "2026-12-01T14:00:00+01:00");
        let later = stop("unknown", &at(14));
        let timeless = stop("unknown", "?");
        let elsewhere = same.replace("t-1", "t-2");

        let is_covered = |cleared: &String, stopped: &String| {
            !is_held(&[
                mark(16, "cleared", std::slice::from_ref(cleared), ""),
                mark(17, "contaminated", std::slice::from_ref(stopped), ""),
            ])
        };

        assert!(is_covered(&known, &same));
        assert!(is_covered(&same, &known));
        assert!(!is_covered(&known, &later));
        assert!(!is_covered(&known, &elsewhere));
        assert!(!is_covered(&timeless, &timeless));
    }

    #[test]
    fn holds_start_an_hour_before_the_first_stop_and_end_at_the_clear() {
        let one = stop("m-1", &at(13));
        let two = stop("m-2", &at(18));
        let three = stop("m-4", &at(19));
        let earlier = stop("m-3", &at(12));

        let lines = [
            mark(14, "contaminated", std::slice::from_ref(&one), ""),
            mark(15, "looks_clean", &[one.clone(), earlier.clone()], ""),
            mark(16, "cleared", &[one.clone(), earlier.clone()], ""),
            mark(20, "contaminated", &[one, earlier, three, two], ""),
        ];

        let history = history(&lines);

        assert_eq!(
            history.holds(Some(moment(0))),
            [hold(11, Some(16)), hold(17, None)]
        );
        assert_eq!(history.holds(Some(moment(14))), [hold(17, None)]);
        assert_eq!(history.holds(None), []);
        assert_eq!(history.cleared(), Some(moment(16)));
        assert_eq!(history.first_stop(), Some(moment(18)));
    }

    #[test]
    fn holds_start_at_the_record_without_a_stop_and_at_the_epoch_without_a_time() {
        let by_hand = [mark(14, "contaminated", &[], r#","by":"Ada""#)];
        let timeless = [mark(
            14,
            "contaminated",
            &[stop("m-1", &at(13)), stop("m-2", "?")],
            "",
        )];
        let unreadable = [mark(14, "newer", &[], "")];

        let start = |lines: &[String]| {
            let holds = history(lines).holds(Some(moment(0)));

            holds.first().unwrap().start
        };

        assert_eq!(start(&by_hand), moment(13));
        assert_eq!(start(&timeless), DateTime::UNIX_EPOCH);
        assert_eq!(start(&unreadable), DateTime::UNIX_EPOCH);
    }

    #[test]
    fn holds_keep_the_earliest_start() {
        let by_hand = mark(14, "contaminated", &[], r#","by":"Ada""#);
        let later = mark(19, "contaminated", &[stop("m-1", &at(18))], "");

        let holds = history(&[by_hand, later]).holds(Some(moment(0)));

        assert_eq!(holds, [hold(13, None)]);
    }

    fn text(text: &str) -> Text {
        Text::parse(text).unwrap()
    }

    /// The evidence that a stop's JSON is.
    fn evidence(stop: &str) -> Evidence {
        let history = history(&[mark(20, "contaminated", &[stop.to_owned()], "")]);

        history.latest().unwrap().mark.evidence[0].clone()
    }

    #[test]
    fn update_marks_a_session_by_whether_a_stop_is_live() {
        let found = [evidence(&stop("m-1", &at(13)))];
        let unmarked = History::default();

        let mark = unmarked.update(&text("local_1"), &found, true).unwrap();

        assert_eq!(
            mark,
            Mark {
                session: text("local_1"),
                reason: Slug::REFUSAL,
                state: State::Contaminated,
                evidence: found.to_vec(),
                by: None,
            }
        );
        assert_eq!(
            unmarked
                .update(&text("local_1"), &found, false)
                .unwrap()
                .state,
            State::LooksClean
        );
        assert_eq!(unmarked.update(&text("local_1"), &[], false), None);
    }

    #[test]
    fn update_says_only_what_is_news() {
        let one = stop("m-1", &at(13));
        let two = stop("m-2", &at(14));
        let found = [evidence(&one)];

        let marked = mark(15, "contaminated", std::slice::from_ref(&one), "");
        let cleared = mark(16, "cleared", std::slice::from_ref(&one), "");

        let standing = history(std::slice::from_ref(&marked));
        let ended = history(&[marked, cleared]);

        assert_eq!(standing.update(&text("local_1"), &found, true), None);
        assert_eq!(standing.update(&text("local_1"), &[], false), None);
        assert_eq!(
            standing
                .update(&text("local_1"), &found, false)
                .unwrap()
                .state,
            State::LooksClean
        );
        assert_eq!(ended.update(&text("local_1"), &found, true), None);
        assert_eq!(ended.update(&text("local_1"), &found, false), None);

        // The first stop's transcript may be gone, but it stays listed.
        let after = ended
            .update(&text("local_1"), &[evidence(&two)], true)
            .unwrap();

        assert_eq!(after.evidence, [evidence(&one), evidence(&two)]);
    }

    #[test]
    fn update_never_takes_a_stopped_call_for_undone() {
        let call = stop("m-1", &at(13)).replace('}', r#","kind":"call"}"#);
        let reply = evidence(&stop("m-2", &at(14)));
        let marked = mark(15, "contaminated", std::slice::from_ref(&call), "");
        let clean = mark(16, "looks_clean", std::slice::from_ref(&call), "");
        let found =
            history(std::slice::from_ref(&marked)).update(&text("local_1"), &[reply], false);

        assert_eq!(found.unwrap().state, State::Contaminated);
        assert_eq!(
            history(&[marked]).update(&text("local_1"), &[], false),
            None
        );
        assert_eq!(
            history(&[clean])
                .update(&text("local_1"), &[], false)
                .unwrap()
                .state,
            State::Contaminated
        );
    }

    #[test]
    fn push_adds_the_latest_record() {
        let found = [evidence(&stop("m-1", &at(13)))];
        let mut history = history(&[mark(15, "cleared", &[], "")]);
        let mark = history.update(&text("local_1"), &found, true).unwrap();
        history.push(moment(16), mark);

        assert_eq!(history.latest().unwrap().time, moment(16));
        assert!(history.is_held(Some(moment(12))));
        assert!(!history.has_unreadable());
    }

    #[test]
    fn read_goes_by_the_time_of_each_record() {
        let cleared = mark(16, "cleared", &[], "");
        let marked = mark(14, "contaminated", &[stop("m-1", &at(13))], "");

        let history = history(&[cleared, marked]);

        assert_eq!(history.latest().unwrap().mark.state, State::Cleared);
        assert!(!history.is_held(Some(moment(0))));
    }

    #[test]
    fn read_puts_a_mark_without_a_time_after_those_before_it() {
        let cleared = mark(16, "cleared", &[], "");
        let marked = mark(14, "contaminated", &[], "");
        let timeless = marked.replace(&at(14), "?");

        let history = history(&[cleared, marked, timeless]);

        assert_eq!(history.latest().unwrap().time, moment(16));
        assert!(history.has_unreadable());
    }

    #[test]
    fn read_lets_a_mark_stand_that_cant_be_read() {
        let clear = mark(16, "cleared", &[], "");
        let broken = mark(14, "cleared", &[stop("m-1", &at(13))], r#","by":7"#);

        let history = history(&[clear, broken.replace(&at(14), &at(17))]);
        let latest = history.latest().unwrap();

        assert_eq!(latest.time, moment(17));
        assert_eq!(latest.mark.state, State::Contaminated);
        assert_eq!(latest.mark.evidence, [evidence(&stop("m-1", &at(13)))]);
        assert!(history.has_unreadable());
        assert!(history.is_held(Some(moment(23))));
    }

    #[test]
    fn holds_end_at_the_clear_of_a_mark_that_cant_be_read() {
        let unreadable = mark(14, "newer", &[stop("m-1", &at(13))], "");
        let cleared = mark(15, "cleared", &[], "");

        let history = history(&[unreadable, cleared]);

        assert!(!history.has_unreadable());
        assert!(!history.is_held(Some(moment(0))));
        assert_eq!(history.holds(Some(moment(0))), [hold(12, Some(15))]);
    }

    #[test]
    fn read_keeps_sessions_and_reasons_apart() {
        let stops = [stop("m-1", &at(13))];
        let marked = mark(14, "contaminated", &stops, "");
        let other_session = marked.replace("local_1", "local_2");
        let other_reason = marked.replace("refusal", "leak");
        let cleared = mark(15, "cleared", &stops, "");

        let marks = read(&[marked, other_session, other_reason, cleared]).unwrap();
        let held: Vec<(&str, &str)> = marks
            .histories
            .iter()
            .filter(|(_, history)| history.is_held(Some(moment(0))))
            .map(|((session, reason), _)| (session.as_str(), reason.as_str()))
            .collect();

        assert_eq!(held, [("local_1", "leak"), ("local_2", "refusal")]);
    }

    #[test]
    fn read_takes_a_mark_from_before_reasons() {
        let flagged = mark(14, "flagged", &[stop("m-1", &at(13))], "")
            .replace("contaminated", "flagged")
            .replace(r#""reason":"refusal","#, "")
            .replace("evidence", "refusals");

        let entry = history(&[flagged]).latest().unwrap().clone();

        assert!(entry.is_readable);
        assert_eq!(entry.mark.state, State::Contaminated);
        assert_eq!(entry.mark.evidence.len(), 1);
    }

    #[test]
    fn read_takes_the_first_switch_on() {
        let none = read(&[]).unwrap();
        let some = read(&[switch_on(&at(13)), switch_on(&at(12)), switch_on(&at(14))]).unwrap();

        assert_eq!(none.switched_on, None);
        assert_eq!(some.switched_on, Some(moment(12)));
    }

    #[test]
    fn read_puts_a_switch_on_that_cant_be_read_before_every_stop() {
        let marked = mark(
            14,
            "contaminated",
            &[stop("m-1", "0001-01-01T00:00:00Z")],
            "",
        );

        let marks = read(&[switch_on(&at(13)), marked, switch_on("soon")]).unwrap();
        let history = marks.histories.values().next().unwrap();

        assert!(history.is_held(marks.switched_on));
    }

    #[test]
    fn read_fails_where_it_cant_tell_what_a_line_holds() {
        let marked = mark(14, "contaminated", &[], "");
        let nameless = marked.replace("local_1", " ");
        let cut = marked.split_at(marked.len() - 1).0.to_owned();
        let other = r#"{"type":"newer"}"#.to_owned();

        assert_eq!(
            read(&[marked.clone(), nameless]),
            Err(UnreadableLog::Nameless { line: 2 })
        );
        assert_eq!(read(&[cut]), Err(UnreadableLog::Line { line: 1 }));
        assert_eq!(read(&[other, marked]).unwrap().histories.len(), 1);
    }
}
