//! Since when marked sessions are held, as it's set on this machine, and the record of it.

use chrono::DateTime;
use chrono::Utc;

use crate::environment::Environment;
use crate::environment::NoHome;
use crate::files::Place;
use crate::files::Unreadable;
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
}

/// Since when marked sessions are held, as it's set on this machine, or `None` if it isn't.
pub type Setting = Result<Option<DateTime<Utc>>, Unsure>;

/// Reads the setting.
pub fn setting(environment: &Environment) -> Setting {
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

/// The record that marked sessions are held since `switched_on`.
pub fn to_record(subject: &Subject, switched_on: Moment, audience: &Text, now: Moment) -> Record {
    let kind = Kind::Holding {
        enforce_from: switched_on,
    };
    let text = |text: &str| Text::parse(text).unwrap_or_else(Text::unknown);

    Record {
        topic: Slug::HOLDING,
        title: text("Holding flagged sessions"),
        text: text(&format!("Flagged sessions are held from {switched_on} on.")),
        ..Record::new(subject, kind, audience, now)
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
