//! Since when marked sessions are held, as it's set on this machine and recorded in the store.

use std::sync::Arc;

use chrono::DateTime;
use chrono::Utc;

use crate::environment::Environment;
use crate::environment::NoHome;
use crate::files::Place;
use crate::files::Unreadable;
use crate::log::AllLogs;
use crate::log::LinePlace;
use crate::log::Log;
use crate::log::UnreadableLog;
use crate::name::Slug;
use crate::name::Subject;
use crate::record::Kind;
use crate::record::Record;
use crate::record::Text;
use crate::time;
use crate::time::Moment;

/// The variable that says since when.
const VARIABLE: &str = "SUPERCOMPACTOR_ENFORCE_FLAGS_FROM";

/// The file that does without the variable, in the user's directory of settings.
const FILE: &str = "supercompactor/enforce-flags-from";

/// Why there's no telling since when marked sessions are held, so that every mark holds.
#[derive(Debug, thiserror::Error)]
pub enum Unsure {
    #[error(transparent)]
    NoHome(#[from] NoHome),

    #[error(transparent)]
    Unreadable(#[from] Unreadable),

    /// What `place` holds isn't a time. An empty file isn't one either, as it was meant to
    /// hold one.
    #[error("{place} isn't a time: {text:?}")]
    NotATime { place: String, text: String },

    /// What can't be read of a log could say an earlier time.
    #[error(transparent)]
    Log(#[from] Arc<UnreadableLog>),

    /// A record of it can't be read, such as a newer version's.
    #[error("{0} says since when, but not in a way that can be read")]
    Record(LinePlace),
}

impl Unsure {
    /// Why this log could say an earlier time than what can be read of it, if it could.
    fn of(log: &Log) -> Option<Self> {
        let of_record = || log.unknown_switch_on().cloned().map(Self::Record);

        log.whole().err().map(Self::Log).or_else(of_record)
    }
}

/// Since when marked sessions are held, as it's set on this machine, or `None` if it isn't.
pub type Setting = Result<Option<DateTime<Utc>>, Arc<Unsure>>;

/// Since when marked sessions are held.
#[derive(Clone, Debug)]
pub struct Holding {
    /// The earliest time that's known, if there's one.
    since: Option<DateTime<Utc>>,

    /// Why it could be earlier, if it could.
    doubt: Option<Arc<Unsure>>,
}

impl Holding {
    /// That they never are.
    pub const NEVER: Self = Self {
        since: None,
        doubt: None,
    };

    /// Since when they are in a store with these logs, on a machine with this setting. That's the
    /// earliest time that any of them says, whatever its subject. Otherwise, a new subject's
    /// stopped session wouldn't be held on a machine without the setting.
    pub fn in_store(setting: &Setting, logs: &AllLogs) -> Self {
        let set = setting.as_ref().ok().copied().flatten();
        let recorded = logs.iter().filter_map(Log::switched_on);
        let of_logs = || logs.iter().find_map(Unsure::of).map(Arc::new);

        Self {
            since: recorded.chain(set).min(),
            doubt: setting.as_ref().err().cloned().or_else(of_logs),
        }
    }

    /// Since when they are on a machine with this setting, without a store. There's no telling
    /// then what a person decided, so if they are, that goes for every stop.
    pub fn without_store(setting: &Setting) -> Self {
        Self {
            since: match setting {
                Ok(None) => None,
                _ => Some(DateTime::<Utc>::MIN_UTC),
            },
            doubt: None,
        }
    }

    /// The earliest time that's known, if there's one.
    pub fn since(&self) -> Option<DateTime<Utc>> {
        self.since
    }

    /// Why they could be held from an earlier time on, if they could. Every mark holds then.
    pub fn doubt(&self) -> Option<&Arc<Unsure>> {
        self.doubt.as_ref()
    }
}

/// Reads the setting.
fn read(environment: &Environment) -> Result<Option<DateTime<Utc>>, Unsure> {
    let variable = (environment.variable)(VARIABLE)
        .filter(|value| !value.is_empty())
        .map(|value| (VARIABLE.to_owned(), value.to_string_lossy().into_owned()));

    let set = match variable {
        Some(variable) => Some(variable),
        None => {
            let file = Place::new(&environment.settings()?.join(FILE));
            let text = file.read()?;

            text.map(|text| {
                let text = String::from_utf8_lossy(&text).into_owned();

                (file.path().display().to_string(), text)
            })
        }
    };

    set.map(|(place, text)| {
        let text = text.trim();

        time::parse_as_utc(text).ok_or_else(|| Unsure::NotATime {
            place,
            text: text.to_owned(),
        })
    })
    .transpose()
}

/// Since when marked sessions are held, as it's set on this machine.
pub fn setting(environment: &Environment) -> Setting {
    read(environment).map_err(Arc::new)
}

/// The record that marked sessions are held since `switched_on`.
pub fn to_record(subject: &Subject, switched_on: Moment, audience: &Text, now: Moment) -> Record {
    let kind = Kind::Holding {
        enforce_from: switched_on,
    };
    let text = |text: &str| Text::parse(text).unwrap_or_else(Text::unknown);

    Record::new(
        subject,
        kind,
        Slug::HOLDING,
        text("Holding flagged sessions"),
        text(&format!("Flagged sessions are held from {switched_on} on.")),
        audience,
        now,
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;
    use std::path::PathBuf;

    use super::*;
    use crate::environment::System;
    use crate::log::OfBranch;
    use crate::testing;

    /// The surroundings of a program with this home directory and these variables.
    fn environment(home: &Path, variable: fn(&str) -> Option<OsString>) -> Environment {
        Environment {
            system: System::MacOs,
            home: Some(home.to_path_buf()),
            variable,
        }
    }

    /// The setting's file in this home directory.
    fn file(home: &Path) -> PathBuf {
        home.join(".config/supercompactor/enforce-flags-from")
    }

    /// The setting with this home directory and no variable.
    fn from_file(home: &Path) -> Setting {
        setting(&environment(home, |_| None))
    }

    fn noon() -> DateTime<Utc> {
        time::parse("2026-12-01T12:00:00Z").unwrap()
    }

    #[test]
    fn setting_takes_the_variable_before_the_file() {
        let home = tempfile::tempdir().unwrap();

        assert_eq!(from_file(home.path()).unwrap(), None);

        testing::write(&file(home.path()), " 2026-12-01T13:00:00+01:00\n");

        let without = from_file(home.path()).unwrap();
        let with = setting(&environment(home.path(), |name| {
            (name == "SUPERCOMPACTOR_ENFORCE_FLAGS_FROM").then(|| "2026-12-02".into())
        }));
        let with_empty = setting(&environment(home.path(), |_| Some(OsString::new())));

        assert_eq!(without, Some(noon()));
        assert_eq!(with.unwrap(), time::parse("2026-12-02T00:00:00Z"));
        assert_eq!(with_empty.unwrap(), Some(noon()));
    }

    #[test]
    fn setting_is_unsure_of_what_isnt_a_time() {
        let home = tempfile::tempdir().unwrap();
        let spaces = setting(&environment(home.path(), |_| Some("  ".into())));

        assert_eq!(
            spaces.unwrap_err().to_string(),
            r#"SUPERCOMPACTOR_ENFORCE_FLAGS_FROM isn't a time: """#
        );

        for text in ["", "\n", "soon", "2026-12-01T25:00"] {
            let file = testing::write(&file(home.path()), text);

            assert_eq!(
                from_file(home.path()).unwrap_err().to_string(),
                format!("{} isn't a time: {:?}", file.display(), text.trim())
            );
        }
    }

    #[test]
    fn setting_is_unsure_without_a_home_directory() {
        let environment = Environment {
            system: System::Other,
            home: None,
            variable: |_| None,
        };

        assert!(matches!(read(&environment), Err(Unsure::NoHome(_))));
    }

    #[cfg(unix)]
    #[test]
    fn setting_is_unsure_of_a_file_that_cant_be_read() {
        let home = tempfile::tempdir().unwrap();
        let file = testing::write(&file(home.path()), "2026-12-01T12:00:00Z");

        for path in [file.as_path(), file.parent().unwrap()] {
            if let Some(_locked) = testing::Locked::new(path) {
                let doubt = from_file(home.path()).unwrap_err();

                assert!(matches!(*doubt, Unsure::Unreadable(_)));
            }
        }
    }

    /// The logs of a store, whatever their subjects are called.
    fn all(logs: Vec<Log>) -> AllLogs {
        let subject = |index: usize| Subject::parse(&format!("s{index}")).unwrap();

        AllLogs::new(
            logs.into_iter()
                .enumerate()
                .map(|(index, log)| (subject(index), log))
                .collect(),
        )
    }

    /// The log with these lines, or one that can't be read in full.
    fn log(lines: Option<&[String]>) -> Log {
        Log::new(vec![OfBranch {
            name: "alpha/log.jsonl on main".into(),
            contents: lines
                .map(|lines| lines.join("\n").into_bytes())
                .ok_or_else(|| UnreadableLog::Branch("gone".to_owned())),
        }])
    }

    /// A record that marked sessions are held since noon on this day.
    fn switch_on(day: &str) -> String {
        format!(
            concat!(
                r#"{{"time":"2026-12-31T12:00:00Z","subject":"alpha","type":"holding""#,
                r#","topic":"holding","title":"On","text":"On.","audience":"team""#,
                r#","enforce_from":"{}"}}"#
            ),
            day
        )
    }

    #[test]
    fn in_store_goes_by_the_earliest_time_of_any_log_and_the_setting() {
        let time = |day: u32| format!("2026-12-{day:02}T12:00:00Z");
        let log = |days: &[u32]| {
            let lines: Vec<String> = days.iter().map(|day| switch_on(&time(*day))).collect();

            log(Some(&lines))
        };

        for (set, logs, expected) in [
            (None, vec![], None),
            (None, vec![log(&[])], None),
            (Some(4), vec![log(&[])], Some(4)),
            (None, vec![log(&[]), log(&[5, 3])], Some(3)),
            (Some(4), vec![log(&[3]), log(&[5])], Some(3)),
            (Some(2), vec![log(&[3]), log(&[5])], Some(2)),
        ] {
            let parse = |day: Option<u32>| day.and_then(|day| time::parse(&time(day)));
            let logs = all(logs);
            let holding = Holding::in_store(&Ok(parse(set)), &logs);

            assert_eq!(holding.since(), parse(expected), "{set:?}, {logs:?}");
            assert!(holding.doubt().is_none());
        }
    }

    #[test]
    fn in_store_is_in_doubt_if_any_log_or_the_setting_could_say_an_earlier_time() {
        let day = "2026-12-03T12:00:00Z";
        let known = || log(Some(&[switch_on(day)]));

        for (setting, logs, why) in [
            (Ok(None), vec![known(), log(None)], "gone"),
            (Err(Arc::new(NoHome.into())), vec![known()], "home"),
            // A newer version's record.
            (
                Ok(None),
                vec![known(), log(Some(&[switch_on("soon")]))],
                "line 1 of alpha/log.jsonl on main",
            ),
        ] {
            let holding = Holding::in_store(&setting, &all(logs));
            let doubt = holding.doubt().unwrap().to_string();

            // What's known still has to be recorded.
            assert_eq!(holding.since(), time::parse(day));
            assert!(doubt.contains(why), "{doubt}");
        }
    }

    #[test]
    fn to_record_gives_one_that_can_be_read_back() {
        let moment = |text| Moment::parse(text).unwrap();
        let [now, since] = ["2026-12-03T00:00:00Z", "2026-12-01T00:00:00Z"].map(moment);
        let subject = Subject::parse("alpha").unwrap();
        let record = to_record(&subject, since, &Text::parse("team").unwrap(), now);
        let read = Record::read_stored(record.to_json().as_str().as_bytes()).unwrap();

        assert_eq!(read, record);
        assert_eq!(
            read.kind,
            Kind::Holding {
                enforce_from: since
            }
        );
        assert_eq!(read.topic.as_str(), "holding");
        assert!(read.text.as_str().contains("2026-12-01T00:00:00Z"));
    }
}
