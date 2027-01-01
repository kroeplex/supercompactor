//! `claude-code stops`: which of a session's turns had a reply stopped.

use std::num::NonZeroUsize;
use std::process::ExitCode;

use clap::Args;
use serde::Serialize;
use supercompactor::environment::Environment;
use supercompactor::history::History;
use supercompactor::history::stops::StopIn;
use supercompactor::history::stops::StopsByTurn;
use supercompactor::history::stops::TurnStops;

use crate::claude_code::session::SessionArguments;
use crate::output;

#[derive(Args, Debug)]
pub struct StopsArguments {
    #[command(flatten)]
    session: SessionArguments,

    /// How many of the latest turns to print.
    #[arg(long, value_name = "N", default_value = "100")]
    last: NonZeroUsize,
}

/// A turn as it's printed.
#[derive(Serialize)]
struct Turn {
    stops: Vec<String>,
    replied: bool,
    ended: bool,
}

impl From<&TurnStops> for Turn {
    fn from(turn: &TurnStops) -> Self {
        Self {
            stops: turn
                .stops
                .iter()
                .map(|stop| stop.name().to_string())
                .collect(),
            replied: turn.replied,
            ended: turn.ended,
        }
    }
}

/// A subagent's stop as it's printed.
#[derive(Serialize)]
struct Delegated<'a> {
    message: String,

    /// Empty if it's not known.
    time: &'a str,

    transcript: &'a str,
}

impl<'a> From<&'a StopIn> for Delegated<'a> {
    fn from(stop: &'a StopIn) -> Self {
        Self {
            message: stop.name().to_string(),
            time: stop.stop.time.as_deref().unwrap_or_default(),
            transcript: &stop.transcript,
        }
    }
}

/// What's printed.
#[derive(Serialize)]
struct Report<'a> {
    turns: Vec<Turn>,
    delegated: Vec<Delegated<'a>>,
}

impl<'a> From<&'a StopsByTurn> for Report<'a> {
    fn from(stops: &'a StopsByTurn) -> Self {
        Self {
            turns: stops.turns.iter().map(Turn::from).collect(),
            delegated: stops.delegated.iter().map(Delegated::from).collect(),
        }
    }
}

pub fn run(arguments: &StopsArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let indexes = arguments.session.read_indexes(environment)?;
    let stops = History::of(&indexes).stops_by_turn(arguments.last);

    let mut json = serde_json::to_vec(&Report::from(&stops))?;
    json.push(b'\n');

    output::finish(&json)
}
