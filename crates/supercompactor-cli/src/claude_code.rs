//! The `claude-code` commands, which read the sessions of Claude Code and its desktop app.

pub mod transcript;
pub mod stops;
pub mod turns;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use clap::Subcommand;
use supercompactor::environment::Environment;
use supercompactor::id::Id;
use supercompactor::index::Index;
use supercompactor::index::cache::Cache;
use supercompactor::projects::Listing;
use supercompactor::projects::Projects;
use supercompactor::session::Records;
use supercompactor::session::Session;

/// Which session, and where it's looked for.
#[derive(Args, Debug)]
pub struct SessionArgs {
    /// The session's ID in the desktop app.
    #[arg(value_name = "SESSION", value_parser = Id::parse)]
    session: Id,

    /// The desktop app's session records, instead of where the app keeps them.
    #[arg(long, value_name = "DIR")]
    sessions_dir: Option<PathBuf>,

    /// Claude Code's transcripts [default: projects/ in $CLAUDE_CONFIG_DIR, or in ~/.claude].
    #[arg(long, value_name = "DIR")]
    projects_dir: Option<PathBuf>,
}

impl SessionArgs {
    /// The session, and a listing of the transcripts that there are.
    fn find(&self) -> anyhow::Result<(Session, Listing)> {
        let environment = Environment::current();

        let records = match &self.sessions_dir {
            Some(directory) => Records::Directory(directory.clone()),
            None => Records::of(&environment)?,
        };
        let projects = match &self.projects_dir {
            Some(directory) => Projects(directory.clone()),
            None => Projects::of(&environment)?,
        };

        Ok((records.find(&self.session)?, projects.list()?))
    }

    /// The indexes of the session's transcripts, oldest first, up to date.
    fn indexes(&self) -> anyhow::Result<Vec<Index>> {
        let (session, listing) = self.find()?;
        let cache = Cache::of(&Environment::current());

        let indexes: Result<Vec<Index>, _> = session
            .transcripts(&listing)?
            .iter()
            .map(|transcript| cache.open(transcript))
            .collect();

        Ok(indexes?)
    }
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Print the path of a session's current transcript.
    Transcript(transcript::TranscriptArgs),

    /// Print, as JSON, which of a session's turns had a reply stopped.
    ///
    /// These are the last turns that no rewind undid, oldest first, each with the IDs of the
    /// replies in it that the model's safeguards stopped, and then every stopped reply in the
    /// session's subagents. A turn is what a prompt started, up to the next one. Stops are found
    /// by the transcript's fields, and not by its text. A line that can't be read counts as one,
    /// by its transcript's ID and the byte where it starts.
    Stops(stops::StopsArgs),

    /// Print a condensed view of a session's transcripts.
    ///
    /// It has what was said after a message or from a time on, and then the cursor to pass the
    /// next time. With neither, it's the current transcript. While a mark holds the session,
    /// only when it was stopped is printed, and after a clear, nothing from before that.
    Turns(turns::TurnsArgs),
}

pub fn run(command: &Command) -> anyhow::Result<ExitCode> {
    match command {
        Command::Transcript(args) => transcript::run(args),
        Command::Stops(args) => stops::run(args),
        Command::Turns(args) => turns::run(args),
    }
}
