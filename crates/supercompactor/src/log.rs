//! A subject's records as they're stored: the lines of its log, from every branch of the store.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use chrono::DateTime;
use chrono::Utc;
use sha2::Digest;
use sha2::Sha256;

use crate::git::GitError;
use crate::json::Object;
use crate::name::Subject;
use crate::record::Kind;
use crate::record::Mark;
use crate::record::Record;
use crate::record::Text;
use crate::record::UnreadableRecord;
use crate::time;

/// What a subject's log on a branch is called, such as `alpha/log.jsonl on main`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LogName {
    pub path: Arc<str>,
    pub branch: Arc<str>,
}

impl fmt::Display for LogName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} on {}", self.path, self.branch)
    }
}

/// One that's called so on the branch `main`.
#[cfg(test)]
impl<T: Into<Arc<str>>> From<T> for LogName {
    fn from(path: T) -> Self {
        Self {
            path: path.into(),
            branch: "main".into(),
        }
    }
}

/// The place of a line, such as `line 3 of alpha/log.jsonl on main`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinePlace {
    pub log: LogName,

    /// The line's number, counted from 1.
    pub line: usize,
}

impl fmt::Display for LinePlace {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "line {} of {}", self.line, self.log)
    }
}

/// Where a line says that its record was read from, which one that isn't valid can say too.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LegibleSource {
    pub transcript: Option<Text>,
    pub session: Option<Text>,

    /// Whether it doesn't say which transcript in a way that can be read, or which session where it
    /// has one.
    is_unclear: bool,
}

impl LegibleSource {
    fn read(record: &Object<'_>) -> Option<Self> {
        let source = record.get("source").filter(|source| !source.is_null())?;
        let fields = source.object();

        let field = |name| {
            fields
                .as_ref()
                .and_then(|fields| fields.get(name))
                .filter(|value| !value.is_null())
        };
        let text = |name| Text::parse(&field(name)?.text()?);

        let (transcript, session) = (text("transcript"), text("session"));
        let is_unclear = transcript.is_none() || (session.is_none() && field("session").is_some());

        Some(Self {
            transcript,
            session,
            is_unclear,
        })
    }
}

/// A line of a log that can be read, as far as it says what it's about.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LogLine {
    pub place: LinePlace,
    pub text: Vec<u8>,

    /// Its record, or what a reader has to make of it without one.
    pub record: Result<Record, UnreadableRecord>,

    /// When it says that its record was written, if that can be read.
    pub written: Option<DateTime<Utc>>,

    /// Where it says that its record was read from, if it does.
    pub source: Option<LegibleSource>,
}

/// What tells these bytes from any others, in hexadecimal.
pub(crate) fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl LogLine {
    /// The line here with this text, or `None` if that isn't a JSON object.
    fn read(place: &LinePlace, text: &[u8]) -> Option<Self> {
        let object = Object::parse(text)?;
        let record = Record::read_stored(text);

        (record != Err(UnreadableRecord::Line)).then(|| Self {
            place: place.clone(),
            text: text.to_vec(),
            record,
            written: object
                .get("time")
                .and_then(|time| time::parse(&time.text()?)),
            source: LegibleSource::read(&object),
        })
    }

    /// The mark that its record is, even if it can't be read in full.
    pub fn mark(&self) -> Option<&Mark> {
        match &self.record {
            Ok(Record {
                kind: Kind::Contaminated(mark),
                ..
            }) => Some(mark),
            Err(UnreadableRecord::Mark { legible, .. }) => Some(&legible.mark),
            Err(
                UnreadableRecord::Line
                | UnreadableRecord::Nameless(_)
                | UnreadableRecord::Holding(_)
                | UnreadableRecord::Other(_),
            )
            | Ok(_) => None,
        }
    }

    /// Whether it says that its record was read from somewhere, but not where or when in a way that
    /// can be read.
    pub fn is_unclear(&self) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| source.is_unclear || self.written.is_none())
    }

    /// What tells its record from any other, whatever branch it's on. A clear lists a record by it.
    pub fn name(&self) -> String {
        digest(&self.text)
    }
}

/// The lines of a log that's called `log`, or of the part of it that starts at the line numbered
/// `first`, without the empty ones. In place of one that isn't a JSON object is where it is.
pub(crate) fn lines(
    log: &LogName,
    first: usize,
    contents: &[u8],
) -> impl Iterator<Item = Result<LogLine, LinePlace>> {
    contents
        .split(|&byte| byte == b'\n')
        .zip(first..)
        .filter(|(text, _)| !text.is_empty())
        .map(|(text, line)| {
            let place = LinePlace {
                log: log.clone(),
                line,
            };

            LogLine::read(&place, text).ok_or(place)
        })
}

