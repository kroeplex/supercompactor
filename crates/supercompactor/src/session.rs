//! Finds a session by its ID, and the transcripts it has written. The Claude desktop app keeps
//! a record of each session, `<session ID>.json`, two directories deep in
//! `claude-code-sessions`, which names its current transcript and the ones before it. Several
//! copies of the app can run at once, each with a profile of its own. None of it is a
//! documented contract, so this reads only the fields it needs.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::ffi::OsString;
use std::fmt;
use std::path::Path;
use std::path::PathBuf;

use crate::environment::Environment;
use crate::environment::NoHome;
use crate::environment::System;
use crate::files::Place;
use crate::files::Unreadable;
use crate::id::Id;
use crate::json::Object;
use crate::json::Value;
use crate::projects::Listing;
use crate::projects::Transcript;

/// What the name of a directory with a profile of the app starts with.
const PROFILE: &str = "Claude";

/// The directory in a profile that holds its records.
const RECORDS: &str = "claude-code-sessions";

/// Where the desktop app keeps its records of sessions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Records {
    /// In this directory.
    Directory(PathBuf),

    /// In each of the app's profiles, which are in this directory: `Claude`, and any other
    /// whose name starts so.
    Profiles(PathBuf),
}

impl Records {
    /// Where the app keeps them on this system: in each of its profiles.
    pub fn of(environment: &Environment) -> Result<Self, NoHome> {
        let directory = match environment.system {
            System::MacOs => environment.home()?.join("Library/Application Support"),
            System::Windows => match environment.path("APPDATA") {
                Some(directory) => directory,
                None => environment.home()?.join("AppData").join("Roaming"),
            },
            System::Other => environment.settings()?,
        };

        Ok(Self::Profiles(directory))
    }

    /// What's directly in each directory of records, sorted.
    fn outer(&self) -> Result<Vec<Place>, Unreadable> {
        match self {
            Self::Directory(directory) => Place::new(directory).inside(),
            Self::Profiles(directory) => {
                let mut outer = Vec::new();

                for profile in Place::new(directory).inside()? {
                    let name = profile.name().as_encoded_bytes();

                    if name.starts_with(PROFILE.as_bytes()) {
                        outer.extend(profile.join(RECORDS).inside()?);
                    }
                }

                Ok(outer)
            }
        }
    }

    /// What's where records are, sorted by path. Not all of it is one.
    fn files(&self) -> Result<Vec<Place>, Unreadable> {
        let mut files = Vec::new();

        for outer in self.outer()? {
            for directory in outer.inside()? {
                files.extend(directory.inside()?);
            }
        }

        Ok(files)
    }
}

impl fmt::Display for Records {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Directory(directory) => directory.display().fmt(formatter),
            Self::Profiles(directory) => directory
                .join(format!("{PROFILE}*"))
                .join(RECORDS)
                .display()
                .fmt(formatter),
        }
    }
}

/// Why a session or its transcript wasn't found.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// No record has its ID, so it isn't one of this computer's.
    #[error("no session record for {id} in {records}")]
    NoRecord { id: Id, records: Records },

    /// A record with its ID isn't one that can be read, so the session's transcripts aren't
    /// known.
    #[error("{} isn't a session record: {fault}", path.display())]
    BrokenRecord { path: PathBuf, fault: &'static str },

    /// It's the ID of a transcript that several sessions have.
    #[error("{id} is a transcript of several sessions, so say which one: {sessions}")]
    Several { id: Id, sessions: String },

    /// It has written no transcript yet.
    #[error("session {0} has no transcript yet")]
    NoTranscriptYet(Id),

    /// Its record names earlier transcripts, but not the one that it's writing.
    #[error("session {0} has no current transcript, only earlier ones")]
    NoCurrentTranscript(Id),

    /// The transcript that it's writing, by this ID, is nowhere.
    #[error("no transcript {0}")]
    NoTranscript(Id),

    /// What could hold its record or a transcript can't be read.
    #[error(transparent)]
    Unreadable(#[from] Unreadable),
}

/// A session, as the desktop app's record has it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    pub id: Id,

    /// The ID of the transcript that it's writing, once it has one.
    pub current: Option<Id>,

    /// The IDs of the transcripts before that one, oldest first.
    pub prior: Vec<Id>,

    /// When it was last active, in milliseconds since the epoch, or 0 if that isn't known.
    last_active: i64,

    /// Where the record is that says so.
    pub record: PathBuf,
}

