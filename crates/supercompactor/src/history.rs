//! What a session's transcripts say together, by their indexes.
//!
//! Rewinding a session starts a new transcript, a copy of the last one up to the point rewound
//! to. So what an earlier transcript has after the last message that a later one copies was
//! undone. A message that comes more than once, in one transcript or in several, counts once.

pub mod times;
pub mod stops;
pub mod files;
pub mod work;

use std::collections::BTreeSet;

use crate::index::Index;
use crate::index::event::Event;
use crate::index::message::Message;
use crate::index::message::MessageId;
use crate::index::stop::Stop;

/// For each transcript's messages, oldest transcript first, the place of the last one that a
/// rewind left. `None` if no later transcript copies any, so that none were undone.
fn live_ends(transcripts: &[&[Message]]) -> Vec<Option<u64>> {
    let mut ends = Vec::new();

    // The IDs in the transcripts after the one at hand, sorted.
    let mut later: Vec<&MessageId> = Vec::new();

    for (number, messages) in transcripts.iter().enumerate().rev() {
        let last_copied = messages
            .iter()
            .rev()
            .filter_map(|message| message.id.as_ref())
            .find(|id| later.binary_search(id).is_ok());

        // Of a message that the transcript has twice, the first is the one that counts.
        let end = messages
            .iter()
            .find(|message| last_copied.is_some() && message.id.as_ref() == last_copied);

        ends.push(end.map(|message| message.place));

        if number > 0 {
            later.extend(messages.iter().filter_map(|message| message.id.as_ref()));
            later.sort_unstable();
        }
    }

    ends.reverse();
    ends
}

/// One of a session's transcripts.
#[derive(Debug)]
struct Part<'a> {
    index: &'a Index,

    /// The place of the last message that a rewind left, if one undid the rest.
    end: Option<u64>,

    /// The last line, if it was cut off in the middle and a later transcript follows, so that
    /// nothing will finish it.
    cut_line: Option<Stop>,
}

impl<'a> Part<'a> {
    /// The messages that no rewind undid.
    fn live_messages(&self) -> impl Iterator<Item = &'a Message> + use<'a> {
        let end = self.end;
        let messages = self.index.contents().messages.iter();

        messages.take_while(move |message| end.is_none_or(|end| message.place <= end))
    }
}

/// A message to be read, which has an ID, and the index of the transcript that has it.
#[derive(Clone, Copy, Debug)]
pub struct Unread<'a> {
    pub index: &'a Index,
    pub message: &'a Message,
    pub id: &'a MessageId,
}

/// A message that isn't in any of a session's transcripts.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{0} is in none of the session's transcripts")]
pub struct UnknownMessage(pub MessageId);

/// A session's transcripts, oldest first.
#[derive(Debug)]
pub struct History<'a>(Vec<Part<'a>>);

impl<'a> History<'a> {
    /// The transcripts with these indexes, oldest first.
    pub fn of(indexes: &'a [Index]) -> Self {
        let messages: Vec<&[Message]> = indexes
            .iter()
            .map(|index| index.contents().messages.as_slice())
            .collect();

        let last = indexes.len().saturating_sub(1);

        let parts = indexes
            .iter()
            .zip(live_ends(&messages))
            .enumerate()
            .map(|(number, (index, end))| Part {
                index,
                end,
                cut_line: index.cut_line().filter(|_| number < last),
            })
            .collect();

        Self(parts)
    }

    /// The session's current transcript by itself, in which nothing was undone.
    pub fn current(&self) -> Self {
        let current = self.0.last().map(|part| Part {
            index: part.index,
            end: None,
            cut_line: None,
        });

        Self(current.into_iter().collect())
    }

    /// Every message to read, in order: the first copy of each that no rewind undid.
    pub fn all(&self) -> Vec<Unread<'a>> {
        let mut seen = BTreeSet::new();
        let mut all = Vec::new();

        for part in &self.0 {
            for message in part.live_messages() {
                if let Some(id) = message.id.as_ref().filter(|id| seen.insert(*id)) {
                    all.push(Unread {
                        index: part.index,
                        message,
                        id,
                    });
                }
            }
        }

