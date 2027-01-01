//! The replies in a session that the model's safeguards stopped, and where they fall among its
//! turns. A line that can't be read, or a stopped reply without an ID, is one of them, known by
//! its place alone.

use std::collections::BTreeSet;
use std::num::NonZeroUsize;

use crate::history::History;
use crate::history::Part;
use crate::index::message::Message;
use crate::index::message::MessageId;
use crate::index::stop::Stop;

/// A stop, and the ID of the transcript that it's in.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StopIn {
    pub transcript: String,
    pub stop: Stop,
}

/// What tells a stop from any other.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum Name {
    Message(MessageId),

    /// Without an ID, the transcript's and the byte where its line starts.
    Line(String, u64),
}

impl StopIn {
    fn name(&self) -> Name {
        self.stop.id.clone().map_or_else(
            || Name::Line(self.transcript.clone(), self.stop.place),
            Name::Message,
        )
    }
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
pub struct Flags {
    /// Each stop in the session's transcripts, those that a rewind undid included, and then
    /// each in its subagents'.
    pub stops: Vec<StopIn>,

    /// `None` without a stop.
    pub state: Option<State>,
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

/// The stops in a session's turns and in its subagents.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stops {
    /// The last turns that no rewind undid, oldest first. What comes before the first prompt
    /// counts as a turn only if the model replied in it.
    pub turns: Vec<TurnStops>,

    /// Each stop in the session's subagents' transcripts.
    pub delegated: Vec<StopIn>,
}

/// These stops, each once.
fn first_copies(stops: impl Iterator<Item = StopIn>) -> Vec<StopIn> {
    let mut seen = BTreeSet::new();

    stops.filter(|stop| seen.insert(stop.name())).collect()
}

impl Part<'_> {
    /// The stops in the transcript itself that no rewind undid, or that may not be undone: a
    /// line that can't be read could be hiding the very message that tells.
    fn live_stops(&self) -> impl Iterator<Item = &Stop> {
        let stops = self.index.contents().stops.stops.iter();

        stops.filter(|stop| stop.id.is_none() || self.is_live(stop.place))
    }

    fn stop_in(&self, stop: &Stop) -> StopIn {
        StopIn {
            transcript: self.index.id().to_string(),
            stop: stop.clone(),
        }
    }
}

/// The turns so far.
#[derive(Default)]
struct Turns<'a> {
    turns: Vec<TurnStops>,

    /// The messages that came.
    messages: BTreeSet<&'a MessageId>,

    /// The stops that came, which can be a message that's one only in a later copy.
    stops: BTreeSet<Name>,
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
        let is_first = message
            .id
            .as_ref()
            .is_some_and(|id| self.messages.insert(id));

        if is_first && message.starts_turn {
            self.turns.push(TurnStops::default());
        }

        if is_first && message.is_reply {
            self.replied();
        }
    }

    fn note_stop(&mut self, stop: StopIn) {
        if self.stops.insert(stop.name()) {
            self.replied().stops.push(stop);
        }
    }
}

/// A message or a stop, to go through both by place.
enum Item<'a> {
    Message(&'a Message),
    Stop(StopIn),
}