/// The ID that `value` holds.
fn id(value: Value<'_>) -> Option<Id> {
    Id::parse(&value.text()?).ok()
}

impl Session {
    /// The session with this ID that a record's JSON describes, or what's wrong with it.
    fn parse(session: &Id, path: &Path, json: &[u8]) -> Result<Self, &'static str> {
        let record = Object::parse(json).ok_or("it isn't a JSON object")?;

        // `null` is the same as no value.
        let field = |key| record.get(key).filter(|value| !value.is_null());

        field("sessionId")
            .and_then(Value::text)
            .ok_or("it has no sessionId")?;

        let current = field("cliSessionId")
            .map(|value| id(value).ok_or("its cliSessionId isn't an ID"))
            .transpose()?;

        let prior = field("priorCliSessionIds")
            .map_or_else(
                || Some(Vec::new()),
                |value| value.items()?.into_iter().map(id).collect(),
            )
            .ok_or("its priorCliSessionIds aren't a list of IDs")?;

        let last_active = field("lastActivityAt")
            .map_or(Some(0), Value::integer)
            .ok_or("its lastActivityAt isn't an integer")?;

        Ok(Self {
            id: session.clone(),
            current,
            prior,
            last_active,
            record: path.to_path_buf(),
        })
    }

    /// The IDs of its transcripts, oldest first, whatever has become of their files.
    pub fn transcript_ids(&self) -> Vec<&Id> {
        self.prior.iter().chain(&self.current).collect()
    }

    /// The transcript that it's writing, whatever has become of the earlier ones.
    pub fn current_transcript(&self, projects: &Listing) -> Result<Transcript, SessionError> {
        let id = self.current.as_ref().ok_or_else(|| {
            if self.prior.is_empty() {
                SessionError::NoTranscriptYet(self.id.clone())
            } else {
                SessionError::NoCurrentTranscript(self.id.clone())
            }
        })?;
        let current = projects.find(id)?;

        if current.path.is_some() {
            Ok(current)
        } else {
            Err(SessionError::NoTranscript(id.clone()))
        }
    }

    /// Its transcripts that are there, oldest first, also if the current one isn't. One can be gone
    /// while some of its subagents' are still there.
    pub fn remains(&self, projects: &Listing) -> Result<Vec<Transcript>, Unreadable> {
        let transcripts: Result<Vec<Transcript>, Unreadable> = self
            .transcript_ids()
            .into_iter()
            .map(|id| projects.find(id))
            .collect();

        let mut transcripts = transcripts?;
        transcripts
            .retain(|transcript| transcript.path.is_some() || !transcript.subagents.is_empty());

        Ok(transcripts)
    }

    /// Its transcripts, oldest first, the one that it's writing last. An earlier one that's gone
    /// is left out, unless transcripts of its subagents are still there.
    pub fn transcripts(&self, projects: &Listing) -> Result<Vec<Transcript>, SessionError> {
        self.current_transcript(projects)?;

        Ok(self.remains(projects)?)
    }
}

/// The session with this ID that the record here describes, or `None` if there's no file.
fn read(place: &Place, session: &Id) -> Result<Option<Session>, SessionError> {
    let parse = |json: Vec<u8>| {
        Session::parse(session, place.path(), &json).map_err(|fault| SessionError::BrokenRecord {
            path: place.path().to_path_buf(),
            fault,
        })
    };

    place.read()?.map(parse).transpose()
}

/// Whether the text of a record names this transcript.
fn names(json: &[u8], transcript: &Id) -> bool {
    let transcript = transcript.as_str().as_bytes();

    json.windows(transcript.len())
        .any(|window| window == transcript)
}

/// The ID of the session that the file here describes, if it's a record that could have this
/// transcript. The app has other files beside them, which have no `sessionId`.
fn candidate(place: &Place, transcript: &Id) -> Result<Option<Id>, Unreadable> {
    let name = place
        .name()
        .to_str()
        .and_then(|name| name.strip_suffix(".json"));
    let session = name.and_then(|name| Id::parse(name).ok());

    let could_have = |json: Vec<u8>| {
        let is_record =
            || Object::parse(&json).is_some_and(|object| object.get("sessionId").is_some());

        // One that was cut short can have lost the ID.
        Value::parse(&json).is_none() || (names(&json, transcript) && is_record())
    };

    Ok(match session {
        Some(session) => place.read()?.is_some_and(could_have).then_some(session),
        None => None,
    })
}

