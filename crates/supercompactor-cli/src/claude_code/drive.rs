//! `claude-code drive`: summarizes sessions as they go on.

use std::io::Write as _;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use clap::Args;
use log::LevelFilter;
use log::Log;
use log::Metadata;
use log::Record;
use signal_hook::consts::SIGINT;
use signal_hook::consts::SIGTERM;
use signal_hook::iterator::Signals;
use supercompactor::command_line::CommandLine;
use supercompactor::drive::driver;
use supercompactor::drive::pace::Shutdown;
use supercompactor::drive::shared::Options;
use supercompactor::environment::Environment;
use supercompactor::index::cache::Cache;
use supercompactor::secrets;

use crate::claude_code::session::DirectoryArguments;
use crate::contamination::scan::ListenerArguments;
use crate::output;
use crate::usage;
use crate::usage::StoreArguments;
use crate::usage::UsageError;

/// The variable that says where the state directories are.
const STATES: &str = "SUPERCOMPACTOR_STATES";

/// The model call if none is given. It's made by this program.
const CALL: [&str; 6] = [
    "claude-code",
    "call",
    "--instructions",
    "{instructions}",
    "--schema",
    "{schema}",
];

#[derive(Args, Debug)]
pub struct DriveArguments {
    #[command(flatten)]
    store: StoreArguments,

    /// The directory with a state directory for each subject [default: $SUPERCOMPACTOR_STATES].
    #[arg(long, value_name = "DIR")]
    states: Option<PathBuf>,

    /// The model call. It's split as a shell would do it, but run without one.
    ///
    /// {instructions} and {schema} in an argument become the paths of those files. The prompt
    /// comes on stdin, and {"records": [...]} is expected on stdout. By default, it's Claude
    /// Code in print mode, by way of supercompactor claude-code call.
    #[arg(long, value_name = "COMMAND", value_parser = CommandLine::parse)]
    call: Option<CommandLine>,

    /// The most characters of a session that a call is given.
    #[arg(long, value_name = "N", default_value = "100000")]
    max_chars: NonZeroUsize,

    /// The most model calls at once, across subjects.
    #[arg(long, value_name = "N", default_value = "4")]
    concurrency: NonZeroUsize,

    /// How long a model call can take.
    #[arg(long, value_name = "DURATION", default_value = "10m", value_parser = usage::parse_duration)]
    call_timeout: Duration,

    /// How often to look for subjects that came or went.
    #[arg(long, value_name = "DURATION", default_value = "1m", value_parser = usage::parse_duration)]
    rescan: Duration,

    /// How long to wait after a failure before the first retry. It doubles with each one after.
    #[arg(long, value_name = "DURATION", default_value = "30s", value_parser = usage::parse_delay)]
    retry_delay: Duration,

    /// The longest to wait before a retry.
    #[arg(long, value_name = "DURATION", default_value = "1h", value_parser = usage::parse_delay)]
    max_retry_delay: Duration,

    /// How long the calls that are running can go on once this is asked to end, by SIGTERM or
    /// SIGINT. A second signal ends them at once. One that's cut off isn't made again, and a
    /// person has to let its subject go on.
    #[arg(long, value_name = "DURATION", default_value = "2m", value_parser = usage::parse_duration)]
    stop_timeout: Duration,

    /// Only say what's wrong with the settings, for all subjects and for each, and with the session of
    /// each, and exit with 1 if anything is. Nothing is driven or written.
    #[arg(long)]
    check: bool,

    /// Accepted from before 1.0, and not used.
    #[arg(long, value_name = "PATH", hide = true)]
    botwatch: Option<String>,

    #[command(flatten)]
    listeners: ListenerArguments,

    #[command(flatten)]
    directories: DirectoryArguments,
}

/// Writes what's logged to stderr, a line for each.
struct Lines;

impl Log for Lines {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &Record<'_>) {
        let time = supercompactor::time::Moment::now();

        // Nobody can be told if that fails.
        let _ = writeln!(
            std::io::stderr(),
            "{time} {} {}",
            record.level(),
            record.args()
        );
    }

    fn flush(&self) {}
}

impl DriveArguments {
    fn states(&self, environment: &Environment) -> anyhow::Result<PathBuf> {
        let states = self
            .states
            .clone()
            .or_else(|| environment.path(STATES))
            .ok_or_else(|| UsageError(format!("no states: pass --states or set ${STATES}")))?;

        if !states.is_dir() {
            Err(UsageError(format!(
                "{} is not a directory",
                states.display()
            )))?;
        }

        Ok(states)
    }

    fn options(&self, environment: &Environment) -> anyhow::Result<Options> {
        let call = match &self.call {
            Some(call) => call.clone(),
            None => CommandLine {
                program: std::env::current_exe()
                    .context("finding this program")?
                    .to_string_lossy()
                    .into_owned(),
                arguments: CALL.map(str::to_owned).to_vec(),
            },
        };

        Ok(Options {
            store: self.store.open(environment)?,
            states: self.states(environment)?,
            call,
            listeners: self.listeners.listeners(),
            max_chars: self.max_chars.get(),
            concurrency: self.concurrency.get(),
            call_timeout: self.call_timeout,
            rescan: self.rescan,
            retry_delay: self.retry_delay,
            max_retry_delay: self.max_retry_delay,
            records: self.directories.records(environment)?,
            projects: self.directories.projects(environment)?,
            cache: Cache::of(environment),
            environment: environment.clone(),
        })
    }
}

/// Prints what's wrong with the settings and the session of each subject.
fn check(arguments: &DriveArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let problems = driver::check(
        &arguments.states(environment)?,
        &arguments.directories.records(environment)?,
        &arguments.directories.projects(environment)?,
    )?;
    let lines: String = problems
        .iter()
        .map(|problem| format!("{problem}\n"))
        .collect();
    let printed = output::finish(secrets::blank(&lines).as_bytes())?;

    Ok(if problems.is_empty() {
        printed
    } else {
        ExitCode::FAILURE
    })
}

fn drive(arguments: &DriveArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    // First of all, so that a signal never ends this in any other way.
    let shutdown = Arc::new(Shutdown::new(arguments.stop_timeout));
    let asked = Arc::clone(&shutdown);
    let mut signals = Signals::new([SIGINT, SIGTERM]).context("listening for signals")?;

    std::thread::spawn(move || {
        for _ in signals.forever() {
            asked.ask();
        }
    });

    log::set_logger(&Lines).context("setting up the log")?;
    log::set_max_level(LevelFilter::Info);

    let options = arguments.options(environment)?;

    if arguments.botwatch.is_some() {
        log::info!("--botwatch isn't used any more");
    }

    driver::run(&options, &shutdown);

    Ok(ExitCode::SUCCESS)
}

pub fn run(arguments: &DriveArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    if arguments.check {
        check(arguments, environment)
    } else {
        drive(arguments, environment)
    }
}
