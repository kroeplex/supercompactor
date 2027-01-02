//! Which session a command is about, and where sessions are looked for.

use std::path::PathBuf;

use clap::Args;
use supercompactor::environment::Environment;
use supercompactor::id::Id;
use supercompactor::index::Index;
use supercompactor::index::cache::Cache;
use supercompactor::name::Subject;
use supercompactor::projects::Listing;
use supercompactor::projects::Projects;
use supercompactor::session::Records;
use supercompactor::session::Session;

use crate::states::StatesArguments;
use crate::usage;
use crate::usage::UsageError;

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

    /// The session that `id` means: the app's for it, or one of its transcripts'.
    pub fn identify(&self, environment: &Environment, id: &Id) -> anyhow::Result<Session> {
        Ok(self.records(environment)?.list().identify(id)?)
    }

    /// Brings the indexes of the session's transcripts up to date, and gives them, the oldest
    /// first.
    pub fn read_transcripts(
        &self,
        environment: &Environment,
        session: &Session,
    ) -> anyhow::Result<Vec<Index>> {
        let listing = self.projects(environment)?.list()?;
        let cache = Cache::of(environment);

        let indexes: Result<Vec<Index>, _> = session
            .transcripts(&listing)?
            .iter()
            .map(|transcript| cache.open(transcript))
            .collect();

        Ok(indexes?)
    }

    /// The session that `id` means, and the indexes of its transcripts, the oldest first.
    pub fn read_indexes(
        &self,
        environment: &Environment,
        id: &Id,
    ) -> anyhow::Result<(Session, Vec<Index>)> {
        let session = self.identify(environment, id)?;
        let indexes = self.read_transcripts(environment, &session)?;

        Ok((session, indexes))
    }
}

/// A session that can be known by its subject.
#[derive(Args, Debug)]
pub struct BySubject {
    /// The subject whose current session to take, as its state directory names it, in place of a
    /// SESSION.
    #[arg(long, value_parser = usage::parse_subject)]
    subject: Option<Subject>,

    #[command(flatten)]
    states: StatesArguments,
}

impl BySubject {
    /// The ID of the subject's current session.
    pub fn read_session(&self, environment: &Environment) -> anyhow::Result<Id> {
        let subject = self.subject.as_ref().ok_or_else(|| {
            UsageError("no session: pass its ID, or its subject with --subject".to_owned())
        })?;

        self.states.read_session(environment, subject)
    }

    /// The ID that the session was `given` by, or else that of the subject's current one.
    pub fn id(&self, environment: &Environment, given: Option<&Id>) -> anyhow::Result<Id> {
        given.map_or_else(|| self.read_session(environment), |id| Ok(id.clone()))
    }
}

/// A session by its ID or its subject, and where it's looked for.
#[derive(Args, Debug)]
pub struct SessionArguments {
    /// The session's ID in the desktop app, or that of one of its transcripts.
    #[arg(value_name = "SESSION", value_parser = Id::parse, conflicts_with = "subject")]
    id: Option<Id>,

    #[command(flatten)]
    subject: BySubject,

    #[command(flatten)]
    directories: DirectoryArguments,
}

impl SessionArguments {
    /// The session, and a listing of the transcripts that there are.
    pub fn find(&self, environment: &Environment) -> anyhow::Result<(Session, Listing)> {
        let id = self.subject.id(environment, self.id.as_ref())?;
        let session = self.directories.identify(environment, &id)?;
        let listing = self.directories.projects(environment)?.list()?;

        Ok((session, listing))
    }

    /// Brings the indexes of the session's transcripts up to date, and gives them, the oldest
    /// first, with the session.
    pub fn read_indexes(&self, environment: &Environment) -> anyhow::Result<(Session, Vec<Index>)> {
        let id = self.subject.id(environment, self.id.as_ref())?;

        self.directories.read_indexes(environment, &id)
    }
}
