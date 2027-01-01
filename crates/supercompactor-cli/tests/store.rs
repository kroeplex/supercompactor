//! What the program does with a store, where the Python does something else, so that the suite can't
//! ask for it.
#![cfg(unix)]

use std::path::Path;
use std::process::Child;
use std::process::Command;
use std::process::Output;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

use supercompactor::process;

/// The variable that names the command of git that's to be slow.
const SLOW: &str = "SLOW";

/// A git that takes a second before it does that command, and leaves a file before that and after.
const SLOW_GIT: &str = r#"#!/bin/sh
PATH=${PATH#*:}
case " $* " in
  *" ${SLOW:-none} "*) ;;
  *) exec git "$@" ;;
esac
touch "${0%/*}/../started"
sleep 1
git "$@"
status=$?
touch "${0%/*}/../ended"
exit $status
"#;

/// This program, to work on the store in `directory` with the git there.
fn program(directory: &Path, arguments: &[&str]) -> Command {
    let mut path = directory.join("bin").into_os_string();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());

    let mut program = Command::new(env!("CARGO_BIN_EXE_supercompactor"));
    program
        .args(arguments)
        .current_dir(directory)
        .env("SUPERCOMPACTOR_STORE", directory.join("store"))
        .env("PATH", path)
        .env("HOME", directory)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .envs(["AUTHOR", "COMMITTER"].map(|who| (format!("GIT_{who}_NAME"), "Ada")))
        .envs(["AUTHOR", "COMMITTER"].map(|who| (format!("GIT_{who}_EMAIL"), "ada@example.com")));

    program
}

/// What becomes of `command`.
fn run(mut command: Command) -> Output {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());

    process::start(&mut command)
        .unwrap()
        .wait_with_output()
        .unwrap()
}

/// Makes a store in `directory`.
fn make_store(directory: &Path) {
    let made = run(program(directory, &["init", "store"]));

    assert!(made.status.success(), "{made:?}");
}

/// Starts to add a question with this text, with `slow` as the command of git that's slow.
fn start_append(directory: &Path, text: &str, slow: &str) -> Child {
    let input = directory.join(text);
    let record = format!(
        r#"{{"subject":"alpha","type":"needs_user","topic":"notes","title":"Notes","text":"{text}","audience":"team","action":"Answer it"}}"#
    );
    std::fs::write(&input, record).unwrap();

    let mut append = program(directory, &["append"]);
    append
        .env(SLOW, slow)
        .stdin(std::fs::File::open(input).unwrap())
        .stdout(Stdio::null());

    process::start(&mut append).unwrap()
}

/// The others can still be waited on, but a reader has to know that one is missing.
#[test]
fn needs_refs_prints_the_others_and_fails_if_one_cant_be_read() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    make_store(directory);

    let appended = start_append(directory, "first", "").wait().unwrap();

    assert!(appended.success());

    std::fs::write(directory.join("store/.git/refs/needs/other"), "gone\n").unwrap();
    let finished = run(program(directory, &["needs-refs"]));
    let error = String::from_utf8(finished.stderr).unwrap();

    assert_eq!(finished.status.code(), Some(1));
    assert!(finished.stdout.starts_with(b"refs/needs/main "));
    assert!(error.contains("refs/needs/other"), "{error}");
}

/// Kills an append while git does `slow` for it, and makes another one.
fn kill_append(slow: &str) {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    std::fs::create_dir(directory.join("bin")).unwrap();
    std::fs::write(directory.join("git"), SLOW_GIT).unwrap();

    // Linux runs no file that's open for writing, and a program that another test starts can have
    // what this process writes open. So another process writes the one that's run.
    let mut install = Command::new("install");
    install
        .args(["-m", "755", "git", "bin/git"])
        .current_dir(directory);

    assert!(run(install).status.success());

    make_store(directory);

    let mut killed = start_append(directory, "first", slow);
    let deadline = Instant::now() + Duration::from_secs(60);

    while !directory.join("started").exists() {
        assert!(Instant::now() < deadline, "git never did {slow}");

        std::thread::sleep(Duration::from_millis(10));
    }

    killed.kill().unwrap();
    killed.wait().unwrap();

    let next = start_append(directory, "second", "").wait().unwrap();

    assert!(next.success(), "{slow}");
    assert!(directory.join("ended").exists(), "{slow}");

    let read = run(program(directory, &["read"]));
    let read = String::from_utf8(read.stdout).unwrap();

    assert_eq!(read.lines().count(), 2, "{slow}: {read}");
}

/// What an append started is finished even if the append is killed. So the next one waits for that,
/// rather than having the branch or a file change while it's at work on it.
#[test]
fn append_waits_for_what_a_killed_one_left_running() {
    for slow in ["update-ref", "checkout"] {
        kill_append(slow);
    }
}
