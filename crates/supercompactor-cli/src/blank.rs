//! `blank`: for other programs that pass on text, such as a transcript's.

use std::io;
use std::io::Read as _;
use std::io::Write as _;

use anyhow::Context as _;
use supercompactor::secrets;

pub fn description() -> String {
    format!(
        "Copy stdin to stdout, each key or token in a few known formats replaced by [redacted \
         <kind>]. The kinds: {}.",
        secrets::kinds().join(", ")
    )
}

pub fn run() -> anyhow::Result<()> {
    let mut text = Vec::new();
    io::stdin()
        .read_to_end(&mut text)
        .context("can't read stdin")?;

    let mut output = io::stdout().lock();
    output
        .write_all(&secrets::blank_bytes(&text))
        .and_then(|()| output.flush())
        .context("can't write to stdout")
}