/// The ID of the session that has this transcript by its record here, if it's one.
fn session_with(place: &Place, transcript: &Id) -> Result<Option<Id>, SessionError> {
    let session = candidate(place, transcript)?
        .map(|session| read(place, &session))
        .transpose()?
        .flatten();

    Ok(session
        .filter(|session| session.transcript_ids().contains(&transcript))
        .map(|session| session.id))
}

/// What was where the records are when they were listed, which answers for any number of sessions.
/// What a record says is read only when it's asked for. Make a new one for each look.
#[derive(Clone, Debug)]
pub struct RecordListing {
    records: Records,

    /// The files by name, each time by path. A directory that can't be read could hold any record,
    /// so that's an error for every session.
    files: Result<BTreeMap<OsString, Vec<Place>>, Unreadable>,
}

impl RecordListing {
    fn files(&self) -> Result<&BTreeMap<OsString, Vec<Place>>, Unreadable> {
        self.files.as_ref().map_err(Clone::clone)
    }

    /// The session with this ID as each of its records has it, sorted by path.
    pub fn all(&self, session: &Id) -> Result<Vec<Session>, SessionError> {
        let file = format!("{session}.json");

        // By the names that the directory has, as some systems open a file by its name in other
        // letter case, and then the session's marks wouldn't be found.
        self.files()?
            .get(OsStr::new(&file))
            .into_iter()
            .flatten()
            .filter_map(|place| read(place, session).transpose())
            .collect()
    }

    /// The session with this ID, by its record, or the one last active if it has several, or
    /// else the first of those by path. Any record could be the one last active, so there's none
    /// while one of them, or a directory that could hold one, can't be read.
    pub fn find(&self, session: &Id) -> Result<Session, SessionError> {
        // The last of equals is the greatest, so the first by path has to come last.
        self.all(session)?
            .into_iter()
            .rev()
            .max_by_key(|session| session.last_active)
            .ok_or_else(|| SessionError::NoRecord {
                id: session.clone(),
                records: self.records.clone(),
            })
    }

    /// The ID of the one session that has this transcript, by any of its records.
    fn find_by_transcript(&self, transcript: &Id) -> Result<Option<Id>, SessionError> {
        let mut files: Vec<&Place> = self.files()?.values().flatten().collect();

        // If several can't be read, the first by path is the one that's named.
        files.sort_by_key(|place| place.path());

        let sessions: Result<BTreeSet<Id>, SessionError> = files
            .into_iter()
            .filter_map(|place| session_with(place, transcript).transpose())
            .collect();
        let mut sessions = sessions?;

        let first = sessions.pop_first();

        match &first {
            Some(first) if !sessions.is_empty() => {
                let sessions: Vec<&str> = std::iter::once(first)
                    .chain(&sessions)
                    .map(Id::as_str)
                    .collect();

                Err(SessionError::Several {
                    id: transcript.clone(),
                    sessions: sessions.join(", "),
                })
            }
            _ => Ok(first),
        }
    }

    /// The IDs of the transcripts that any of the session's records names.
    pub fn transcript_ids(&self, session: &Id) -> Result<BTreeSet<Id>, SessionError> {
        Ok(self
            .all(session)?
            .iter()
            .flat_map(Session::transcript_ids)
            .cloned()
            .collect())
    }

    /// Whether some session has this transcript, or a record that can't be made out names it.
    pub fn have_transcript(&self, transcript: &Id) -> Result<bool, Unreadable> {
        let is_named =
            |place: &Place| matches!(place.read(), Ok(Some(json)) if names(&json, transcript));

        Ok(self
            .files()?
            .values()
            .flatten()
            .any(|place| match session_with(place, transcript) {
                Ok(session) => session.is_some(),
                Err(_) => is_named(place),
            }))
    }

    /// The session that a person or a program means by this ID: the app's for it, or else one of
    /// its transcripts'. Only the app's is in its marks.
    pub fn identify(&self, id: &Id) -> Result<Session, SessionError> {
        match self.find(id) {
            Err(missing @ SessionError::NoRecord { .. }) => self
                .find_by_transcript(id)?
                .map_or(Err(missing), |session| self.find(&session)),
            found => found,
        }
    }
}