        all
    }

    /// The messages to read after this one, or all of them without one.
    pub fn unread(&self, after: Option<&MessageId>) -> Result<Vec<Unread<'a>>, UnknownMessage> {
        let mut all = self.all();

        match after {
            Some(after) => all
                .iter()
                .position(|unread| unread.id == after)
                .map(|number| all.split_off(number + 1))
                .ok_or_else(|| UnknownMessage(after.clone())),
            None => Ok(all),
        }
    }

    /// The IDs of the calls that start a subagent, whose results are the subagents' reports.
    pub fn agent_calls(&self) -> BTreeSet<&'a str> {
        self.0
            .iter()
            .flat_map(|part| &part.index.contents().events)
            .filter_map(|(_, event)| match event {
                Event::AgentCalled(call) => Some(call.as_str()),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing;
    use crate::testing::Session;

    /// A transcript that gives messages with these IDs, one each.
    fn transcript(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| testing::prompt(id, 1)).collect()
    }

    fn session(transcripts: &[&[&str]]) -> Session {
        let lines: Vec<Vec<String>> = transcripts.iter().map(|ids| transcript(ids)).collect();

        Session::new(&lines.iter().map(Vec::as_slice).collect::<Vec<_>>())
    }

    /// The messages to read after one, each with its transcript's ID.
    fn unread(session: &Session, after: Option<&str>) -> Option<Vec<String>> {
        let after = after.map(MessageId::of);
        let unread = session.history().unread(after.as_ref()).ok()?;

        let names = unread
            .iter()
            .map(|unread| format!("{} {}", unread.index.id(), unread.id));

        Some(names.collect())
    }

    #[test]
    fn unread_gives_each_message_once_from_the_start_or_after_one() {
        let session = session(&[&["m1", "m2", "m3", "m2", "m3", "m4"]]);

        assert_eq!(
            unread(&session, None).unwrap(),
            ["t1 m1", "t1 m2", "t1 m3", "t1 m4"]
        );
        assert_eq!(unread(&session, Some("m2")).unwrap(), ["t1 m3", "t1 m4"]);
        assert!(unread(&session, Some("m4")).unwrap().is_empty());
    }

    #[test]
    fn unread_says_where_each_is() {
        let session = session(&[&["m1", "m2"]]);
        let unread = session
            .history()
            .unread(Some(&MessageId::of("m1")))
            .unwrap();

        assert_eq!(
            unread[0].message.place,
            testing::prompt("m1", 1).len() as u64 + 1
        );
    }

    #[test]
    fn unread_leaves_out_what_a_rewind_undid() {
        let session = session(&[&["m1", "m2", "m3"], &["m1", "m2", "m4"]]);

        assert_eq!(unread(&session, None).unwrap(), ["t1 m1", "t1 m2", "t2 m4"]);
        assert_eq!(unread(&session, Some("m1")).unwrap(), ["t1 m2", "t2 m4"]);
        assert_eq!(unread(&session, Some("m3")), None);
    }

    #[test]
    fn unread_keeps_all_of_a_transcript_that_no_later_one_copies() {
        let session = session(&[&["m1", "m2"], &["m3"], &["m3", "m4"]]);

        assert_eq!(
            unread(&session, None).unwrap(),
            ["t1 m1", "t1 m2", "t2 m3", "t3 m4"]
        );
    }

    #[test]
    fn unread_takes_any_later_transcript_for_a_copy() {
        // The third goes back to before the second, which went on from `m2`.
        let session = session(&[&["m1", "m2", "m3"], &["m1", "m2", "m4"], &["m1", "m5"]]);

        assert_eq!(unread(&session, None).unwrap(), ["t1 m1", "t1 m2", "t3 m5"]);
    }

    #[test]
    fn unread_takes_a_copy_in_any_later_transcript() {
        let session = session(&[&["m1", "m2"], &["m3"], &["m1", "m4"]]);

        assert_eq!(unread(&session, None).unwrap(), ["t1 m1", "t2 m3", "t3 m4"]);
    }

    #[test]
    fn unread_ends_at_the_first_copy_of_the_last_message_left() {
        let session = session(&[&["m1", "m2", "m3", "m1", "m4"], &["m1", "m5"]]);

        assert_eq!(unread(&session, None).unwrap(), ["t1 m1", "t2 m5"]);
    }

    #[test]
    fn unread_fails_after_a_message_that_isnt_there() {
        let session = session(&[&["m1"]]);
        let error = session
            .history()
            .unread(Some(&MessageId::of("m9")))
            .unwrap_err();

        assert_eq!(
            error.to_string(),
            "m9 is in none of the session's transcripts"
        );
    }

    #[test]
    fn unread_and_times_are_empty_without_a_transcript() {
        let session = Session::new(&[]);

        assert!(unread(&session, None).unwrap().is_empty());
        assert_eq!(session.history().times(None), times::Times::default());
    }

    #[test]
    fn agent_calls_are_those_that_start_a_subagent() {
        let session = Session::new(&[
            &[testing::call("m1", "1", "Agent", "")],
            &[
                testing::call("m2", "2", "Bash", ""),
                testing::call("m3", "3", "Task", ""),
            ],
        ]);

        let calls: Vec<&str> = session.history().agent_calls().into_iter().collect();

        assert_eq!(calls, ["toolu_1", "toolu_3"]);
    }
}
