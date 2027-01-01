//! A subject's records as they're stored: the lines of its log, from every branch of the store.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use chrono::DateTime;
use chrono::Utc;

use crate::git::GitError;
use crate::json::Object;
use crate::time;

/// The place of a line, such as `line 3 of alpha/log.jsonl on main`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Place {
    /// The log's path and branch.
    pub log: Arc<str>,

    /// The line's number, counted from 1.
    pub line: usize,
}

impl fmt::Display for Place {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "line {} of {}", self.line, self.log)
    }
}

/// A line of a log, which is a JSON object.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Line {
    pub place: Place,
    pub text: Vec<u8>,
}

/// When a line says that its record was written, if that can be read.
fn written(line: &Line) -> Option<DateTime<Utc>> {
    Object::parse(&line.text)
        .and_then(|record| record.get("time")?.text())
        .and_then(|time| time::parse(&time))
}

/// The lines of several branches' logs, in the order that they were written in. Each branch
/// keeps its own order, and of two lines from the same time, the earlier branch's comes first.
///
/// A line that's on more than one branch, as when one branch began as a copy of another, is
/// there as many times as one branch has it.
fn merge(branches: Vec<Vec<Line>>) -> Vec<Line> {
    let mut all = Vec::new();

    for (branch, lines) in branches.into_iter().enumerate() {
        // The latest time so far, so that sorting by it keeps the branch's order.
        let mut latest = DateTime::<Utc>::MIN_UTC;
        let mut copies: BTreeMap<Vec<u8>, usize> = BTreeMap::new();

        for line in lines {
            latest = written(&line).map_or(latest, |time| time.max(latest));

            let copy = copies.entry(line.text.clone()).or_default();
            *copy += 1;
            all.push((latest, branch, *copy, line));
        }
    }

    all.sort_by_key(|(time, branch, ..)| (*time, *branch));

    let mut kept: BTreeMap<Vec<u8>, usize> = BTreeMap::new();

    all.into_iter()
        .filter_map(|(_, _, copy, line)| {
            let kept = kept.entry(line.text.clone()).or_default();
            let is_new = copy > *kept;
            *kept = copy.max(*kept);

            is_new.then_some(line)
        })
        .collect()
}

/// Why a log may have more than what was read of it.
#[derive(Debug, thiserror::Error)]
pub enum UnreadableLog {
    #[error("{0} isn't a JSON object")]
    NotAnObject(Place),

    #[error("git can't read {0}")]
    Lost(Arc<str>),

    /// The branch could have a log of any subject.
    #[error("git can't read a branch: {0}")]
    Branch(String),

    #[error(transparent)]
    Git(#[from] GitError),
}

/// What a branch has of a subject's log.
#[derive(Debug)]
pub(crate) struct OfBranch {
    /// What it's called in an error, such as `alpha/log.jsonl on main`.
    pub name: Arc<str>,

    pub contents: Result<Vec<u8>, UnreadableLog>,
}

/// A subject's log: what every branch has of it.
#[derive(Debug, Default)]
pub struct Log {
    lines: Vec<Line>,

    /// Why there may be more lines than these, if so.
    unreadable: Option<UnreadableLog>,
}

impl Log {
    /// The log of which each branch has this.
    pub(crate) fn new(of_branches: Vec<OfBranch>) -> Self {
        let mut branches = Vec::new();
        let mut unreadable = None;

        for OfBranch { name, contents } in of_branches {
            let contents = contents.unwrap_or_else(|error| {
                unreadable.get_or_insert(error);
                Vec::new()
            });

            let mut lines = Vec::new();

            for (i, text) in contents.split(|&byte| byte == b'\n').enumerate() {
                let place = Place {
                    log: Arc::clone(&name),
                    line: i + 1,
                };

                if Object::parse(text).is_some() {
                    lines.push(Line {
                        place,
                        text: text.to_vec(),
                    });
                } else if !text.is_empty() {
                    unreadable.get_or_insert(UnreadableLog::NotAnObject(place));
                }
            }

            branches.push(lines);
        }

        Self {
            lines: merge(branches),
            unreadable,
        }
    }

    /// Every line of the log, or why some can't be read.
    pub fn whole(self) -> Result<Vec<Line>, UnreadableLog> {
        self.unreadable.map_or(Ok(self.lines), Err)
    }

