//! A subject's settings, which whoever adds it writes.

use yaml_rust2::Yaml;
use yaml_rust2::YamlLoader;

use crate::record::Text;
use crate::turns::routine::InvalidRoutine;
use crate::turns::routine::Routine;

use super::prompt::Audience;

/// What's wrong with a subject's settings.
#[derive(Debug, thiserror::Error)]
pub enum InvalidConfig {
    #[error("it isn't YAML: {0}")]
    Yaml(String),

    #[error("it isn't a map")]
    NoMap,

    #[error("{0:?} isn't a setting")]
    Unknown(String),

    #[error("audience isn't a map from at least one label to a hint on when it applies")]
    Audience,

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

impl Config {
    /// Who that is for which no model chose anyone.
    pub fn main_audience(&self) -> &Text {
        &self.audiences[0].label
    }

    /// The settings that the text of a file is.
    pub fn parse(text: &str) -> Result<Self, InvalidConfig> {
        let documents = YamlLoader::load_from_str(text)
            .map_err(|error| InvalidConfig::Yaml(error.to_string()))?;
        let settings = documents
            .first()
            .and_then(Yaml::as_hash)
            .ok_or(InvalidConfig::NoMap)?;

        let mut found = None;
        let mut routine = None;

        for (name, value) in settings {
            match name.as_str() {
                Some("audience") => found = audiences(value),
                Some("skip") if value.is_null() => {}
                Some("skip") => {
                    routine = Some(Routine::parse(value.as_str().ok_or(InvalidConfig::Skip)?)?);
                }
                _ => Err(InvalidConfig::Unknown(
                    name.as_str().unwrap_or_default().to_owned(),
                ))?,
            }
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

        for text in ["audience: {a: ''}", "audience: {a: b}\nskip:"] {
            let config = Config::parse(text).unwrap();

            assert_eq!(config.audiences.len(), 1);
            assert!(config.routine.is_none());
        }
    }

    #[test]
    fn parse_says_whats_wrong() {
        for (text, problem) in [
            ("audience: {", "it isn't YAML: "),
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
}