/// Why a log may have more than what was read of it.
#[derive(Debug, thiserror::Error)]
pub enum UnreadableLog {
    #[error("{0} isn't a JSON object")]
    NotAnObject(LinePlace),

    /// The mark could be on any session.
    #[error("the mark on {0} doesn't name its session")]
    Nameless(LinePlace),

    #[error("git can't read {0}")]
    Lost(LogName),

    /// The branch could have a log of any subject.
    #[error("git can't read a branch: {0}")]
    Branch(String),

    /// The log is damaged, or git is.
    #[error("{log}: {error}")]
    Git { log: LogName, error: GitError },
}

/// What a branch has of a subject's log.
#[derive(Debug)]
pub(crate) struct OfBranch {
    pub name: LogName,

    pub contents: Result<Vec<u8>, UnreadableLog>,
}

impl OfBranch {
    /// The lines that can be read, and why there may be more, if so.
    fn read(self) -> (Vec<LogLine>, Option<UnreadableLog>) {
        let Self { name, contents } = self;

        let (contents, mut unreadable) = match contents {
            Ok(contents) => (contents, None),
            Err(error) => (Vec::new(), Some(error)),
        };

        let mut lines = Vec::new();

        for line in self::lines(&name, 1, &contents) {
            match line {
                Ok(LogLine {
                    place,
                    record: Err(UnreadableRecord::Nameless(_)),
                    ..
                }) => {
                    unreadable.get_or_insert(UnreadableLog::Nameless(place));
                }

                Ok(line) => lines.push(line),

                Err(place) => {
                    unreadable.get_or_insert(UnreadableLog::NotAnObject(place));
                }
            }
        }

        (lines, unreadable)
    }
}

