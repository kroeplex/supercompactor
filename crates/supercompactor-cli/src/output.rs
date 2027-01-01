//! What commands print.

use std::io;
use std::io::Write as _;
use std::process::ExitCode;

use anyhow::Context as _;

/// Writes this to stdout, and gives the exit status of a command that's done with that.
pub fn finish(output: &[u8]) -> anyhow::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(output)
        .and_then(|()| stdout.flush())
        .context("writing to stdout")?;

    Ok(ExitCode::SUCCESS)
}
