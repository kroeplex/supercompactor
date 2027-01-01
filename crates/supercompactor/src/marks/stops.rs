//! Tells the stops apart that the records of a mark list, and finds those that are known.

use std::collections::BTreeMap;

use chrono::DateTime;
use chrono::Utc;

use crate::name::Slug;
use crate::record::Evidence;
use crate::record::Text;
use crate::time;

/// A stop, by what tells it apart from others.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Stop<'a> {
    /// The ID of its message, if that can be read.
    pub message: Option<&'a Text>,
    transcript: &'a Text,

    /// When it was, if that can be read.
    pub time: Option<DateTime<Utc>>,

    /// If neither can be read, which one it is of those that its record has of its transcript,
    /// as nothing else tells them apart.
    number: Option<usize>,

    /// Whether it's a line that can't be read, and its name is known. Its time can be another
    /// message's then, or the switch-on's, so it tells it from nothing.
    pub is_line: bool,

    /// Whether it holds its session whenever it was, as it isn't a stop: a person's hold, or a
    /// record that a clear lists.
    pub is_hold: bool,
}

/// The stops that are this evidence, each in its place.
pub fn read<'a>(evidence: impl IntoIterator<Item = &'a Evidence>) -> Vec<Stop<'a>> {
    let mut nameless: BTreeMap<&Text, usize> = BTreeMap::new();

    evidence
        .into_iter()
        .map(|stop| {
            let transcript = &stop.transcript;
            let message = Some(&stop.message).filter(|message| !message.is_unknown());
            let time = time::parse_as_utc(stop.time.as_str());

            let number = (message.is_none() && time.is_none()).then(|| {
                let number = nameless.entry(transcript).or_default();
                *number += 1;

                *number
            });

            Stop {
                message,
                transcript,
                time,
                number,
                is_line: stop.kind == Slug::LINE && message.is_some(),
                is_hold: [Slug::HOLD, Slug::MARK].contains(&stop.kind),
            }
        })
        .collect()
}

/// When each of some stops was first recorded, by what tells them apart.
type Recorded<Key> = BTreeMap<Key, DateTime<Utc>>;

/// The stops that some records list. Two are the same one by their message. If a message can't be
/// read, it takes the same time in the same transcript.
#[derive(Clone, Debug, Default)]
pub struct Known<'a> {
    messages: Recorded<&'a Text>,

    /// Those with a time, whatever else they have.
    places: Recorded<(&'a Text, DateTime<Utc>)>,

    /// The same, but only those whose message can't be read.
    unnamed: Recorded<(&'a Text, DateTime<Utc>)>,

    nameless: Recorded<(&'a Text, usize)>,
}

impl<'a> Known<'a> {
    /// Whether a clear listed the record with this digest.
    pub fn has_record(&self, digest: &Text) -> bool {
        self.messages.contains_key(digest)
    }

    /// Takes in the stops of the next record, which is from `recorded`.
    pub fn add(&mut self, stops: &[Stop<'a>], recorded: DateTime<Utc>) {
        for stop in stops {
            let transcript = stop.transcript;

            if let Some(message) = stop.message {
                self.messages.entry(message).or_insert(recorded);
            }

            if let Some(time) = stop.time.filter(|_| !stop.is_line) {
                self.places.entry((transcript, time)).or_insert(recorded);

                if stop.message.is_none() {
                    self.unnamed.entry((transcript, time)).or_insert(recorded);
                }
            }

            if let Some(number) = stop.number {
                self.nameless
                    .entry((transcript, number))
                    .or_insert(recorded);
            }
        }
    }

    /// When `stop` was first recorded, or `None` if it isn't known.
    pub fn recorded(&self, stop: &Stop<'a>) -> Option<DateTime<Utc>> {
        let place = stop
            .time
            .filter(|_| !stop.is_line)
            .map(|time| (stop.transcript, time));

        let by_name = stop.message.and_then(|message| self.messages.get(message));

        let by_place = place.and_then(|place| match stop.message {
            Some(_) => self.unnamed.get(&place),
            None => self.places.get(&place),
        });

        let by_number = stop
            .number
            .and_then(|number| self.nameless.get(&(stop.transcript, number)));

        [by_name, by_place, by_number]
            .into_iter()
            .flatten()
            .min()
            .copied()
    }

    /// Whether `stop` is one of them.
    pub fn has(&self, stop: &Stop<'a>) -> bool {
        self.recorded(stop).is_some()
    }
}

/// Those of `evidence` that `known` doesn't have.
pub fn missing<'a>(evidence: &'a [Evidence], known: &[Evidence]) -> Vec<&'a Evidence> {
    let mut all = Known::default();
    all.add(&read(known), DateTime::UNIX_EPOCH);

    evidence
        .iter()
        .zip(read(evidence))
        .filter(|(_, stop)| !all.has(stop))
        .map(|(evidence, _)| evidence)
        .collect()
}