/// The lines of several branches' logs, in the order that they were written in. Each branch
/// keeps its own order, and of two lines from the same time, the earlier branch's comes first.
/// A line that's on more than one branch, as when one branch began as a copy of another, is
/// there as many times as one branch has it.
fn merge(branches: Vec<Vec<LogLine>>) -> Vec<LogLine> {
    let mut all = Vec::new();

    for (branch, lines) in branches.into_iter().enumerate() {
        // The latest time so far, so that sorting by it keeps the branch's order.
        let mut latest = DateTime::<Utc>::MIN_UTC;
        let mut copies: BTreeMap<Vec<u8>, usize> = BTreeMap::new();

        for line in lines {
            latest = line.written.map_or(latest, |time| time.max(latest));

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

/// A subject's log: what every branch has of it. By default, that's nothing.
#[derive(Debug, Default)]
pub struct Log {
    lines: Vec<LogLine>,

    /// Why there may be more lines than these, if so.
    unreadable: Option<Arc<UnreadableLog>>,
}

impl Log {
    /// The log of which each branch has this.
    pub(crate) fn new(of_branches: Vec<OfBranch>) -> Self {
        let (branches, unreadable): (Vec<Vec<LogLine>>, Vec<Option<UnreadableLog>>) =
            of_branches.into_iter().map(OfBranch::read).unzip();

        Self {
            lines: merge(branches),
            unreadable: unreadable.into_iter().flatten().next().map(Arc::new),
        }
    }

    /// Since when marked sessions are held, if the log says so: the earliest time that can be read.
    pub fn switched_on(&self) -> Option<DateTime<Utc>> {
        self.lines
            .iter()
            .filter_map(|line| match &line.record {
                Ok(Record {
                    kind: Kind::Holding { enforce_from },
                    ..
                }) => Some(enforce_from.time()),
                _ => None,
            })
            .min()
    }

    /// The first line that says since when they are in a way that can't be read, such as a newer
    /// version's. That could be any time.
    pub fn unknown_switch_on(&self) -> Option<&LinePlace> {
        self.lines
            .iter()
            .find(|line| matches!(line.record, Err(UnreadableRecord::Holding(_))))
            .map(|line| &line.place)
    }

    /// Whether a line that can be read has a mark on `session`, whatever its state.
    pub fn is_marked(&self, session: &Text) -> bool {
        self.lines
            .iter()
            .filter_map(LogLine::mark)
            .any(|mark| mark.session == *session)
    }

    /// Every line of the log, or why some can't be read.
    pub fn whole(&self) -> Result<&[LogLine], Arc<UnreadableLog>> {
        self.unreadable.clone().map_or(Ok(&self.lines), Err)
    }

    /// The lines that can be read, and why there may be more, if so. What's missing could be
    /// what holds a session, so that has to be told.
    pub fn legible(&self) -> (&[LogLine], Option<&UnreadableLog>) {
        (&self.lines, self.unreadable.as_deref())
    }
}

/// The logs of all subjects in a store. Only a store gives them, so that nothing goes by some of
/// them where the others count too.
#[derive(Debug, Default)]
pub struct AllLogs(BTreeMap<Subject, Arc<Log>>);

impl AllLogs {
    pub(crate) fn new(logs: BTreeMap<Subject, Log>) -> Self {
        Self(
            logs.into_iter()
                .map(|(subject, log)| (subject, Arc::new(log)))
                .collect(),
        )
    }

    /// Whether each log can be read in full.
    pub(crate) fn are_whole(&self) -> bool {
        self.iter().all(|log| log.whole().is_ok())
    }

    pub fn iter(&self) -> impl Iterator<Item = &Log> {
        self.0.values().map(|log| &**log)
    }

    /// Each log, with its subject.
    pub fn by_subject(&self) -> impl Iterator<Item = (&Subject, &Log)> {
        self.0.iter().map(|(subject, log)| (subject, &**log))
    }

    /// The log of this subject, if it has one.
    pub fn get(&self, subject: &Subject) -> Option<&Log> {
        self.0.get(subject).map(|log| &**log)
    }

    /// The log of this subject, which is empty if it has none.
    pub fn log(&self, subject: &Subject) -> Arc<Log> {
        self.0.get(subject).cloned().unwrap_or_default()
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
                .iter()
                .map(|line| String::from_utf8(line.text.clone()).unwrap())
                .collect(),
            unreadable.map(ToString::to_string),
        )
    }

    #[test]
    fn whole_gives_each_line_with_its_place() {
        let lines = [record(2, "a"), String::new(), record(1, "b"), String::new()];

        let log = self::log(&[&lines]);
        let whole = log.whole().unwrap();

        let places: Vec<String> = whole.iter().map(|line| line.place.to_string()).collect();
        let texts: Vec<&[u8]> = whole.iter().map(|line| &line.text[..]).collect();

        assert_eq!(
            places,
            ["line 1 of log 0 on main", "line 3 of log 0 on main"]
        );
        assert_eq!(texts, [lines[0].as_bytes(), lines[2].as_bytes()]);
        assert_eq!(self::log(&[]).whole().unwrap(), []);
    }

    #[test]
    fn whole_gives_each_lines_record() {
        let read = concat!(
            r#"{"time":"2026-12-01T12:00:00Z","subject":"alpha","type":"summary","topic":"notes""#,
            r#","title":"Notes","text":"Took notes.","audience":"team"}"#
        );
        let newer = r#"{"type":"newer"}"#;

        let log = log(&[&[read.to_owned(), newer.to_owned()]]);
        let whole = log.whole().unwrap();

        assert_eq!(whole[0].record, Record::read_stored(read.as_bytes()));
        assert!(whole[0].record.is_ok());
        assert_eq!(whole[1].record, Record::read_stored(newer.as_bytes()));
        assert!(whole[1].record.is_err());
    }

    #[test]
    fn whole_fails_on_a_line_that_isnt_an_object() {
        let (first, last) = (record(1, "a"), record(2, "b"));

        for line in [
            b"[]",
            &b"{"[..],
            b" ",
            b"null",
            b"\0",
            b"{\"text\":\"\xe9\"}",
        ] {
            let log = || {
                Log::new(vec![OfBranch {
                    name: "log 0".into(),
                    contents: Ok([first.as_bytes(), line, last.as_bytes()].join(&b'\n')),
                }])
            };

            let failed = log().whole().unwrap_err().to_string();

            assert_eq!(
                failed, "line 2 of log 0 on main isn't a JSON object",
                "{line:?}"
            );
            assert_eq!(
                texts(log()),
                (vec![first.clone(), last.clone()], Some(failed)),
                "{line:?}"
            );
        }
    }

    #[test]
    fn whole_fails_on_a_mark_that_could_be_on_any_session() {
        let mark = r#"{"type":"contaminated","reason":"refusal"}"#.to_owned();
        let on_one = r#"{"type":"contaminated","session":"local_1"}"#.to_owned();

        let log = |mark| self::log(&[&[record(1, "a"), mark]]);

        assert_eq!(
            log(mark).whole().unwrap_err().to_string(),
            "the mark on line 2 of log 0 on main doesn't name its session"
        );
        assert_eq!(log(on_one).whole().unwrap().len(), 2);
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
                Some("git can't read log 0 on main".to_owned())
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