impl History<'_> {
    /// Each stop in the session's subagents' transcripts.
    fn delegated(&self) -> Vec<StopIn> {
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

    /// Every stop, and whether any is still in what the model reads.
    pub fn flags(&self) -> Flags {
        let own = first_copies(self.0.iter().flat_map(|part| {
            let stops = part.index.contents().stops.stops.iter();

            stops.map(|stop| part.stop_in(stop))
        }));

        let delegated = self.delegated();
        let is_live =
            !delegated.is_empty() || self.0.iter().any(|part| part.live_stops().next().is_some());
        let stops: Vec<StopIn> = own.into_iter().chain(delegated).collect();

        let state = if is_live {
            State::Contaminated
        } else {
            State::LooksClean
        };

        Flags {
            state: (!stops.is_empty()).then_some(state),
            stops,
        }
    }

    /// The stops in the last turns, this many at most, and in the session's subagents.
    pub fn stops(&self, last: NonZeroUsize) -> Stops {
        let mut turns = Turns::default();

        for part in &self.0 {
            let messages = part
                .live_messages()
                .map(|message| (message.place, Item::Message(message)));
            let stops = part
                .live_stops()
                .map(|stop| (stop.place, Item::Stop(part.stop_in(stop))));

            // A stopped reply comes as a message and then, from the same place, as a stop.
            let mut items: Vec<(u64, Item<'_>)> = messages.chain(stops).collect();
            items.sort_by_key(|(place, _)| *place);

            for (_, item) in items {
                match item {
                    Item::Message(message) => turns.note_message(message),
                    Item::Stop(stop) => turns.note_stop(stop),
                }
            }
        }

        let mut turns = turns.turns;
        turns.drain(..turns.len().saturating_sub(last.get()));

        let ended = turns.len().saturating_sub(1);

        for turn in turns.iter_mut().take(ended) {
            turn.ended = true;
        }

        Stops {
            turns,
            delegated: self.delegated(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;
    use crate::testing::Session;
    use crate::testing::last_reply;
    use crate::testing::prompt;
    use crate::testing::stopped_reply;

    /// A line that can't be read.
    fn broken() -> String {
        r#"{"type": "assis"#.to_owned()
    }

    /// Each stop's ID, or else its place, after its transcript's.
    fn names(stops: &[StopIn]) -> Vec<String> {
        let name = |stop: &StopIn| {
            let id = stop.stop.id.as_ref();
            let name = id.map_or(format!("at {}", stop.stop.place), MessageId::to_string);

            format!("{} {name}", stop.transcript)
        };

        stops.iter().map(name).collect()
    }

    fn flags(session: &Session) -> (Vec<String>, Option<State>) {
        let flags = session.history().flags();

        (names(&flags.stops), flags.state)
    }

    /// The last turns' stops, and whether the model replied in each.
    fn turns(session: &Session, last: usize) -> Vec<(Vec<String>, bool)> {
        let stops = session.history().stops(NonZeroUsize::new(last).unwrap());

        stops
            .turns
            .iter()
            .map(|turn| (names(&turn.stops), turn.replied))
            .collect()
    }

    #[test]
    fn flags_are_none_without_a_stop() {
        let session = Session::new(&[&[prompt("m1", 1), last_reply("m2", 1)]]);

        assert_eq!(flags(&session), (Vec::new(), None));
        assert_eq!(flags(&Session::new(&[])), (Vec::new(), None));
    }

    #[test]
    fn flags_tell_a_stop_that_a_rewind_undid_from_one_that_stands() {
        let (start, stop, end) = (prompt("m1", 1), stopped_reply("m2", 1), prompt("m3", 1));

        let undone = Session::new(&[
            &[start.clone(), stop.clone()],
            &[start.clone(), end.clone()],
        ]);
        let standing = Session::new(&[
            &[start.clone(), stop.clone(), end.clone()],
            &[start, stop, end],
        ]);

        let stops = vec!["t1 m2".to_owned()];

        assert_eq!(flags(&undone), (stops.clone(), Some(State::LooksClean)));
        assert_eq!(flags(&standing), (stops, Some(State::Contaminated)));
    }

    #[test]
    fn flags_take_in_subagents_after_the_sessions_own() {
        let session = Session::with_subagents(&[
            (
                &[prompt("m1", 1)],
                &[&[stopped_reply("s1", 1)], &[broken()]],
            ),
            (&[stopped_reply("m2", 1)], &[&[stopped_reply("s1", 1)]]),
        ]);

        let delegated = ["t1-1 s1", "t1-2 at 0"];

        assert_eq!(
            flags(&session),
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
            names(&session.history().stops(NonZeroUsize::MIN).delegated),
            delegated
        );
    }

    #[test]
    fn flags_count_a_subagents_stop_by_itself() {
        let session = Session::with_subagents(&[(
            &[prompt("m1", 1), last_reply("m2", 1)],
            &[&[stopped_reply("s1", 1)]],
        )]);

        assert_eq!(
            flags(&session),
            (vec!["t1-1 s1".to_owned()], Some(State::Contaminated))
        );
    }

    #[test]
    fn flags_count_what_cant_be_read_even_where_a_rewind_undid_the_rest() {
        let start = prompt("m1", 1);
        let place = start.len() + 1;
        let session = Session::new(&[&[start.clone(), broken()], &[start, prompt("m2", 1)]]);

        let broken = vec![format!("t1 at {place}")];

        assert_eq!(flags(&session), (broken.clone(), Some(State::Contaminated)));
        assert_eq!(turns(&session, 9), [(broken, true), (Vec::new(), false)]);
    }

    #[test]
    fn a_stop_counts_though_an_earlier_copy_of_its_message_isnt_one() {
        let session = Session::new(&[&[
            prompt("m1", 1),
            last_reply("m2", 1),
            stopped_reply("m2", 1),
            stopped_reply("m2", 1),
        ]]);

        let stops = vec!["t1 m2".to_owned()];

        assert_eq!(flags(&session).0, stops);
        assert_eq!(turns(&session, 9), [(stops, true)]);
    }

    #[test]
    fn stops_fall_in_the_turn_that_they_end() {
        let note = r#"{"type": "system", "uuid": "m6", "subtype": "model_refusal_fallback"}"#;
        let session = Session::new(&[&[
            stopped_reply("m0", 1),
            prompt("m1", 1),
            last_reply("m2", 1),
            prompt("m3", 1),
            prompt("m5", 1),
            note.to_owned(),
            stopped_reply("m7", 1),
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
            .stops(NonZeroUsize::new(2).unwrap())
            .turns
            .iter()
            .map(|turn| turn.ended)
            .collect();

        assert_eq!(ended, [true, false]);
    }

    #[test]
    fn stops_start_a_turn_with_a_reply_only_before_the_first_prompt() {
        let summary = r#"{"type": "summary", "uuid": "m0"}"#.to_owned();
        let call = testing::call("m1", "1", "Read", "");

        assert!(turns(&Session::new(&[std::slice::from_ref(&summary)]), 9).is_empty());
        assert_eq!(
            turns(&Session::new(&[&[summary, call]]), 9),
            [(Vec::new(), true)]
        );
    }
}
