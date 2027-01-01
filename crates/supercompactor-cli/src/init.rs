//! `init`: makes a store.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Args;
use supercompactor::store::Store;

#[derive(Args, Debug)]
pub struct InitArguments {
    /// The store's directory.
    #[arg(value_name = "STORE")]
    directory: PathBuf,

    /// The branch that this copy of the store writes, one for each writer, such as the machine's
    /// name [default for a new store: main].
    #[arg(long)]
    branch: Option<String>,
}

pub fn run(arguments: &InitArguments) -> anyhow::Result<ExitCode> {
    Store::init(&arguments.directory, arguments.branch.as_deref())?;

    Ok(ExitCode::SUCCESS)
}
