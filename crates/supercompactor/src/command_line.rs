//! Commands that a person gives as one text, such as for an option.

use std::process::Command;

/// What's wrong with a text that's no command.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum NoCommand {
    #[error("there's no command")]
    Empty,

    #[error("a quotation mark isn't closed")]
    OpenQuote,

    #[error("nothing follows a backslash")]
    OpenEscape,
}

/// The rest of a word up to the quotation mark that closes it, where `quote` opened it. Only
/// between double ones does a backslash mean anything, before another or before `"`.
fn quoted(characters: &mut impl Iterator<Item = char>, quote: char) -> Result<String, NoCommand> {
    let mut text = String::new();
    let mut next = || characters.next().ok_or(NoCommand::OpenQuote);

    loop {
        match next()? {
            character if character == quote => break,

            '\\' if quote == '"' => {
                let escaped = next()?;

                if !matches!(escaped, '\\' | '"') {
                    text.push('\\');
                }

                text.push(escaped);
            }

            character => text.push(character),
        }
    }

    Ok(text)
}

/// The words of a text, as a shell takes it apart. Nothing in it is replaced.
fn words(text: &str) -> Result<Vec<String>, NoCommand> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut characters = text.chars();

    while let Some(character) = characters.next() {
        match character {
            ' ' | '\t' | '\r' | '\n' => words.extend(word.take()),

            '\\' => {
                let escaped = characters.next().ok_or(NoCommand::OpenEscape)?;

                word.get_or_insert_default().push(escaped);
            }

            '\'' | '"' => {
                let quoted = quoted(&mut characters, character)?;

                word.get_or_insert_default().push_str(&quoted);
            }

            _ => word.get_or_insert_default().push(character),
        }
    }

    words.extend(word);

    Ok(words)
}

/// A program with its arguments. No shell runs it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandLine {
    pub program: String,
    pub arguments: Vec<String>,
}

impl CommandLine {
    /// The command that a text is, which is taken apart as a shell does it.
    pub fn parse(text: &str) -> Result<Self, NoCommand> {
        let mut words = words(text)?.into_iter();

        Ok(Self {
            program: words.next().ok_or(NoCommand::Empty)?,
            arguments: words.collect(),
        })
    }

    /// The command, to be started.
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.arguments);

        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_takes_a_text_apart_as_a_shell_does() {
        for (text, words) in [
            ("true", vec!["true"]),
            (" run  --fast\tnow\n", vec!["run", "--fast", "now"]),
            (
                r#"sh -c 'cat >> "a b"'"#,
                vec!["sh", "-c", r#"cat >> "a b""#],
            ),
            (r#"a"b c"'d e'f"#, vec!["ab cd ef"]),
            (r#"run "" ''"#, vec!["run", "", ""]),
            (
                r#"run a\ b \" "\"\\ \n $HOME" '\n'"#,
                vec!["run", "a b", "\"", r#""\ \n $HOME"#, r"\n"],
            ),
            (r"run 'a\' b", vec!["run", r"a\", "b"]),
            ("run # no comment", vec!["run", "#", "no", "comment"]),
        ] {
            let parsed = CommandLine::parse(text).unwrap();
            let all: Vec<&str> = std::iter::once(&parsed.program)
                .chain(&parsed.arguments)
                .map(String::as_str)
                .collect();

            assert_eq!(all, words, "{text:?}");
        }
    }

    #[test]
    fn parse_refuses_what_is_no_command() {
        for (text, problem) in [
            ("", NoCommand::Empty),
            (" \n", NoCommand::Empty),
            ("run 'it", NoCommand::OpenQuote),
            (r#"run "it\""#, NoCommand::OpenQuote),
            (r"run \", NoCommand::OpenEscape),
        ] {
            assert_eq!(CommandLine::parse(text), Err(problem), "{text:?}");
        }
    }
}
