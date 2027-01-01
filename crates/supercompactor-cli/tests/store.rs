//! What the program does with a store, where the Python does something else, so that the suite can't
//! ask for it.
#![cfg(unix)]

use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

/// A git that takes a second before it moves a branch, and leaves a file that says so.
const SLOW_GIT: &str = r#"#!/bin/sh
PATH=${PATH#*:}
case " $* " in
  *" update-ref "*" refs/heads/"*) touch "${0%/*}/../started"; sleep 1 ;;
esac
exec git "$@"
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

/// Starts to add a question with this text.
fn start_append(directory: &Path, text: &str) -> Child {
    let input = directory.join(text);
    let record = format!(
        r#"{{"subject":"alpha","type":"needs_user","topic":"notes","title":"Notes","text":"{text}","audience":"team","action":"Answer it"}}"#
    );
    std::fs::write(&input, record).unwrap();

    program(directory, &["append"])
        .stdin(std::fs::File::open(input).unwrap())
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

/// The others can still be waited on, but a reader has to know that one is missing.
#[test]
fn needs_refs_prints_the_others_and_fails_if_one_cant_be_read() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    let made = program(directory, &["init", "store"]).status().unwrap();
    let appended = start_append(directory, "first").wait().unwrap();

    assert!(made.success());
    assert!(appended.success());

    std::fs::write(directory.join("store/.git/refs/needs/other"), "gone\n").unwrap();
    let finished = program(directory, &["needs-refs"]).output().unwrap();
    let error = String::from_utf8(finished.stderr).unwrap();

    assert_eq!(finished.status.code(), Some(1));
    assert!(finished.stdout.starts_with(b"refs/needs/main "));
    assert!(error.contains("refs/needs/other"), "{error}");
}

/// What an append started is finished even if the append is killed. So the next one waits for that,
/// rather than having the branch move while it's at work on it.
#[test]
fn append_waits_for_what_a_killed_one_left_running() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    std::fs::create_dir(directory.join("bin")).unwrap();
    std::fs::write(directory.join("bin/git"), SLOW_GIT).unwrap();
    std::fs::set_permissions(directory.join("bin/git"), Permissions::from_mode(0o755)).unwrap();

    let made = program(directory, &["init", "store"]).status().unwrap();

    assert!(made.success());

    let mut killed = start_append(directory, "first");
    let deadline = Instant::now() + Duration::from_secs(60);

    while !directory.join("started").exists() {
        assert!(Instant::now() < deadline, "git never moved the branch");

        std::thread::sleep(Duration::from_millis(10));
    }

    killed.kill().unwrap();
    killed.wait().unwrap();

    let next = start_append(directory, "second").wait().unwrap();
    let read = program(directory, &["read"]).output().unwrap();
    let read = String::from_utf8(read.stdout).unwrap();

    assert!(next.success());
    assert_eq!(read.lines().count(), 2, "{read}");
}
