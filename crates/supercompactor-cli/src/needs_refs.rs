//! `needs-refs`: what a program waits on to hear of every branch's asks.

use std::process::ExitCode;

use clap::Args;

use crate::output;
use crate::usage::StoreArgs;

#[derive(Args, Debug)]
pub struct NeedsRefsArgs {
    #[command(flatten)]
    store: StoreArgs,
}

pub fn run(args: &NeedsRefsArgs) -> anyhow::Result<ExitCode> {
    let refs = args.store.open()?.asks()?;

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