    /// The lines that can be read, and why there may be more, if so. What's missing could be
    /// what holds a session, so that has to be told.
    pub fn legible(self) -> (Vec<Line>, Option<UnreadableLog>) {
        (self.lines, self.unreadable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line of a log from this minute, for which `text` tells it from others.
    fn record(minute: u32, text: &str) -> String {
        format!(r#"{{"time":"2026-12-01T12:{minute:02}:00Z","text":"{text}"}}"#)
    }

    /// The log that branches have as these lines.
    fn log(branches: &[&[String]]) -> Log {
        Log::new(
            branches
                .iter()
                .enumerate()
                .map(|(i, lines)| OfBranch {
                    name: format!("log {i}").into(),
                    contents: Ok(lines.join("\n").into_bytes()),
                })
                .collect(),
        )
    }

    /// The text of each of these lines, and the error if there is one.
    fn texts(log: Log) -> (Vec<String>, Option<String>) {
        let (lines, unreadable) = log.legible();

        (
            lines
                .into_iter()
                .map(|line| String::from_utf8(line.text).unwrap())
                .collect(),
            unreadable.map(|error| error.to_string()),
        )
    }

    #[test]
    fn whole_gives_each_line_with_its_place() {
        let lines = [record(2, "a"), String::new(), record(1, "b"), String::new()];

        let whole = log(&[&lines]).whole().unwrap();

        let places: Vec<String> = whole.iter().map(|line| line.place.to_string()).collect();
        let texts: Vec<&[u8]> = whole.iter().map(|line| &line.text[..]).collect();

        assert_eq!(places, ["line 1 of log 0", "line 3 of log 0"]);
        assert_eq!(texts, [lines[0].as_bytes(), lines[2].as_bytes()]);
        assert_eq!(log(&[]).whole().unwrap(), []);
    }

    #[test]
    fn whole_fails_on_a_line_that_isnt_an_object() {
        for line in ["[]", "{", " ", "null"] {
            let lines = [record(1, "a"), line.to_owned(), record(2, "b")];

            let failed = log(&[&lines]).whole().unwrap_err();
            let (legible, unreadable) = texts(log(&[&lines]));

            assert_eq!(
                failed.to_string(),
                "line 2 of log 0 isn't a JSON object",
                "{line:?}"
            );
            assert_eq!(legible, [record(1, "a"), record(2, "b")], "{line:?}");
            assert_eq!(unreadable, Some(failed.to_string()), "{line:?}");
        }
    }

    #[test]
    fn legible_gives_what_the_other_branches_have() {
        let lost = |name: &str| OfBranch {
            name: name.into(),
            contents: Err(UnreadableLog::Lost(name.into())),
        };

        let legible = OfBranch {
            name: "log 1".into(),
            contents: Ok(record(1, "a").into_bytes()),
        };

        let log = Log::new(vec![lost("log 0"), legible, lost("log 2")]);

        assert_eq!(
            texts(log),
            (
                vec![record(1, "a")],
                Some("git can't read log 0".to_owned())
            )
        );
    }

    #[test]
    fn merge_goes_by_time_and_keeps_each_branchs_order() {
        let one = [record(2, "a"), record(1, "b"), record(5, "c")];
        let no_time = r#"{"text":"d"}"#.to_owned();
        let bad_time = r#"{"time":"2026-12-01T12:09:00","text":"e"}"#.to_owned();
        let other = [record(2, "f"), no_time, bad_time, record(3, "g")];

        let (merged, unreadable) = texts(log(&[&one, &other]));

        let order = [
            &one[0], &one[1], &other[0], &other[1], &other[2], &other[3], &one[2],
        ];

        assert_eq!(merged.iter().collect::<Vec<_>>(), order);
        assert_eq!(unreadable, None);
    }

    #[test]
    fn merge_keeps_a_copied_line_once() {
        let copied = [record(1, "a"), record(1, "a"), record(2, "b")];
        let longer = [&copied[..], &[record(2, "b"), record(3, "c")]].concat();

        for branches in [[&copied[..], &longer], [&longer, &copied]] {
            assert_eq!(texts(log(&branches)).0, longer);
        }
    }
}
