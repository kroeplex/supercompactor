//! A subject's settings, which whoever adds it writes. Its own file can leave them to the one for all
//! subjects. Whom the records are for has to be said for that, as a file that's just being written, or
//! was cut off, could give them to more people otherwise.

use std::path::Path;
use std::path::PathBuf;

use yaml_rust2::ScanError;
use yaml_rust2::Yaml;
use yaml_rust2::YamlLoader;
use yaml_rust2::parser::Event;
use yaml_rust2::parser::MarkedEventReceiver;
use yaml_rust2::parser::Parser;
use yaml_rust2::scanner::Marker;

use crate::drive::prompt::Audience;
use crate::drive::state;
use crate::drive::state::StateDirectory;
use crate::drive::state::StateError;
use crate::record::Text;
use crate::turns::routine::InvalidRoutine;
use crate::turns::routine::Routine;

/// What's wrong with a file of settings.
#[derive(Debug, thiserror::Error)]
pub enum InvalidConfig {
    #[error("it isn't YAML")]
    Yaml(#[from] ScanError),

    #[error("it isn't a map")]
    NoMap,

    #[error("there's more than one document in it")]
    Documents,

    #[error("{0:?} isn't a setting")]
    Unknown(String),

    #[error("audience isn't a map from at least one label to a hint on when it applies")]
    Audience,

    #[error("there's no audience in it; the one for all subjects takes `audience: shared`")]
    NoAudience,

    #[error("its audience is shared, but there's none for all subjects")]
    NothingShared,

    #[error("its audience can't be shared, as it's the file for all subjects")]
    Circular,

    /// With what's left of the text.
    #[error("YAML takes the end of a text for a comment, so it needs quotes: {0} #…")]
    CutOff(String),

    #[error("skip isn't a text")]
    Skip,

    #[error(transparent)]
    Routine(#[from] InvalidRoutine),
}

/// A subject's settings can't be used.
#[derive(Debug, thiserror::Error)]
pub enum UnusableConfig {
    #[error(transparent)]
    Unreadable(#[from] StateError),

    #[error("{} can't be used", .path.display())]
    Invalid {
        path: PathBuf,
        #[source]
        error: InvalidConfig,
    },
}

/// A subject's settings.
#[derive(Clone, Debug)]
pub struct Config {
    /// Who its records can be for, at least one. What no model writes is for the first.
    pub audiences: Vec<Audience>,

    /// What its routine replies look like, if it has any.
    pub routine: Option<Routine>,
}

/// The audiences that a value has.
fn audiences(value: &Yaml) -> Option<Vec<Audience>> {
    let audiences: Option<Vec<Audience>> = value
        .as_hash()?
        .iter()
        .map(|(label, hint)| {
            Some(Audience {
                label: Text::parse(label.as_str()?)?,
                hint: hint.as_str()?.to_owned(),
            })
        })
        .collect();

    audiences.filter(|audiences| !audiences.is_empty())
}

/// The routine that a value is, or `None` if it's null.
fn routine(value: &Yaml) -> Result<Option<Routine>, InvalidConfig> {
    // The parser knows only the first two ways to write null.
    let is_null = value.is_null() || matches!(value.as_str(), Some("Null" | "NULL"));

    Ok(if is_null {
        None
    } else {
        let pattern = value.as_str().ok_or(InvalidConfig::Skip)?;

        // A block's text can end in a newline, which no reply does.
        Some(Routine::parse(pattern.trim_end_matches('\n'))?)
    })
}

/// Each text in a file, and where it starts.
#[derive(Default)]
struct Texts(Vec<(Marker, String)>);

impl MarkedEventReceiver for Texts {
    fn on_event(&mut self, event: Event, mark: Marker) {
        if let Event::Scalar(text, ..) = event {
            self.0.push((mark, text));
        }
    }
}

/// Whether YAML takes what follows `text` for a comment that surely wasn't meant as one, as in
/// `such as #general`. One that was has a space after its `#`. The file goes on with `rest` from
/// where the text starts. One in quotes isn't cut off, and isn't the same as what's in the file.
fn is_cut_off(rest: &str, text: &str) -> bool {
    let is_blank = |char| matches!(char, ' ' | '\t');
    let is_word = |char: char| !char.is_whitespace() && char != '#';

    let comment = rest
        .match_indices('#')
        .map(|(index, _)| (&rest[..index], &rest[index + 1..]))
        .find(|(before, _)| before.ends_with(is_blank));

    comment.is_some_and(|(before, comment)| {
        let is_on_its_line = !before.trim_end_matches(is_blank).ends_with('\n');
        let is_all = before.split_whitespace().eq(text.split_whitespace());

        is_on_its_line && is_all && comment.starts_with(is_word)
    })
}

/// What's left of the first text in `file` that YAML cuts off.
fn find_cut_off(file: &str) -> Result<Option<String>, ScanError> {
    let mut texts = Texts::default();
    Parser::new_from_str(file).load(&mut texts, true)?;

    let cut_off = texts.0.into_iter().find(|(mark, text)| {
        // Not by the mark's index, which is too high after a block with more than ASCII in it.
        let lines = file
            .split_inclusive('\n')
            .skip(mark.line().saturating_sub(1));
        let rest: String = lines.flat_map(str::chars).skip(mark.col()).collect();

        is_cut_off(&rest, text)
    });

    Ok(cut_off.map(|(_, text)| text))
}

/// What a subject's own file says for its audience if it's as for all subjects.
const SHARED: &str = "shared";

/// Whom a subject's records can be for.
#[derive(Clone, Debug)]
enum Audiences {
    These(Vec<Audience>),

    /// As for all subjects.
    Shared,
}

/// What one file says, which needn't be all.
#[derive(Clone, Debug, Default)]
struct Settings {
    audiences: Option<Audiences>,

    /// What routine replies look like, or that there are none.
    routine: Option<Option<Routine>>,
}

impl Settings {
    /// What the text of a file says. That's nothing if it's empty.
    fn parse(text: &str) -> Result<Self, InvalidConfig> {
        let documents = YamlLoader::load_from_str(text)?;

        if documents.len() > 1 {
            Err(InvalidConfig::Documents)?;
        }

        let mut settings = Self::default();

        let found = match documents.first() {
            None | Some(Yaml::Null) => None,
            Some(document) => Some(document.as_hash().ok_or(InvalidConfig::NoMap)?),
        };

        for (name, value) in found.into_iter().flatten() {
            match name.as_str() {
                Some("audience") if value.as_str() == Some(SHARED) => {
                    settings.audiences = Some(Audiences::Shared);
                }
                Some("audience") => {
                    let audiences = audiences(value).ok_or(InvalidConfig::Audience)?;
                    settings.audiences = Some(Audiences::These(audiences));
                }
                Some("skip") => settings.routine = Some(routine(value)?),
                _ => Err(InvalidConfig::Unknown(
                    name.as_str().unwrap_or_default().to_owned(),
                ))?,
            }
        }

        if let Some(rest) = find_cut_off(text)? {
            Err(InvalidConfig::CutOff(rest))?;
        }

        Ok(settings)
    }

    /// What the file at `path` says, which is nothing if there's none.
    fn read(path: &Path) -> Result<Self, UnusableConfig> {
        let text = state::read_text(path)?.unwrap_or_default();

        Self::parse(&text).map_err(|error| UnusableConfig::Invalid {
            path: path.to_path_buf(),
            error,
        })
    }
}

/// The settings for all subjects.
#[derive(Debug)]
pub struct Shared {
    audiences: Option<Vec<Audience>>,
    routine: Option<Routine>,
}

impl Shared {
    /// What the file at `path` says, which is nothing if there's none.
    pub fn read(path: &Path) -> Result<Self, UnusableConfig> {
        let Settings { audiences, routine } = Settings::read(path)?;

        let audiences = match audiences {
            Some(Audiences::These(audiences)) => Some(audiences),
            Some(Audiences::Shared) => Err(UnusableConfig::Invalid {
                path: path.to_path_buf(),
                error: InvalidConfig::Circular,
            })?,
            None => None,
        };

        Ok(Self {
            audiences,
            routine: routine.flatten(),
        })
    }
}

impl Config {
    /// Who that is for which no model chose anyone.
    pub fn main_audience(&self) -> &Text {
        &self.audiences[0].label
    }

    /// The settings of the subject with this state directory.
    pub fn read(state: &StateDirectory) -> Result<Self, UnusableConfig> {
        let [path, shared_path] = state.configs();
        let invalid = |error| UnusableConfig::Invalid {
            path: path.clone(),
            error,
        };

        // All that's wrong with its own file comes before the one for all subjects.
        let own = Settings::read(&path)?;
        let audiences = own
            .audiences
            .ok_or_else(|| invalid(InvalidConfig::NoAudience))?;
        let shared = Shared::read(&shared_path)?;

        Ok(Self {
            audiences: match audiences {
                Audiences::These(audiences) => audiences,
                Audiences::Shared => shared
                    .audiences
                    .ok_or_else(|| invalid(InvalidConfig::NothingShared))?,
            },
            routine: own.routine.unwrap_or(shared.routine),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::drive::wake;

    /// The audiences that the settings have themselves.
    fn these(settings: &Settings) -> &[Audience] {
        match &settings.audiences {
            Some(Audiences::These(audiences)) => audiences,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn parse_keeps_the_audiences_in_their_order() {
        let text = "audience:\n  team: The whole team.\n  dm: 'Messages: direct ones'\nskip: 'OK'";
        let settings = Settings::parse(text).unwrap();
        let audiences = these(&settings);
        let audiences: Vec<(&str, &str)> = audiences
            .iter()
            .map(|audience| (audience.label.as_str(), audience.hint.as_str()))
            .collect();

        assert_eq!(
            audiences,
            [("team", "The whole team."), ("dm", "Messages: direct ones")]
        );
        assert!(settings.routine.is_some());
    }

    #[test]
    fn parse_takes_a_routine_in_each_way_to_write_it() {
        let routine = |skip: &str| {
            let settings = Settings::parse(&format!("audience: {{a: b}}\n{skip}")).unwrap();

            settings.routine.map(|routine| format!("{routine:?}"))
        };

        let none = Some("None".to_owned());

        for null in ["skip:", "skip: ~", "skip: null", "skip: Null", "skip: NULL"] {
            assert_eq!(routine(null), none, "{null:?}");
        }

        let plain = routine("skip: OK");

        assert!(plain.is_some() && plain != none);
        assert_eq!(routine(""), None);

        for same in [
            "skip: 'OK'",
            "skip: |\n  OK",
            "skip: |\n  OK\n",
            "skip: >\n  OK",
        ] {
            assert_eq!(routine(same), plain, "{same:?}");
        }
    }

    #[test]
    fn parse_says_whats_wrong() {
        for (text, problem) in [
            ("audience: {", "it isn't YAML"),
            (
                "audience: {a: b}\n---\nskip: OK",
                "there's more than one document",
            ),
            ("team", "it isn't a map"),
            ("audience: {}", "audience isn't a map from"),
            ("audience: [team]", "audience isn't a map from"),
            ("audience: {team: 1}", "audience isn't a map from"),
            ("audience: sha", "audience isn't a map from"),
            ("audience:", "audience isn't a map from"),
            ("audience: {a: b}\nskip: '('", "skip isn't a regular"),
            ("audience: {a: b}\nskip: 3", "skip isn't a text"),
            ("audience: {a: b}\nskips: OK", "\"skips\" isn't a setting"),
        ] {
            let error = Settings::parse(text).unwrap_err().to_string();

            assert!(error.starts_with(problem), "{text:?}: {error}");
        }
    }

    #[test]
    fn parse_refuses_a_text_that_yaml_cuts_off() {
        for (text, rest) in [
            ("audience:\n  team: Work in #general", "Work in"),
            ("audience:\n  team: Work in #_all\n  dm: Chats", "Work in"),
            (
                "audience:\n  team: Work\n    such as  \t#general",
                "Work such as",
            ),
            ("# Café\naudience:\n  é: Café #1", "Café"),
            ("audience: {a: b}\nskip: Ran job #\\d+", "Ran job"),
        ] {
            let error = Settings::parse(text).unwrap_err().to_string();

            assert!(
                error.ends_with(&format!("quotes: {rest} #…")),
                "{text}: {error}"
            );
        }

        for (hint, read) in [
            ("'Work in #general'", "Work in #general"),
            ("\"Work in #general\"", "Work in #general"),
            ("|-\n    Work in #general", "Work in #general"),
            ("Work in C#", "Work in C#"),
            ("Work # What all see", "Work"),
            ("Work ## What all see", "Work"),
            ("Work\n  #general", "Work"),
            ("'' #general", ""),
            ("'Work' #general", "Work"),
            // Another text starts the same.
            ("Work in\n  ops: 'Work in #ops'", "Work in"),
        ] {
            let settings = Settings::parse(&format!("audience:\n  team: {hint}\n  dm: Chats\n"));

            assert_eq!(these(&settings.unwrap())[0].hint, read, "{hint}");
        }
    }

    /// The label of the first audience and the routine that a subject has, if these are its own
    /// settings and those for all subjects. Or else what's wrong, without the directory.
    fn read(own: Option<&str>, shared: Option<&str>) -> Result<(String, Option<String>), String> {
        let tree = tempfile::tempdir().unwrap();
        let state = StateDirectory::new(&tree.path().join("alpha")).unwrap();

        for (path, text) in state.configs().iter().zip([own, shared]) {
            if let Some(text) = text {
                crate::testing::write(path, text);
            }
        }

        let in_tree = format!("{}/", tree.path().display());

        Config::read(&state)
            .map(|config| {
                (
                    config.main_audience().as_str().to_owned(),
                    config.routine.map(|routine| format!("{routine:?}")),
                )
            })
            .map_err(|error| wake::describe(&error).replace(&in_tree, ""))
    }

    #[test]
    fn read_takes_from_the_settings_for_all_what_a_subject_leaves_to_them() {
        let all = "audience: {team: All}\nskip: Waiting";
        let read = |own| read(Some(own), Some(all)).unwrap();
        let team = "team".to_owned();

        let (label, routine) = read("audience: shared");

        assert_eq!(label, team);
        assert!(routine.is_some());

        // Each is taken whole, and a null is a word, too.
        assert_eq!(read("audience: {ops: Some}"), ("ops".to_owned(), routine));
        assert_eq!(read("audience: shared\nskip:"), (team, None));
        assert_eq!(
            self::read(Some(all), None).unwrap(),
            read("audience: shared")
        );
    }

    /// A file that's just being written, or was cut off, would give the records to others than it
    /// says.
    #[test]
    fn read_takes_no_audience_that_it_isnt_told_to() {
        let all = Some("audience: {team: All}\nskip: Waiting");

        for own in [
            None,
            Some(""),
            Some("# Nothing\n"),
            Some("---\n"),
            Some("skip: Waiting"),
            Some("\0\0\0\0"),
        ] {
            let problem = read(own, all).unwrap_err();

            assert!(
                problem.starts_with("alpha/driver.yaml can't be used: there's no audience in it"),
                "{own:?}: {problem}"
            );
        }
    }

    #[test]
    fn read_says_which_file_is_wrong() {
        let good = Some("audience: {team: All}");
        let shared = Some("audience: shared");

        for (own, all, problem) in [
            (
                shared,
                None,
                "alpha/driver.yaml can't be used: its audience is shared, but there's none for \
                 all subjects",
            ),
            (
                Some("a"),
                good,
                "alpha/driver.yaml can't be used: it isn't a map",
            ),
            (good, Some("a"), "driver.yaml can't be used: it isn't a map"),
            (
                Some(""),
                Some("a"),
                "alpha/driver.yaml can't be used: there's no audience in it; the one for all \
                 subjects takes `audience: shared`",
            ),
            (
                shared,
                shared,
                "driver.yaml can't be used: its audience can't be shared, as it's the file for \
                 all subjects",
            ),
        ] {
            assert_eq!(read(own, all).unwrap_err(), problem);
        }
    }
}
