//! What a program's surroundings say about where files are.

use std::ffi::OsString;
use std::path::PathBuf;

/// The home directory isn't known, and something is kept in it.
#[derive(Debug, thiserror::Error)]
#[error("the home directory isn't known: set HOME")]
pub struct NoHome;

/// The operating system, as far as where files are depends on it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum System {
    MacOs,
    Windows,

    /// Linux, and what follows its conventions.
    Other,
}

/// What a program's surroundings say, which a test can make up.
#[derive(Clone)]
pub struct Environment {
    pub system: System,
    pub home: Option<PathBuf>,

    /// The value of a variable, by its name.
    pub variable: fn(&str) -> Option<OsString>,
}

impl Environment {
    /// This program's own.
    pub fn current() -> Self {
        let system = if cfg!(target_os = "macos") {
            System::MacOs
        } else if cfg!(windows) {
            System::Windows
        } else {
            System::Other
        };

        Self {
            system,
            home: std::env::home_dir(),
            variable: |name| std::env::var_os(name),
        }
    }

    /// The home directory.
    pub fn home(&self) -> Result<PathBuf, NoHome> {
        self.home.clone().ok_or(NoHome)
    }

    /// The path that a variable holds, or `None` if it isn't set or is empty.
    pub fn path(&self, name: &str) -> Option<PathBuf> {
        (self.variable)(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }

    /// The directory that programs keep a user's settings in, on macOS too.
    pub fn settings(&self) -> Result<PathBuf, NoHome> {
        match self.path("XDG_CONFIG_HOME") {
            Some(directory) => Ok(directory),
            None => Ok(self.home()?.join(".config")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_takes_an_empty_variable_as_unset() {
        let environment = Environment {
            system: System::Other,
            home: None,
            variable: |name| match name {
                "XDG_CONFIG_HOME" => Some("/srv/config".into()),
                "CLAUDE_CONFIG_DIR" => Some("".into()),
                _ => None,
            },
        };

        assert_eq!(
            environment.path("XDG_CONFIG_HOME").unwrap(),
            PathBuf::from("/srv/config")
        );
        assert_eq!(environment.path("CLAUDE_CONFIG_DIR"), None);
        assert_eq!(environment.path("APPDATA"), None);
        assert_eq!(
            environment.settings().unwrap(),
            PathBuf::from("/srv/config")
        );
        assert!(environment.home().is_err());
    }
}
