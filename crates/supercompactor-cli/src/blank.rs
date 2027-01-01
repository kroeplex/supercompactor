//! `blank`: for other programs that pass on text, such as a transcript's.

use std::io;
use std::io::Read as _;
use std::process::ExitCode;

use anyhow::Context as _;
use supercompactor::secrets;

use crate::output;

pub fn description() -> String {
    format!(
        "Copy stdin to stdout, each key or token in a few known formats replaced by [redacted \
         <kind>]. The kinds: {}.",
        secrets::kinds().join(", ")
    )
}

pub fn run() -> anyhow::Result<ExitCode> {
    let mut text = Vec::new();
    io::stdin()
        .read_to_end(&mut text)
        .context("reading stdin")?;

    output::finish(&secrets::blank_bytes(&text))
}