impl Records {
    /// Lists what's where records are. Not all of it is one.
    pub fn list(&self) -> RecordListing {
        let files = self.files().map(|files| {
            let mut by_name: BTreeMap<OsString, Vec<Place>> = BTreeMap::new();

            for place in files {
                let name = place.name().to_os_string();

                by_name.entry(name).or_default().push(place);
            }

            by_name
        });

        RecordListing {
            records: self.clone(),
            files,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::projects::Projects;
    use crate::testing;

    fn id(text: &str) -> Id {
        Id::parse(text).unwrap()
    }

    /// A record of `local_1` in the account's directory `account` of a directory of records.
    fn record(records: &Path, account: &str, fields: &str) -> PathBuf {
        testing::write(
            &records.join(account).join("workspace/local_1.json"),
            &format!(r#"{{"sessionId": "local_1", {fields}}}"#),
        )
    }

    /// What `local_1`'s record, with this JSON, says.
    fn parse(json: &str) -> Result<Session, &'static str> {
        Session::parse(&id("local_1"), Path::new("local_1.json"), json.as_bytes())
    }

    fn session(current: &str, prior: &[&str]) -> Session {
        Session {
            id: id("local_1"),
            current: Some(id(current)),
            prior: prior.iter().map(|text| id(text)).collect(),
            last_active: 0,
            record: "local_1.json".into(),
        }
    }

    /// Where records are on a system, with these variables set.
    fn place(system: System, variable: fn(&str) -> Option<std::ffi::OsString>) -> String {
        let home = Some("/home/ada".into());
        let environment = Environment {
            system,
            home,
            variable,
        };

        Records::of(&environment).unwrap().to_string()
    }

    /// Which session `records` has for this ID, or why it has none.
    fn identify(records: &Path, text: &str) -> Result<String, SessionError> {
        Records::Directory(records.to_path_buf())
            .list()
            .identify(&id(text))
            .map(|session| session.id.to_string())
    }

    /// Writes the file `name` beside the records of the account `a`.
    fn write_beside(records: &Path, name: &str, text: &str) -> PathBuf {
        testing::write(&records.join("a/workspace").join(name), text)
    }

    #[test]
    fn of_follows_each_systems_conventions() {
        assert_eq!(
            place(System::MacOs, |_| Some("/srv/ignored".into())),
            "/home/ada/Library/Application Support/Claude*/claude-code-sessions"
        );
        assert_eq!(
            place(System::Other, |_| None),
            "/home/ada/.config/Claude*/claude-code-sessions"
        );
        assert_eq!(
            place(System::Other, |name| {
                (name == "XDG_CONFIG_HOME").then(|| "/srv/config".into())
            }),
            "/srv/config/Claude*/claude-code-sessions"
        );
        assert_eq!(
            place(System::Windows, |_| None),
            "/home/ada/AppData/Roaming/Claude*/claude-code-sessions"
        );
        assert_eq!(
            place(System::Windows, |name| (name == "APPDATA")
                .then(|| "/srv/roaming".into())),
            "/srv/roaming/Claude*/claude-code-sessions"
        );
    }

    #[test]
    fn parse_reads_the_fields_it_needs() {
        let json = r#"{
            "sessionId": "local_1",
            "cliSessionId": "c3",
            "priorCliSessionIds": ["a1", "b2"],
            "lastActivityAt": 1796126400000,
            "title": 7
        }"#;

        assert_eq!(
            parse(json).unwrap(),
            Session {
                last_active: 1_796_126_400_000,
                record: "local_1.json".into(),
                ..session("c3", &["a1", "b2"])
            }
        );
    }

    #[test]
    fn parse_takes_null_as_missing() {
        let bare = parse(r#"{"sessionId": "local_1"}"#).unwrap();
        let nulls = parse(
            r#"{"sessionId": "local_1", "cliSessionId": null, "priorCliSessionIds": null, "lastActivityAt": null}"#,
        );

        assert_eq!(bare.current, None);
        assert!(bare.transcript_ids().is_empty());
        assert_eq!(nulls.unwrap(), bare);
    }

    #[test]
    fn parse_refuses_what_it_cant_be_sure_of() {
        let broken = [
            "",
            "[]",
            r#"{"sessionId": "local_1""#,
            "{}",
            r#"{"sessionId": 1}"#,
            r#"{"sessionId": "local_1", "cliSessionId": "../a1"}"#,
            r#"{"sessionId": "local_1", "cliSessionId": ["a1"]}"#,
            r#"{"sessionId": "local_1", "priorCliSessionIds": "a1"}"#,
            r#"{"sessionId": "local_1", "priorCliSessionIds": ["a1", null]}"#,
            r#"{"sessionId": "local_1", "priorCliSessionIds": ["a1", "*"]}"#,
            r#"{"sessionId": "local_1", "lastActivityAt": "soon"}"#,
        ];

        for json in broken {
            assert!(parse(json).is_err(), "{json}");
        }
    }

    #[test]
    fn find_takes_the_record_last_active_or_the_first_by_path() {
        let tree = tempfile::tempdir().unwrap();
        let records = Records::Directory(tree.path().to_path_buf());
        let current = || {
            records
                .list()
                .find(&id("local_1"))
                .unwrap()
                .current
                .unwrap()
        };
        let at_5 = |current| format!(r#""cliSessionId": "{current}", "lastActivityAt": 5"#);

        record(tree.path(), "b", r#""cliSessionId": "b2""#);
        assert_eq!(current(), id("b2"));

        record(tree.path(), "c", &at_5("c3"));
        assert_eq!(current(), id("c3"));

        record(tree.path(), "a", &at_5("a1"));
        assert_eq!(current(), id("a1"));
    }

    #[test]
    fn find_looks_in_every_profile() {
        let tree = tempfile::tempdir().unwrap();
        let records = Records::Profiles(tree.path().to_path_buf());
        testing::write(&tree.path().join("Claude.log"), "");
        std::fs::create_dir(tree.path().join("Claude-empty")).unwrap();

        record(
            &tree.path().join("Claude/claude-code-sessions"),
            "a",
            r#""cliSessionId": "a1""#,
        );
        record(
            &tree.path().join("Claude-work/claude-code-sessions"),
            "a",
            r#""cliSessionId": "b2", "lastActivityAt": 5"#,
        );
        record(
            &tree.path().join("Other/claude-code-sessions"),
            "a",
            r#""cliSessionId": "c3", "lastActivityAt": 9"#,
        );

        let found = records.list().find(&id("local_1")).unwrap();
        assert_eq!(found.current, Some(id("b2")));
    }

    #[test]
    fn find_says_when_the_session_isnt_here() {
        let tree = tempfile::tempdir().unwrap();
        record(tree.path(), "a", r#""cliSessionId": "a1""#);
        testing::write(&tree.path().join("b/workspace/notes.txt"), "");
        testing::write(&tree.path().join("notes.txt"), "");

        let missing = Records::Directory(tree.path().to_path_buf())
            .list()
            .find(&id("local_2"))
            .unwrap_err();
        let nowhere = Records::Profiles(tree.path().join("gone"))
            .list()
            .find(&id("local_1"));

        assert_eq!(
            missing.to_string(),
            format!("no session record for local_2 in {}", tree.path().display())
        );
        assert!(matches!(nowhere, Err(SessionError::NoRecord { .. })));
    }

    #[test]
    fn identify_takes_the_apps_id_or_that_of_any_transcript() {
        let tree = tempfile::tempdir().unwrap();
        record(
            tree.path(),
            "a",
            r#""cliSessionId": "c3", "priorCliSessionIds": ["a1", "b2"]"#,
        );

        for text in ["local_1", "a1", "b2", "c3"] {
            assert_eq!(identify(tree.path(), text).unwrap(), "local_1", "{text}");
        }

        // Neither is one, though the record has the text.
        for text in ["local_2", "c", "sessionId"] {
            assert!(
                matches!(
                    identify(tree.path(), text),
                    Err(SessionError::NoRecord { id, .. }) if id.as_str() == text
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn identify_takes_the_apps_id_first() {
        let tree = tempfile::tempdir().unwrap();
        record(tree.path(), "a", r#""cliSessionId": "local_2""#);
        write_beside(
            tree.path(),
            "local_2.json",
            r#"{"sessionId": "local_2", "cliSessionId": "b2"}"#,
        );

        assert_eq!(identify(tree.path(), "local_2").unwrap(), "local_2");
    }

    /// One that was held must not be taken for one that wasn't.
    #[test]
    fn identify_refuses_a_transcript_of_several_sessions() {
        let tree = tempfile::tempdir().unwrap();
        record(tree.path(), "a", r#""cliSessionId": "a1""#);

        // Several records of the same one are fine.
        record(tree.path(), "b", r#""cliSessionId": "a1""#);

        assert_eq!(identify(tree.path(), "a1").unwrap(), "local_1");

        write_beside(
            tree.path(),
            "local_2.json",
            r#"{"sessionId": "local_2", "cliSessionId": "b2", "priorCliSessionIds": ["a1"]}"#,
        );

        assert_eq!(
            identify(tree.path(), "a1").unwrap_err().to_string(),
            "a1 is a transcript of several sessions, so say which one: local_1, local_2"
        );
        assert_eq!(identify(tree.path(), "b2").unwrap(), "local_2");
    }

    /// The transcript can have been added in the record that was active last, or before that.
    #[test]
    fn identify_gives_the_record_last_active_whichever_has_the_transcript() {
        let tree = tempfile::tempdir().unwrap();
        record(tree.path(), "a", r#""cliSessionId": "a1""#);
        record(
            tree.path(),
            "b",
            r#""cliSessionId": "b2", "lastActivityAt": 5"#,
        );

        let found = Records::Directory(tree.path().to_path_buf())
            .list()
            .identify(&id("a1"))
            .unwrap();

        assert_eq!(found.current, Some(id("b2")));
    }

    #[test]
    fn identify_looks_only_at_records() {
        let tree = tempfile::tempdir().unwrap();
        record(tree.path(), "a", r#""cliSessionId": "a1""#);

        // The app keeps other files in the same place.
        write_beside(tree.path(), "scheduled.json", r#"{"runs": ["a1"]}"#);
        write_beside(tree.path(), "pinned.json", r#"["a1"]"#);
        write_beside(tree.path(), "archived.idx", "a1");

        assert_eq!(identify(tree.path(), "a1").unwrap(), "local_1");

        // A broken one may be of another session that has the transcript too, also if that's just
        // what it has lost.
        for broken in [
            r#"{"sessionId": "local_2", "cliSessionId": "a1"#,
            r#"{"sessionId": "#,
            "",
        ] {
            let path = write_beside(tree.path(), "local_2.json", broken);

            assert!(
                matches!(
                    identify(tree.path(), "a1"),
                    Err(SessionError::BrokenRecord { path: of, .. }) if of == path
                ),
                "{broken}"
            );
        }

        // By the app's own ID, its record is all that's needed.
        assert_eq!(identify(tree.path(), "local_1").unwrap(), "local_1");
    }

    #[test]
    fn identify_names_the_first_of_several_broken_records_by_path() {
        let tree = tempfile::tempdir().unwrap();
        record(tree.path(), "b", r#""cliSessionId": "#);
        let first = write_beside(tree.path(), "local_9.json", "");

        assert!(matches!(
            identify(tree.path(), "a1"),
            Err(SessionError::BrokenRecord { path, .. }) if path == first
        ));
    }

    #[test]
    fn find_takes_no_id_in_other_letter_case() {
        let tree = tempfile::tempdir().unwrap();
        testing::write(
            &tree.path().join("a/b/local_1.json"),
            r#"{"sessionId": "local_1", "cliSessionId": "a1"}"#,
        );
        let records = Records::Directory(tree.path().to_path_buf());

        assert!(records.list().find(&id("local_1")).is_ok());

        // Some systems would open the file by this name too.
        assert!(matches!(
            records.list().find(&id("LOCAL_1")),
            Err(SessionError::NoRecord { .. })
        ));
    }

    #[test]
    fn find_fails_on_a_broken_record_even_beside_another() {
        let tree = tempfile::tempdir().unwrap();
        let broken = record(tree.path(), "a", r#""cliSessionId": "#);
        record(tree.path(), "b", r#""cliSessionId": "b2""#);

        let failed = Records::Directory(tree.path().to_path_buf())
            .list()
            .find(&id("local_1"))
            .unwrap_err();

        assert_eq!(
            failed.to_string(),
            format!(
                "{} isn't a session record: it isn't a JSON object",
                broken.display()
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn find_fails_while_anything_that_could_hold_a_record_cant_be_read() {
        let tree = tempfile::tempdir().unwrap();
        let profiles = Records::Profiles(tree.path().to_path_buf());
        record(
            &tree.path().join("Claude/claude-code-sessions"),
            "a",
            r#""cliSessionId": "a1""#,
        );

        let hidden = record(
            &tree.path().join("Claude-work/claude-code-sessions"),
            "a",
            r#""cliSessionId": "b2""#,
        );

        // The record, and each directory from its own up to the one the profiles are in.
        for path in hidden.ancestors().take(6) {
            if let Some(_locked) = testing::Locked::new(path) {
                assert!(
                    matches!(
                        profiles.list().find(&id("local_1")),
                        Err(SessionError::Unreadable(_))
                    ),
                    "{}",
                    path.display()
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn find_fails_on_a_link_to_nowhere() {
        let tree = tempfile::tempdir().unwrap();
        let records = Records::Directory(tree.path().join("records"));
        let unmounted = tree.path().join("unmounted");
        let kept = record(&tree.path().join("records"), "a", r#""cliSessionId": "a1""#);

        for link in [
            tree.path().join("records/b"),
            tree.path().join("records/a/other"),
            kept.parent().unwrap().join("local_2.json"),
        ] {
            std::os::unix::fs::symlink(&unmounted, &link).unwrap();
            let found = records.list().find(&id("local_2"));

            assert!(
                matches!(found, Err(SessionError::Unreadable(_))),
                "{}",
                link.display()
            );
            std::fs::remove_file(&link).unwrap();
        }
    }

    #[test]
    fn transcript_ids_go_by_the_record_alone() {
        assert_eq!(
            session("c3", &["a1", "b2"]).transcript_ids(),
            [&id("a1"), &id("b2"), &id("c3")]
        );
    }

    #[test]
    fn transcripts_leave_out_earlier_ones_that_are_gone() {
        let tree = tempfile::tempdir().unwrap();
        let first = testing::write(&tree.path().join("b/a1.jsonl"), "");
        let current = testing::write(&tree.path().join("a/c3.jsonl"), "");
        let subagent = testing::write(&tree.path().join("a/b3/subagents/agent-a9.jsonl"), "");

        let listing = Projects(tree.path().to_path_buf()).list().unwrap();

        let transcripts = session("c3", &["a1", "b2", "b3"])
            .transcripts(&listing)
            .unwrap();

        let transcript = |id, path, subagents| Transcript {
            id,
            path,
            subagents,
        };

        assert_eq!(
            transcripts,
            [
                transcript(id("a1"), Some(first), Vec::new()),
                transcript(id("b3"), None, vec![subagent]),
                transcript(id("c3"), Some(current), Vec::new()),
            ]
        );
    }

    #[test]
    fn transcripts_need_the_current_one() {
        let tree = tempfile::tempdir().unwrap();
        testing::write(&tree.path().join("a/a1.jsonl"), "");
        let listing = Projects(tree.path().to_path_buf()).list().unwrap();

        let gone = session("c3", &["a1"]);
        let without_current = |prior| Session {
            current: None,
            ..session("c3", prior)
        };

        assert_eq!(
            gone.transcripts(&listing).unwrap_err().to_string(),
            "no transcript c3"
        );
        assert_eq!(
            without_current(&[])
                .transcripts(&listing)
                .unwrap_err()
                .to_string(),
            "session local_1 has no transcript yet"
        );
        assert_eq!(
            without_current(&["a1"])
                .transcripts(&listing)
                .unwrap_err()
                .to_string(),
            "session local_1 has no current transcript, only earlier ones"
        );
    }

    #[cfg(unix)]
    #[test]
    fn current_transcript_doesnt_need_the_earlier_ones() {
        let tree = tempfile::tempdir().unwrap();
        let current = testing::write(&tree.path().join("a/c3.jsonl"), "");

        // A link to what isn't there may not be a transcript that's gone.
        std::os::unix::fs::symlink(tree.path().join("nowhere"), tree.path().join("a/a1.jsonl"))
            .unwrap();

        let listing = Projects(tree.path().to_path_buf()).list().unwrap();
        let session = session("c3", &["a1"]);

        assert_eq!(
            session.current_transcript(&listing).unwrap().path,
            Some(current)
        );
        assert!(matches!(
            session.transcripts(&listing),
            Err(SessionError::Unreadable(_))
        ));
    }
}
