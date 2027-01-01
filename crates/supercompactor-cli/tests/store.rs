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

/// `name`, to work on the store in `directory` with the git there.
fn command(directory: &Path, name: &str, arguments: &[&str]) -> Command {
    let mut path = directory.join("bin").into_os_string();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());

    let mut command = Command::new(name);
    command
        .args(arguments)
        .current_dir(directory)
        .env("SUPERCOMPACTOR_STORE", directory.join("store"))
        .env("PATH", path)
        .env("HOME", directory)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .envs(["AUTHOR", "COMMITTER"].map(|who| (format!("GIT_{who}_NAME"), "Ada")))
        .envs(["AUTHOR", "COMMITTER"].map(|who| (format!("GIT_{who}_EMAIL"), "ada@example.com")));

    command
}

/// This program, to work on the store in `directory`.
fn program(directory: &Path, arguments: &[&str]) -> Command {
    command(directory, env!("CARGO_BIN_EXE_supercompactor"), arguments)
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

/// Commits `log` as the log of `alpha`, whatever is in it.
fn commit_log(directory: &Path, log: &str) {
    std::fs::create_dir_all(directory.join("store/alpha")).unwrap();
    std::fs::write(directory.join("store/alpha/log.jsonl"), log).unwrap();

    for arguments in [&["add", "--all"][..], &["commit", "--message=Log"]] {
        let done = run(command(
            directory,
            "git",
            &[&["-C", "store"], arguments].concat(),
        ));

        assert!(done.status.success(), "{done:?}");
    }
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

/// What an append started is finished even if the append is killed. So the next one waits for that,
/// rather than having the branch or a file change while it's at work on it.
#[test]
fn append_waits_for_what_a_killed_one_left_running() {
    for slow in ["update-ref", "checkout"] {
        kill_append(slow);
    }
}

/// A snapshot that lacks something looks the same as one of a subject that has nothing to show.
#[test]
fn snapshot_says_what_it_leaves_out() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();
    let snapshot = |options: &[&str]| {
        let finished = run(program(directory, &[&["snapshot"], options].concat()));

        assert!(finished.status.success(), "{finished:?}");

        (
            String::from_utf8(finished.stdout).unwrap(),
            String::from_utf8(finished.stderr).unwrap(),
        )
    };
    let [team, others, nobody] = ["team", "others", "nobody"].map(|name| ["--audience", name]);
    let unknown = r#"{"subject":"alpha","type":"from_the_future"}"#;
    let record = |audience: &str, fields: &str| {
        format!(
            r#"{{"subject":"alpha","title":"Notes","text":"Text","time":"2026-12-01T12:00:00Z","audience":{audience},{fields}}}"#
        )
    };
    let summary = record(r#""team""#, r#""type":"summary","topic":"notes""#);
    let mark = concat!(
        r#""type":"contaminated","topic":"contaminated_refusal_local_1""#,
        r#","session":"local_1","reason":"refusal","state":"contaminated""#,
    );

    make_store(directory);
    commit_log(directory, &format!("{unknown}\n"));

    assert_eq!(
        snapshot(&team),
        (
            String::new(),
            "supercompactor: alpha: skipped 1 unknown or invalid records\n".to_owned()
        )
    );

    // With another record, the snapshot itself has the number.
    commit_log(directory, &format!("{unknown}\n{summary}\n"));

    assert!(snapshot(&team).0.contains("_Skipped 1 unknown"));
    assert_eq!(snapshot(&team).1, "");

    // This one can't be told to be for somebody else, unlike a mark for `others`.
    let unreadable = record("7", mark);

    commit_log(directory, &format!("{unreadable}\n{summary}\n"));

    assert_eq!(
        snapshot(&team).1,
        "supercompactor: alpha: the mark on local_1 isn't shown, as its audience can't be read\n"
    );
    assert_eq!(
        snapshot(&[&team[..], &["--json"]].concat()).1,
        snapshot(&team).1
    );
    assert!(snapshot(&[]).0.contains("local_1"));
    assert_eq!(snapshot(&[]).1, "");

    // A later record of the mark can be read, or a person cleared it.
    let cleared = mark.replace(r#""state":"contaminated""#, r#""state":"cleared""#);

    for later in [
        record(r#""team""#, mark),
        record(r#""others""#, mark),
        record(r#""unknown""#, &cleared),
    ] {
        commit_log(
            directory,
            &format!("{unreadable}\n{unreadable}\n{later}\n{summary}\n"),
        );

        assert_eq!(snapshot(&team).1, "", "{later}");
    }

    let key = format!("AKIA{}", "A".repeat(16));
    let named = unreadable.replace("local_1", &key);

    commit_log(directory, &format!("{named}\n{summary}\n"));

    assert!(snapshot(&team).1.contains("[redacted aws_key]"));

    let of_others = record(r#""others""#, mark);

    commit_log(directory, &format!("{of_others}\n{summary}\n"));

    assert_eq!(snapshot(&team).1, "");
    assert!(snapshot(&others).0.contains("local_1"));
    assert_eq!(snapshot(&others).1, "");
    assert_eq!(snapshot(&nobody), (String::new(), String::new()));
}
