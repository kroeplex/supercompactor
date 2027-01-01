//! The replies in a session that the model's safeguards stopped, and where they fall among its
//! turns. A line that can't be read, or a stopped reply without an ID, is one of them, known by
//! its place alone.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fmt;
use std::num::NonZeroUsize;

use crate::history::History;
use crate::history::Part;
use crate::index::message::Message;
use crate::index::message::MessageId;
use crate::index::stop::Stop;

/// What tells a stop from any other. It's written the way a mark names it.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum StopName {
    Message(MessageId),

    /// A line that can't be read, or a stopped reply without an ID.
    Line {
        /// The ID of its transcript.
        transcript: String,

        /// The byte where it starts.
        place: u64,
    },
}

impl fmt::Display for StopName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message(id) => id.fmt(formatter),
            Self::Line { transcript, place } => write!(formatter, "{transcript}:{place}"),
        }
    }
}

/// A stop, and the ID of the transcript that it's in.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StopIn {
    pub transcript: String,
    pub stop: Stop,
}

impl StopIn {
    pub fn name(&self) -> StopName {
        self.stop.id.clone().map_or_else(
            || StopName::Line {
                transcript: self.transcript.clone(),
                place: self.stop.place,
            },
            StopName::Message,
        )
    }
}

/// These stops, each once.
fn first_copies(stops: impl Iterator<Item = StopIn>) -> Vec<StopIn> {
    let mut seen = BTreeSet::new();

    stops.filter(|stop| seen.insert(stop.name())).collect()
}

impl Part<'_> {
    /// The stops in the transcript itself, those that a rewind undid included.
    fn stops(&self) -> impl Iterator<Item = StopIn> {
        let stops = self.index.contents().stops.stops.iter();

        stops.chain(&self.cut_line).map(|stop| StopIn {
            transcript: self.index.id().to_string(),
            stop: stop.clone(),
        })
    }
}

/// What a prompt started, with everything up to the next one.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TurnStops {
    pub stops: Vec<StopIn>,

    /// Whether the model has replied in it, with a stopped reply or another.
    pub replied: bool,

    /// Whether another turn has started since.
    pub ended: bool,
}

/// The turns so far.
#[derive(Default)]
struct Turns<'a> {
    turns: Vec<TurnStops>,

    /// The messages that came.
    seen: BTreeSet<&'a MessageId>,

    /// The stops with an ID whose messages are still to come.
    stops: BTreeMap<MessageId, StopIn>,
}

impl<'a> Turns<'a> {
    /// The turn that a reply falls in, which it starts if none did before.
    fn replied(&mut self) -> &mut TurnStops {
        if self.turns.is_empty() {
            self.turns.push(TurnStops::default());
        }

        let turn = self.turns.last_mut().expect("there's a turn by now");
        turn.replied = true;

        turn
    }

    fn note_message(&mut self, message: &'a Message) {
        if let Some(id) = message.id.as_ref().filter(|id| self.seen.insert(id)) {
            if message.starts_turn {
                self.turns.push(TurnStops::default());
            }

            if message.is_reply {
                self.replied();
            }

            if let Some(stop) = self.stops.remove(id) {
                self.replied().stops.push(stop);
            }
        }
    }

    /// Takes in the session's next transcript. A stop without an ID counts wherever it is: it
    /// could be hiding the very message that tells how far a rewind went.
    fn read(&mut self, part: &Part<'a>) {
        let mut nameless = part
            .stops()
            .filter(|stop| stop.stop.id.is_none())
            .peekable();

        for message in part.live_messages() {
            while let Some(stop) = nameless.next_if(|stop| stop.stop.place < message.place) {
                self.replied().stops.push(stop);
            }

            self.note_message(message);
        }

        for stop in nameless {
            self.replied().stops.push(stop);
        }
    }
}

/// The stops in a session's turns and in its subagents.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StopsByTurn {
    /// The last turns that no rewind undid, oldest first. What comes before the first prompt
    /// counts as a turn only if the model replied in it.
    pub turns: Vec<TurnStops>,

    /// Each stop in the session's subagents' transcripts.
    pub delegated: Vec<StopIn>,
}

