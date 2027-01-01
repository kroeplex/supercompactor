//! What commands print.

use std::io;
use std::io::Write as _;
use std::process::ExitCode;

use anyhow::Context as _;
use supercompactor::secrets;
use supercompactor::store::Appended;

/// JSON with an escape for the delete character and each one that isn't ASCII, as some of them end
/// a line for some programs.
fn escape(json: &str) -> String {
    let mut escaped = String::with_capacity(json.len());

    for character in json.chars() {
        if character.is_ascii() && character != '\x7f' {
            escaped.push(character);
        } else {
            for unit in character.encode_utf16(&mut [0; 2]) {
                escaped.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }

    escaped
}

/// This JSON as a command prints it, with secrets blanked and a newline at its end.
pub fn render_json(json: &str) -> String {
    escape(&secrets::blank(json)) + "\n"
}

/// Writes this to stdout, and gives the exit status of a command that's done with that.
pub fn finish(output: &[u8]) -> anyhow::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(output)
        .and_then(|()| stdout.flush())
        .context("writing to stdout")?;

    Ok(ExitCode::SUCCESS)
}

/// Prints the cursor after records that were added. They're in the store then, so that whatever
/// else went wrong is only said on stderr.
pub fn finish_append(appended: &Appended) -> anyhow::Result<ExitCode> {
    for problem in &appended.problems {
        eprintln!("supercompactor: {problem}");
    }

    finish(format!("{}\n", appended.cursor).as_bytes())
}
