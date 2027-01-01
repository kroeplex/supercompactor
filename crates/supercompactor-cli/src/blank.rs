//! `blank`: for other programs that pass on text, such as a transcript's.

use std::io;
use std::io::Read as _;
use std::io::Write as _;
use std::process::ExitCode;

use anyhow::Context as _;
use supercompactor::secrets;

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

    let mut output = io::stdout().lock();
    output
        .write_all(&secrets::blank_bytes(&text))
        .and_then(|()| output.flush())
        .context("writing to stdout")?;

    Ok(ExitCode::SUCCESS)
}