/// Whether a session's stops are still in what the model reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// One is in the session's context or in a subagent's, or that can't be told.
    Contaminated,

    /// A rewind undid every one.
    LooksClean,
}

/// A session's stops, and where that leaves it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionStops {
    /// Each stop in the session's transcripts, those that a rewind undid included, and then
    /// each in its subagents'.
    pub stops: Vec<StopIn>,

    /// `None` without a stop.
    pub state: Option<State>,

    /// Whether that's for a reply that's still in what a model reads, and not only for a line
    /// that could be hiding one.
    pub is_reply_live: bool,
}

impl History<'_> {
    /// Each stop in the session's own transcripts.
    fn own_stops(&self) -> Vec<StopIn> {
        first_copies(self.0.iter().flat_map(Part::stops))
    }

    /// Each stop in the session's subagents' transcripts.
    fn delegated_stops(&self) -> Vec<StopIn> {
        let stops = self.0.iter().flat_map(|part| {
            part.index
                .subagent_stops()
                .map(|(transcript, stop)| StopIn {
                    transcript,
                    stop: stop.clone(),
                })
        });

        first_copies(stops)
    }

    /// Whether any of these stops in the session's own transcripts is a reply that's still in its
    /// context.
    fn has_live_reply(&self, stops: &[StopIn]) -> bool {
        // By their messages and not their places, since not every copy of one may be a stop.
        let ids: BTreeSet<&MessageId> = stops
            .iter()
            .filter_map(|stop| stop.stop.id.as_ref())
            .collect();

        self.0
            .iter()
            .flat_map(Part::live_messages)
            .filter_map(|message| message.id.as_ref())
            .any(|id| ids.contains(id))
    }

    /// Every stop, and whether any is still in what the model reads.
    pub fn stops(&self) -> SessionStops {
        let own = self.own_stops();
        let delegated = self.delegated_stops();

        let is_line = |stop: &StopIn| stop.stop.id.is_none();
        let is_reply_live = self.has_live_reply(&own) || !delegated.iter().all(is_line);

        let stops: Vec<StopIn> = own.into_iter().chain(delegated).collect();

        // A line counts wherever it is: it could be hiding the very message that tells how far a
        // rewind went.
        let state = if is_reply_live || stops.iter().any(is_line) {
            State::Contaminated
        } else {
            State::LooksClean
        };

        SessionStops {
            state: (!stops.is_empty()).then_some(state),
            stops,
            is_reply_live,
        }
    }

    /// The stops in the last turns, this many at most, and in the session's subagents.
    pub fn stops_by_turn(&self, last: NonZeroUsize) -> StopsByTurn {
        let named = self
            .own_stops()
            .into_iter()
            .filter_map(|stop| Some((stop.stop.id.clone()?, stop)));

        let mut turns = Turns {
            stops: named.collect(),
            ..Turns::default()
        };

        for part in &self.0 {
            turns.read(part);
        }

        let mut turns = turns.turns;
        turns.drain(..turns.len().saturating_sub(last.get()));

        let ended = turns.len().saturating_sub(1);

        for turn in turns.iter_mut().take(ended) {
            turn.ended = true;
        }

        StopsByTurn {
            turns,
            delegated: self.delegated_stops(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;
    use crate::testing::Session;

    /// A line that can't be read.
    fn broken() -> String {
        r#"{"type": "assis"#.to_owned()
    }

    /// Each stop's name, after its transcript's.
    fn names(stops: &[StopIn]) -> Vec<String> {
        stops
            .iter()
            .map(|stop| format!("{} {}", stop.transcript, stop.name()))
            .collect()
    }

    fn stops(session: &Session) -> (Vec<String>, Option<State>) {
        let stops = session.history().stops();

        (names(&stops.stops), stops.state)
    }

    /// The last turns' stops, and whether the model replied in each.
    fn turns(session: &Session, last: usize) -> Vec<(Vec<String>, bool)> {
        let stops = session
            .history()
            .stops_by_turn(NonZeroUsize::new(last).unwrap());

        stops
            .turns
            .iter()
            .map(|turn| (names(&turn.stops), turn.replied))
            .collect()
    }

    #[test]
    fn stops_are_none_without_a_stop() {
        let session = Session::new(&[&[testing::prompt("m1", 1), testing::last_reply("m2", 1)]]);

        assert_eq!(stops(&session), (Vec::new(), None));
        assert_eq!(stops(&Session::new(&[])), (Vec::new(), None));
    }

    #[test]
    fn stops_tell_one_that_a_rewind_undid_from_one_that_stands() {
        let (start, stop, end) = (
            testing::prompt("m1", 1),
            testing::stopped_reply("m2", 1),
            testing::prompt("m3", 1),
        );

        let undone = Session::new(&[
            &[start.clone(), stop.clone()],
            &[start.clone(), end.clone()],
        ]);
        let standing = Session::new(&[
            &[start.clone(), stop.clone(), end.clone()],
            &[start, stop, end],
        ]);

        let stop = vec!["t1 m2".to_owned()];

        assert_eq!(stops(&undone), (stop.clone(), Some(State::LooksClean)));
        assert_eq!(stops(&standing), (stop, Some(State::Contaminated)));
    }

    #[test]
    fn stops_take_in_subagents_after_the_sessions_own() {
        let session = Session::with_subagents(&[
            (
                &[testing::prompt("m1", 1)],
                &[&[testing::stopped_reply("s1", 1)], &[broken()]],
            ),
            (
                &[testing::stopped_reply("m2", 1)],
                &[&[testing::stopped_reply("s1", 1)]],
            ),
        ]);

        let delegated = ["t1-1 s1", "t1-2 t1-2:0"];

        assert_eq!(
            stops(&session),
            (
                ["t2 m2"]
                    .iter()
                    .chain(&delegated)
                    .map(ToString::to_string)
                    .collect(),
                Some(State::Contaminated)
            )
        );
        assert_eq!(
            names(&session.history().stops_by_turn(NonZeroUsize::MIN).delegated),
            delegated
        );
    }

    #[test]
    fn stops_count_a_subagents_by_itself() {
        let session = Session::with_subagents(&[(
            &[testing::prompt("m1", 1), testing::last_reply("m2", 1)],
            &[&[testing::stopped_reply("s1", 1)]],
        )]);

        assert_eq!(
            stops(&session),
            (vec!["t1-1 s1".to_owned()], Some(State::Contaminated))
        );
    }

    #[test]
    fn stops_count_what_cant_be_read_even_where_a_rewind_undid_the_rest() {
        let start = testing::prompt("m1", 1);
        let place = start.len() + 1;
        let session = Session::new(&[
            &[start.clone(), broken()],
            &[start, testing::prompt("m2", 1)],
        ]);

        let broken = vec![format!("t1 t1:{place}")];

        assert_eq!(stops(&session), (broken.clone(), Some(State::Contaminated)));
        assert_eq!(turns(&session, 9), [(broken, true), (Vec::new(), false)]);
    }

    #[test]
    fn stops_count_a_message_whose_earlier_copy_isnt_one() {
        let session = Session::new(&[&[
            testing::prompt("m1", 1),
            testing::last_reply("m2", 1),
            testing::stopped_reply("m2", 1),
            testing::stopped_reply("m2", 1),
        ]]);

        let stop = vec!["t1 m2".to_owned()];

        assert_eq!(stops(&session).0, stop);
        assert_eq!(turns(&session, 9), [(stop, true)]);
    }

    #[test]
    fn stops_by_turn_gives_each_in_the_turn_that_it_ends() {
        let note = r#"{"type": "system", "uuid": "m6", "subtype": "model_refusal_fallback"}"#;
        let session = Session::new(&[&[
            testing::stopped_reply("m0", 1),
            testing::prompt("m1", 1),
            testing::last_reply("m2", 1),
            testing::prompt("m3", 1),
            testing::prompt("m5", 1),
            note.to_owned(),
            testing::stopped_reply("m7", 1),
        ]]);

        let all = [
            (vec!["t1 m0".to_owned()], true),
            (Vec::new(), true),
            (Vec::new(), false),
            (vec!["t1 m6".to_owned(), "t1 m7".to_owned()], true),
        ];

        assert_eq!(turns(&session, 9), all);
        assert_eq!(turns(&session, 2), all[2..]);

        let ended: Vec<bool> = session
            .history()
            .stops_by_turn(NonZeroUsize::new(2).unwrap())
            .turns
            .iter()
            .map(|turn| turn.ended)
            .collect();

        assert_eq!(ended, [true, false]);
    }

    #[test]
    fn stops_by_turn_gives_a_line_that_cant_be_read_in_its_own_turn() {
        let start = testing::prompt("m1", 1);
        let name = format!("t1 t1:{}", start.len() + 1);
        let session = Session::new(&[&[start, broken(), testing::prompt("m2", 1)]]);

        assert_eq!(
            turns(&session, 9),
            [(vec![name], true), (Vec::new(), false)]
        );
    }

    #[test]
    fn stops_by_turn_starts_one_with_a_reply_only_before_the_first_prompt() {
        let summary = r#"{"type": "summary", "uuid": "m0"}"#.to_owned();
        let call = testing::call("m1", "1", "Read", "");

        assert!(turns(&Session::new(&[std::slice::from_ref(&summary)]), 9).is_empty());
        assert_eq!(
            turns(&Session::new(&[&[summary, call]]), 9),
            [(Vec::new(), true)]
        );
    }

    #[test]
    fn stops_count_one_whose_message_is_live_in_another_copy() {
        let start = testing::prompt("m1", 1);
        let session = Session::new(&[
            &[
                start.clone(),
                testing::stopped_reply("m2", 1),
                start.clone(),
                testing::prompt("m3", 1),
            ],
            &[
                start,
                testing::last_reply("m2", 1),
                testing::prompt("m4", 1),
            ],
        ]);

        let stop = vec!["t1 m2".to_owned()];

        assert_eq!(stops(&session), (stop.clone(), Some(State::Contaminated)));
        assert_eq!(turns(&session, 9), [(stop, true), (Vec::new(), false)]);
    }

    #[test]
    fn stops_tell_lines_that_cant_be_read_apart() {
        let session = Session::new(&[&[broken(), broken()], &[broken()]]);
        let second = broken().len() + 1;

        assert_eq!(
            stops(&session).0,
            [
                "t1 t1:0".to_owned(),
                format!("t1 t1:{second}"),
                "t2 t2:0".to_owned()
            ]
        );
    }

    #[test]
    fn stops_count_a_line_cut_off_at_the_end_once_a_later_transcript_follows() {
        let start = testing::prompt("m1", 1);
        let first = [start.clone(), broken() + testing::CUT];
        let second = [start.clone(), testing::prompt("m2", 1)];

        let alone = Session::new(&[&first]);
        let followed = Session::new(&[&first, &second]);
        let stop = vec![format!("t1 t1:{}", start.len() + 1)];

        assert_eq!(stops(&alone), (Vec::new(), None));
        assert_eq!(stops(&followed), (stop.clone(), Some(State::Contaminated)));
        assert_eq!(turns(&followed, 9), [(stop, true), (Vec::new(), false)]);
    }

    #[test]
    fn stops_by_turn_counts_a_copied_reply_in_its_first_turn_alone() {
        let reply = testing::last_reply("m2", 1);
        let session = Session::new(&[&[
            testing::prompt("m1", 1),
            reply.clone(),
            testing::prompt("m3", 1),
            reply,
        ]]);

        assert_eq!(
            turns(&session, 9),
            [(Vec::new(), true), (Vec::new(), false)]
        );
    }
}
