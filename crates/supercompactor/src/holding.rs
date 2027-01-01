//! Since when marked sessions are held: as it's set on this machine, and for each subject.

use chrono::DateTime;
use chrono::Utc;

use crate::environment::Environment;
use crate::environment::NoHome;
use crate::files::Place;
use crate::files::Unreadable;
use crate::marks::History;
use crate::marks::Marks;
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
}

/// Since when marked sessions are held, as it's set on this machine, or `None` if it isn't.
pub fn setting(environment: &Environment) -> Result<Option<DateTime<Utc>>, Unsure> {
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

/// Whether a session is held.
#[derive(Clone, Copy, Debug)]
pub enum Verdict<'a> {
    Free,
    Held,

    /// It's held only because of this. Once the setting is right again, it may turn out that
    /// it never was, so nothing that can't be made up for may come of it.
    Unsure(&'a Unsure),
}

/// Since when a subject's marked sessions are held. Its log says so for every machine, and the
/// setting for this one.
pub struct Switch {
    recorded: Option<DateTime<Utc>>,
    setting: Result<Option<DateTime<Utc>>, Unsure>,
}

impl Switch {
    /// The switch for the subject that `marks` is of, with this machine's `setting`.
    pub fn new(marks: &Marks, setting: Result<Option<DateTime<Utc>>, Unsure>) -> Self {
        Self {
            recorded: marks.switched_on,
            setting,
        }
    }

    /// The earlier of the two times, or `None` while holding is off. If the setting leaves it
    /// unsure, that's before every stop.
    pub fn time(&self) -> Option<DateTime<Utc>> {
        let set = match &self.setting {
            Ok(set) => *set,
            Err(_) => Some(DateTime::<Utc>::MIN_UTC),
        };

        self.recorded.into_iter().chain(set).min()
    }

    /// Whether a mark with this history holds its session.
    pub fn judge(&self, history: &History) -> Verdict<'_> {
        match &self.setting {
            _ if history.is_held(self.recorded) => Verdict::Held,
            Err(unsure) if history.is_held(self.time()) => Verdict::Unsure(unsure),
            Ok(_) if history.is_held(self.time()) => Verdict::Held,
            _ => Verdict::Free,
        }
    }

    /// The time to record for the subject, so that every machine holds its sessions: the
    /// setting's, if the log doesn't have one as early.
    pub fn news(&self) -> Option<Moment> {
        let set = self.setting.as_ref().ok().copied().flatten()?;
        let is_news = self.recorded.is_none_or(|recorded| set < recorded);

        Moment::new(set).filter(|_| is_news)
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;
    use std::path::PathBuf;

    use super::*;
    use crate::environment::System;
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
    fn from_file(home: &Path) -> Result<Option<DateTime<Utc>>, Unsure> {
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

        assert!(matches!(setting(&environment), Err(Unsure::NoHome(_))));
    }

    #[cfg(unix)]
    #[test]
    fn setting_is_unsure_of_a_file_that_cant_be_read() {
        let home = tempfile::tempdir().unwrap();
        let file = testing::write(&file(home.path()), "2026-12-01T12:00:00Z");

        for path in [file.as_path(), file.parent().unwrap()] {
            if let Some(_locked) = testing::Locked::new(path) {
                assert!(matches!(from_file(home.path()), Err(Unsure::Unreadable(_))));
            }
        }
    }

    /// The marks of a log in which holding was switched on at `recorded`, if it was, and a
    /// reply stopped at noon.
    fn marks(recorded: Option<&str>) -> Marks {
        let common = concat!(
            r#""time":"2026-12-01T13:00:00Z","subject":"alpha","topic":"stops","title":"Stops""#,
            r#","text":"A stop.","audience":"team""#,
        );

        let stop = format!(
            concat!(
                r#"{{{},"type":"contaminated","session":"local_1","reason":"refusal""#,
                r#","state":"contaminated","evidence":[{{"message":"m-1""#,
                r#","time":"2026-12-01T12:00:00Z","transcript":"t-1"}}]}}"#,
            ),
            common
        );

        let switched_on = recorded
            .map(|time| format!(r#"{{{common},"type":"holding","enforce_from":"{time}"}}"#));

        let lines = switched_on.iter().chain([&stop]);

        Marks::read(lines.map(|line| line.as_bytes())).unwrap()
    }

    /// The verdict on the stop at noon, by the names of `Verdict`, and the time to record.
    fn judge(
        recorded: Option<&str>,
        setting: Result<Option<&str>, Unsure>,
    ) -> (&'static str, Option<String>) {
        let marks = marks(recorded);
        let setting = setting.map(|time| time.and_then(time::parse));
        let switch = Switch::new(&marks, setting);
        let history = marks.histories.values().next().unwrap();

        let verdict = match switch.judge(history) {
            Verdict::Free => "free",
            Verdict::Held => "held",
            Verdict::Unsure(_) => "unsure",
        };

        (verdict, switch.news().map(|time| time.to_string()))
    }

    #[test]
    fn judge_goes_by_the_earlier_switch_on() {
        let before = "2026-12-01T11:00:00Z";
        let after = "2026-12-01T12:30:00Z";

        assert_eq!(judge(None, Ok(None)), ("free", None));
        assert_eq!(judge(Some(after), Ok(None)), ("free", None));
        assert_eq!(judge(Some(before), Ok(None)), ("held", None));
        assert_eq!(judge(Some(before), Ok(Some(after))), ("held", None));
        assert_eq!(
            judge(Some(after), Ok(Some(before))),
            ("held", Some(before.to_owned()))
        );
        assert_eq!(
            judge(None, Ok(Some(after))),
            ("free", Some(after.to_owned()))
        );
        assert_eq!(judge(Some(before), Ok(Some(before))), ("held", None));
    }

    #[test]
    fn time_is_the_earlier_of_the_two() {
        let earlier = time::parse("2026-12-01T11:00:00Z");
        let later = time::parse("2026-12-01T12:30:00Z");
        let time = |recorded, set| Switch::new(&marks(recorded), Ok(set)).time();

        assert_eq!(time(None, None), None);
        assert_eq!(time(None, later), later);
        assert_eq!(time(Some("2026-12-01T11:00:00Z"), None), earlier);
        assert_eq!(time(Some("2026-12-01T11:00:00Z"), later), earlier);
        assert_eq!(time(Some("2026-12-01T12:30:00Z"), earlier), earlier);
    }

    #[test]
    fn judge_is_unsure_only_if_nothing_but_the_setting_holds() {
        let unsure = || Unsure::NotATime {
            place: "the file".to_owned(),
            text: "soon".to_owned(),
        };

        assert_eq!(judge(None, Err(unsure())), ("unsure", None));
        assert_eq!(
            judge(Some("2026-12-01T12:30:00Z"), Err(unsure())),
            ("unsure", None)
        );
        assert_eq!(
            judge(Some("2026-12-01T11:00:00Z"), Err(unsure())),
            ("held", None)
        );

        let none = Switch::new(&Marks::default(), Err(unsure()));

        assert!(matches!(none.judge(&History::default()), Verdict::Free));
        assert_eq!(none.time(), Some(DateTime::<Utc>::MIN_UTC));
    }
}
