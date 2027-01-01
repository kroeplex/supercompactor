//! `needs-refs`: what a program waits on to hear of every branch's asks.

use std::process::ExitCode;

use clap::Args;
use supercompactor::environment::Environment;

use crate::output;
use crate::usage::StoreArguments;

#[derive(Args, Debug)]
pub struct NeedsRefsArguments {
    #[command(flatten)]
    store: StoreArguments,
}

pub fn run(arguments: &NeedsRefsArguments, environment: &Environment) -> anyhow::Result<ExitCode> {
    let refs = arguments.store.open(environment)?.asks()?;

    let lines: String = refs
        .tips
        .iter()
        .map(|(name, tip)| format!("{name} {tip}\n"))
        .collect();

    let done = output::finish(lines.as_bytes())?;

    // The others are printed all the same, so that they can be waited on.
    anyhow::ensure!(
        refs.broken.is_empty(),
        "git can't read every branch's asks: {}",
        refs.broken.join("; ")
    );

    Ok(done)
}
