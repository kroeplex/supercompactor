//! What commands take in common, and what's wrong with how one is used.

use std::path::PathBuf;
use std::time::Duration;

use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::name::Subject;
use supercompactor::store::Store;

/// The variable that says where the store is.
const STORE: &str = "SUPERCOMPACTOR_STORE";

/// The command line or the input is wrong, in a way that only shows once the command runs.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct UsageError(pub String);

pub fn parse_subject(text: &str) -> Result<Subject, &'static str> {
    Subject::parse(text).ok_or("not a subject's ID")
}

/// A length of time, such as `15m`.
pub fn parse_duration(text: &str) -> Result<Duration, &'static str> {
    let problem = "not a duration such as 15m";
    let (number, unit) = text
        .split_at_checked(text.len().saturating_sub(1))
        .ok_or(problem)?;

    let seconds = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 60 * 60,
        "d" => 24 * 60 * 60,
        _ => Err(problem)?,
    };

    // A number can have a sign for Rust.
    let is_number = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
    let number: u64 = number.parse().ok().filter(|_| is_number).ok_or(problem)?;

    Ok(Duration::from_secs(
        number.checked_mul(seconds).ok_or(problem)?,
    ))
}

/// A length of time that isn't none at all.
pub fn parse_delay(text: &str) -> Result<Duration, &'static str> {
    let delay = parse_duration(text)?;

    if delay.is_zero() {
        Err("not longer than zero")
    } else {
        Ok(delay)
    }
}

/// Which store.
#[derive(Args, Debug)]
pub struct StoreArguments {
    /// The store's directory [default: $SUPERCOMPACTOR_STORE].
    #[arg(long, value_name = "DIR")]
    store: Option<PathBuf>,
}

impl StoreArguments {
    /// The store, if there's one to use.
    pub fn open_any(&self, environment: &Environment) -> anyhow::Result<Option<Store>> {
        let path = self.store.clone().or_else(|| environment.path(STORE));

        Ok(path.map(|path| Store::open(&path)).transpose()?)
    }

    pub fn open(&self, environment: &Environment) -> anyhow::Result<Store> {
        let store = self.open_any(environment)?;

        Ok(store.ok_or_else(|| UsageError(format!("no store: pass --store or set ${STORE}")))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_duration_takes_a_whole_number_and_a_unit() {
        for (text, seconds) in [
            ("0s", 0),
            ("90s", 90),
            ("15m", 900),
            ("2h", 7200),
            ("1d", 86400),
        ] {
            assert_eq!(parse_duration(text), Ok(Duration::from_secs(seconds)));
        }

        for text in [
            "",
            "5",
            "m",
            "+5m",
            "-5m",
            "1.5h",
            "5 m",
            "5w",
            "5é",
            "99999999999999999999s",
            "999999999999999999d",
        ] {
            assert!(parse_duration(text).is_err(), "{text}");
        }

        assert!(parse_delay("0m").is_err());
        assert_eq!(parse_delay("1s"), Ok(Duration::from_secs(1)));
    }
}
