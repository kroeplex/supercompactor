//! A subject's settings, which whoever adds it writes.

use yaml_rust2::ScanError;
use yaml_rust2::Yaml;
use yaml_rust2::YamlLoader;
use yaml_rust2::parser::Event;
use yaml_rust2::parser::MarkedEventReceiver;
use yaml_rust2::parser::Parser;
use yaml_rust2::scanner::Marker;

use crate::drive::prompt::Audience;
use crate::record::Text;
use crate::turns::routine::InvalidRoutine;
use crate::turns::routine::Routine;

/// What's wrong with a subject's settings.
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

    /// With what's left of the text.
    #[error("YAML takes the end of a text for a comment, so it needs quotes: {0} #…")]
    CutOff(String),

    #[error("skip isn't a text")]
    Skip,

    #[error(transparent)]
    Routine(#[from] InvalidRoutine),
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

impl Config {
    /// Who that is for which no model chose anyone.
    pub fn main_audience(&self) -> &Text {
        &self.audiences[0].label
    }

    /// The settings that the text of a file is.
    pub fn parse(text: &str) -> Result<Self, InvalidConfig> {
        let documents = YamlLoader::load_from_str(text)?;

        if documents.len() > 1 {
            Err(InvalidConfig::Documents)?;
        }

        let settings = documents
            .first()
            .and_then(Yaml::as_hash)
            .ok_or(InvalidConfig::NoMap)?;

        let mut found = None;
        let mut routine = None;

        for (name, value) in settings {
            match name.as_str() {
                Some("audience") => found = audiences(value),
                Some("skip") => routine = self::routine(value)?,
                _ => Err(InvalidConfig::Unknown(
                    name.as_str().unwrap_or_default().to_owned(),
                ))?,
            }
        }

        if let Some(rest) = find_cut_off(text)? {
            Err(InvalidConfig::CutOff(rest))?;
        }

        Ok(Self {
            audiences: found.ok_or(InvalidConfig::Audience)?,
            routine,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_keeps_the_audiences_in_their_order() {
        let text = "audience:\n  team: The whole team.\n  dm: 'Messages: direct ones'\nskip: 'OK'";
        let config = Config::parse(text).unwrap();
        let audiences: Vec<(&str, &str)> = config
            .audiences
            .iter()
            .map(|audience| (audience.label.as_str(), audience.hint.as_str()))
            .collect();

        assert_eq!(
            audiences,
            [("team", "The whole team."), ("dm", "Messages: direct ones")]
        );
        assert!(config.routine.is_some());

        assert_eq!(
            Config::parse("audience: {a: ''}").unwrap().audiences.len(),
            1
        );
    }

    #[test]
    fn parse_takes_a_routine_in_each_way_to_write_it() {
        let routine = |skip: &str| {
            let config = Config::parse(&format!("audience: {{a: b}}\n{skip}")).unwrap();

            config.routine.map(|routine| format!("{routine:?}"))
        };

        for none in [
            "",
            "skip:",
            "skip: ~",
            "skip: null",
            "skip: Null",
            "skip: NULL",
        ] {
            assert_eq!(routine(none), None, "{none:?}");
        }

        let plain = routine("skip: OK");

        assert!(plain.is_some());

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
            ("", "it isn't a map"),
            ("team", "it isn't a map"),
            ("audience: {}", "audience isn't a map from"),
            ("audience: [team]", "audience isn't a map from"),
            ("audience: {team: 1}", "audience isn't a map from"),
            ("skip: OK", "audience isn't a map from"),
            ("audience: {a: b}\nskip: '('", "skip isn't a regular"),
            ("audience: {a: b}\nskip: 3", "skip isn't a text"),
            ("audience: {a: b}\nskips: OK", "\"skips\" isn't a setting"),
        ] {
            let error = Config::parse(text).unwrap_err().to_string();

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
            let error = Config::parse(text).unwrap_err().to_string();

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
            let config = Config::parse(&format!("audience:\n  team: {hint}\n  dm: Chats\n"));

            assert_eq!(config.unwrap().audiences[0].hint, read, "{hint}");
        }
    }
}
