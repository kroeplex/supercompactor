//! Which session a command is about, and where sessions are looked for.

use std::path::PathBuf;

use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::id::Id;
use supercompactor::index::Index;
use supercompactor::index::cache::Cache;
use supercompactor::projects::Listing;
use supercompactor::projects::Projects;
use supercompactor::session::Records;
use supercompactor::session::Session;

/// Where sessions are looked for.
#[derive(Args, Debug)]
pub struct DirectoryArguments {
    /// The desktop app's session records, instead of where the app keeps them.
    #[arg(long, value_name = "DIR")]
    sessions_dir: Option<PathBuf>,

    /// Claude Code's transcripts [default: projects/ in $CLAUDE_CONFIG_DIR, or in ~/.claude].
    #[arg(long, value_name = "DIR")]
    projects_dir: Option<PathBuf>,
}

impl DirectoryArguments {
    /// Where the app's records are.
    pub fn records(&self, environment: &Environment) -> anyhow::Result<Records> {
        Ok(match &self.sessions_dir {
            Some(directory) => Records::Directory(directory.clone()),
            None => Records::of(environment)?,
        })
    }

    /// Where the transcripts are.
    pub fn projects(&self, environment: &Environment) -> anyhow::Result<Projects> {
        Ok(match &self.projects_dir {
            Some(directory) => Projects(directory.clone()),
            None => Projects::of(environment)?,
        })
    }

    /// A session, and a listing of the transcripts that there are.
    pub fn find(
        &self,
        environment: &Environment,
        session: &Id,
    ) -> anyhow::Result<(Session, Listing)> {
        let session = self.records(environment)?.find(session)?;

        Ok((session, self.projects(environment)?.list()?))
    }

    /// Brings the indexes of the session's transcripts up to date, and gives them, the oldest
    /// first.
    pub fn read_indexes(
        &self,
        environment: &Environment,
        session: &Id,
    ) -> anyhow::Result<Vec<Index>> {
        let (session, listing) = self.find(environment, session)?;
        let cache = Cache::of(environment);

        let indexes: Result<Vec<Index>, _> = session
            .transcripts(&listing)?
            .iter()
            .map(|transcript| cache.open(transcript))
            .collect();

        Ok(indexes?)
    }
}

/// A session, and where it's looked for.
#[derive(Args, Debug)]
pub struct SessionArguments {
    /// The session's ID in the desktop app.
    #[arg(value_name = "SESSION", value_parser = Id::parse)]
    pub id: Id,

    #[command(flatten)]
    directories: DirectoryArguments,
}

impl SessionArguments {
    /// The session, and a listing of the transcripts that there are.
    pub fn find(&self, environment: &Environment) -> anyhow::Result<(Session, Listing)> {
        self.directories.find(environment, &self.id)
    }

    /// Brings the indexes of the session's transcripts up to date, and gives them, the oldest
    /// first.
    pub fn read_indexes(&self, environment: &Environment) -> anyhow::Result<Vec<Index>> {
        self.directories.read_indexes(environment, &self.id)
    }
}
