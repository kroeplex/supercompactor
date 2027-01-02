//! What the program does with a store, where the Python does something else, so that the suite can't
//! ask for it, or where the suite's tests need a command that the program doesn't have yet.
#![cfg(unix)]

use std::collections::BTreeSet;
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

/// `name`, to work on the store in `directory` with the git there. It gets none of this computer's
/// own settings.
fn command(directory: &Path, name: &str, arguments: &[&str]) -> Command {
    let mut path = directory.join("bin").into_os_string();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());

    let mut command = Command::new(name);
    command
        .args(arguments)
        .current_dir(directory)
        .env_clear()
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

/// What `command` prints, and what it says on stderr.
fn succeed(command: Command) -> (String, String) {
    let finished = run(command);

    assert!(finished.status.success(), "{finished:?}");

    (
        String::from_utf8(finished.stdout).unwrap(),
        String::from_utf8(finished.stderr).unwrap(),
    )
}

/// Makes a store in `directory`.
fn make_store(directory: &Path) {
    let made = run(program(directory, &["init", "store"]));

    assert!(made.status.success(), "{made:?}");
}

/// Runs this command of git in the store.
fn git(directory: &Path, arguments: &[&str]) {
    let done = run(command(
        directory,
        "git",
        &[&["-C", "store"], arguments].concat(),
    ));

    assert!(done.status.success(), "{done:?}");
}

/// Commits `log` as the log of this subject, whatever is in it.
fn commit_log_of(directory: &Path, subject: &str, log: &str) {
    let of_subject = directory.join("store").join(subject);

    std::fs::create_dir_all(&of_subject).unwrap();
    std::fs::write(of_subject.join("log.jsonl"), log).unwrap();

    git(directory, &["add", "--all"]);
    git(directory, &["commit", "--allow-empty", "--message=Log"]);
}

/// Commits `log` as the log of `alpha`, whatever is in it.
fn commit_log(directory: &Path, log: &str) {
    commit_log_of(directory, "alpha", log);
}

/// Commits a log of `beta` that says since when sessions are held.
fn commit_switch_on(directory: &Path, since: &str) {
    let switch_on = format!(
        concat!(
            r#"{{"subject":"beta","type":"holding","topic":"holding","title":"On","text":"On.""#,
            r#","time":"2026-12-01T00:00:00Z","audience":"team","enforce_from":"{}"}}"#,
            "\n"
        ),
        since
    );

    commit_log_of(directory, "beta", &switch_on);
}

/// The log of `alpha`.
fn read_log(directory: &Path) -> String {
    std::fs::read_to_string(directory.join("store/alpha/log.jsonl")).unwrap()
}

/// The JSON of a mark on `local_1` for this reason.
fn mark(reason: &str) -> String {
    format!(
        r#"{{"subject":"alpha","type":"contaminated","topic":"notes","title":"Notes","text":"Text","time":"2026-12-01T12:00:00Z","audience":"team","session":"local_1","reason":"{reason}","state":"contaminated"}}"#
    )
}

/// A log that has the mark on `local_1` for its stop `m1`, and then a summary of the session, but
/// not since when marked sessions are held.
fn marked_log() -> String {
    let stop = r#"{"message":"m1","time":"2026-12-01T12:00:00Z","transcript":"t1"}"#;
    let marked = mark("refusal").replace(r#""state""#, &format!(r#""evidence":[{stop}],"state""#));
    let summary = concat!(
        r#"{"subject":"alpha","type":"summary","topic":"work","title":"Work","text":"Took notes.""#,
        r#","time":"2026-12-01T13:00:00Z","audience":"team""#,
        r#","source":{"session":"local_1","transcript":"t1"}}"#,
    );

    format!("{marked}\n{summary}\n")
}

/// What `contamination list` prints as JSON, by this name of `contamination`.
fn list(directory: &Path, name: &str) -> String {
    let finished = run(program(directory, &[name, "list", "--json"]));

    assert!(finished.status.success(), "{finished:?}");

    String::from_utf8(finished.stdout).unwrap()
}

/// Ada's decision to clear or to hold `local_1`, with these options too.
fn decide(directory: &Path, decision: &str, more: &[&str]) -> Command {
    let options = ["--subject", "alpha", "--session", "local_1", "--by", "Ada"];

    program(
        directory,
        &[&["contamination", decision], &options[..], more].concat(),
    )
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

/// Waits until something in `directory` has made the file `name`.
fn wait_for(directory: &Path, name: &str) {
    let deadline = Instant::now() + Duration::from_secs(60);

    while !directory.join(name).exists() {
        assert!(Instant::now() < deadline, "nothing ever made {name}");

        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Puts a git in `directory` that can be slow.
fn install_slow_git(directory: &Path) {
    std::fs::create_dir(directory.join("bin")).unwrap();
    std::fs::write(directory.join("git"), SLOW_GIT).unwrap();

    // Linux runs no file that's open for writing, and a program that another test starts can have
    // what this process writes open. So another process writes the one that's run.
    let mut install = Command::new("install");
    install
        .args(["-m", "755", "git", "bin/git"])
        .current_dir(directory);

    assert!(run(install).status.success());
}

/// Kills an append while git does `slow` for it, and makes another one.
fn kill_append(slow: &str) {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    install_slow_git(directory);
    make_store(directory);

    let mut killed = start_append(directory, "first", slow);

    wait_for(directory, "started");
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

/// Writes a session with these stopped replies.
fn write_stops(directory: &Path, stops: &[&str]) {
    let stop = |id: &&str| {
        format!(
            r#"{{"type":"assistant","uuid":"{id}","timestamp":"2026-12-01T12:00:00Z","message":{{"role":"assistant","content":[],"stop_reason":"refusal"}}}}"#
        ) + "\n"
    };
    let (records, projects) = (directory.join("records/a/b"), directory.join("projects/p"));

    std::fs::create_dir_all(&records).unwrap();
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::write(
        records.join("local_1.json"),
        r#"{"sessionId":"local_1","cliSessionId":"t1"}"#,
    )
    .unwrap();
    std::fs::write(
        projects.join("t1.jsonl"),
        stops.iter().map(stop).collect::<String>(),
    )
    .unwrap();
}

/// Scans that session, and has this script told of new stops.
fn scan(directory: &Path, script: &str) -> Command {
    let listener = format!("sh -c '{script}'");

    program(
        directory,
        &[
            "contamination",
            "scan",
            "--subject=alpha",
            "--session=local_1",
            "--sessions-dir=records",
            "--projects-dir=projects",
            "--on-contamination",
            &listener,
        ],
    )
}

/// Starts to scan that session, and has this script told of new stops. `slow` is the command of
/// git that's slow.
fn start_scan(directory: &Path, script: &str, slow: &str) -> Child {
    let mut scan = scan(directory, script);
    scan.env(SLOW, slow).stdout(Stdio::null());

    process::start(&mut scan).unwrap()
}

/// Adds what a command is told to a file, on a line.
const TELL: &str = "cat >> told; echo >> told";

/// How many stops each told mark had.
fn told(directory: &Path) -> Vec<usize> {
    let told = std::fs::read_to_string(directory.join("told")).unwrap_or_default();

    told.lines()
        .map(|line| {
            let (_, count) = line.split_once(r#""count":"#).unwrap();

            count.split(',').next().unwrap().parse().unwrap()
        })
        .collect()
}

/// Before the mark is in the store, nothing but the notice says that there's something to tell, and
/// from then on, nothing but the notice says that nobody was told.
#[test]
fn scan_tells_of_a_stop_that_a_killed_one_recorded_or_was_about_to() {
    // Git updates the branch, and then the files. The last is killed while it tells of the stop.
    for (slow, script) in [
        ("update-ref", TELL),
        ("checkout", TELL),
        ("", "touch started; sleep 2"),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let directory = directory.path();

        install_slow_git(directory);
        make_store(directory);
        write_stops(directory, &["m1"]);

        let mut killed = start_scan(directory, script, slow);

        wait_for(directory, "started");
        killed.kill().unwrap();
        killed.wait().unwrap();

        assert_eq!(told(directory), [0; 0], "{slow}");

        for _ in 0..2 {
            assert!(
                start_scan(directory, TELL, "").wait().unwrap().success(),
                "{slow}"
            );
            assert_eq!(told(directory), [1], "{slow}");
        }
    }
}

/// The first one has to leave the notice of the second, which it knows nothing of.
#[test]
fn scan_tells_of_a_stop_that_comes_while_another_one_tells() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    make_store(directory);
    write_stops(directory, &["m1"]);

    let slow = format!("touch started; sleep 1; {TELL}");
    let mut first = start_scan(directory, &slow, "");

    wait_for(directory, "started");
    write_stops(directory, &["m1", "m2"]);

    assert!(start_scan(directory, TELL, "").wait().unwrap().success());
    assert!(first.wait().unwrap().success());
    assert!(told(directory).contains(&2), "{:?}", told(directory));
}

/// What it looks at again has to be what it adds to.
#[test]
fn scan_records_a_stop_once_if_another_one_finds_it_meanwhile() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    install_slow_git(directory);
    make_store(directory);
    write_stops(directory, &["m1"]);

    assert!(start_scan(directory, TELL, "").wait().unwrap().success());

    write_stops(directory, &["m1", "m2"]);

    let mut first = start_scan(directory, TELL, "cat-file");

    // It reads the log twice, and the second time is with the store locked.
    wait_for(directory, "started");
    std::fs::remove_file(directory.join("started")).unwrap();
    wait_for(directory, "started");

    assert!(start_scan(directory, TELL, "").wait().unwrap().success());
    assert!(first.wait().unwrap().success());

    let log = std::fs::read_to_string(directory.join("store/alpha/log.jsonl")).unwrap();

    assert_eq!(log.lines().count(), 2, "{log}");
}

/// What's due needs only the store, and the mark doesn't depend on the notice.
#[test]
fn scan_tells_and_marks_even_if_the_other_cant_be_done() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    make_store(directory);
    write_stops(directory, &["m1"]);

    let failed = start_scan(directory, "exit 1", "").wait().unwrap();

    assert!(failed.success());

    let transcript = directory.join("projects/p/t1.jsonl");
    std::fs::rename(&transcript, directory.join("moved")).unwrap();

    assert!(!start_scan(directory, TELL, "").wait().unwrap().success());
    assert_eq!(told(directory), [1]);

    // Nor does it need that anything can be added.
    std::fs::rename(directory.join("moved"), &transcript).unwrap();
    write_stops(directory, &["m1", "m2"]);

    let failed = start_scan(directory, "exit 1", "").wait().unwrap();

    assert!(failed.success());

    let lock = directory.join("store/.git/HEAD.lock");
    std::fs::write(&lock, "").unwrap();
    write_stops(directory, &["m1", "m2", "m3"]);

    assert!(!start_scan(directory, TELL, "").wait().unwrap().success());
    assert_eq!(told(directory), [1, 2]);

    std::fs::remove_file(lock).unwrap();

    // Now no notice can be kept.
    write_stops(directory, &["m1", "m2", "m3", "m4"]);

    let notices = directory.join("store/.git/supercompactor-notices");
    std::fs::rename(&notices, directory.join("notices")).unwrap();
    std::fs::write(&notices, "").unwrap();

    assert!(start_scan(directory, TELL, "").wait().unwrap().success());
    assert_eq!(told(directory), [1, 2, 4]);

    let log = std::fs::read_to_string(directory.join("store/alpha/log.jsonl")).unwrap();

    assert_eq!(log.lines().count(), 3);
}

/// What `turns` prints of that session.
fn read_turns(directory: &Path) -> Command {
    program(
        directory,
        &[
            "claude-code",
            "turns",
            "local_1",
            "--sessions-dir=records",
            "--projects-dir=projects",
        ],
    )
}

/// A machine without the setting has to hold a new subject's stopped session too, before the stop
/// is recorded and after.
#[test]
fn turns_holds_a_stopped_session_if_any_log_says_that_holding_is_on() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();
    let is_held = || succeed(read_turns(directory)).0.starts_with("[flagged");

    make_store(directory);
    write_stops(directory, &["m1"]);

    assert!(!is_held());

    commit_switch_on(directory, "2026-12-01T00:00:00Z");

    assert!(is_held());

    let scanned = start_scan(directory, TELL, "").wait().unwrap();

    assert!(scanned.success());
    assert!(is_held());

    // The Python goes by this log alone.
    let log = read_log(directory);

    assert!(
        log.contains(r#""enforce_from":"2026-12-01T00:00:00Z""#),
        "{log}"
    );
}

/// The Python marks a session on a machine without the setting, and says nothing of since when.
#[test]
fn list_and_snapshot_hold_a_marked_session_if_any_log_says_that_holding_is_on() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    let look = || {
        let of_alpha = |command: &[&str]| {
            succeed(program(
                directory,
                &[command, &["--subject=alpha"]].concat(),
            ))
            .0
        };

        (
            of_alpha(&["contamination", "list"]).contains("held"),
            of_alpha(&["snapshot"]).contains("Took notes"),
        )
    };

    make_store(directory);
    commit_log(directory, &marked_log());

    assert_eq!(look(), (false, true));

    commit_switch_on(directory, "2026-12-01T00:00:00Z");

    assert_eq!(look(), (true, false));
}

/// Another subject's log that can't be read could say an earlier time. That holds every marked
/// session here, and the subject's own log still gets the time that's known, for the Python.
#[test]
fn commands_say_if_another_log_leaves_since_when_open() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    let run = |mut command: Command| {
        command.env("SUPERCOMPACTOR_ENFORCE_FLAGS_FROM", "2026-12-01");
        commit_log(directory, &marked_log());

        succeed(command).1
    };

    make_store(directory);
    write_stops(directory, &["m1"]);

    let assert_says = |command: Command| {
        let called = format!("{command:?}");
        let error = run(command);

        assert!(
            error.contains("every mark holds its session: line 1 of beta/log.jsonl"),
            "{called}: {error}"
        );
    };

    for commit_unreadable in [
        (|directory| commit_log_of(directory, "beta", "{\n")) as fn(&Path),
        |directory| commit_switch_on(directory, "soon"),
    ] {
        commit_unreadable(directory);

        for command in [
            program(directory, &["contamination", "list", "--subject=alpha"]),
            program(directory, &["snapshot", "--subject=alpha"]),
        ] {
            assert_says(command);
        }

        for command in [
            scan(directory, TELL),
            decide(directory, "hold", &[]),
            decide(directory, "clear", &[]),
        ] {
            assert_says(command);

            let log = read_log(directory);

            assert!(
                log.contains(r#""enforce_from":"2026-12-01T00:00:00Z""#),
                "{log}"
            );
        }
    }

    // A broken line could be a mark on this session, so then `turns` only says that.
    assert_says(read_turns(directory));
}

/// Programs from before marks had reasons take every mark for a stopped reply's.
#[test]
fn flag_list_has_only_stopped_replies_by_the_early_names() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    let count = |text: &str, part: &str| text.matches(part).count();

    make_store(directory);
    commit_log(
        directory,
        &format!("{}\n{}\n", mark("refusal"), mark("leaked_key")),
    );

    let (current, early) = (list(directory, "contamination"), list(directory, "flag"));

    assert_eq!(count(&current, r#""since""#), 2);
    assert_eq!(count(&current, "flagged"), 0);
    assert_eq!(count(&early, r#""since""#), 1);
    assert_eq!(count(&early, "contaminated"), 0);
}

/// Each machine's holds are told apart by its branch.
#[test]
fn hold_names_the_branch_it_is_on() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    make_store(directory);
    commit_log(directory, &format!("{}\n", mark("refusal")));
    git(directory, &["branch", "-m", "laptop"]);

    let held = run(decide(directory, "hold", &[]));

    assert!(held.status.success(), "{held:?}");

    let log = std::fs::read_to_string(directory.join("store/alpha/log.jsonl")).unwrap();

    assert!(log.contains(r#" Ada on laptop","time":"#), "{log}");
}

/// Two with one name would be one hold, which a clear that knows of the first then ends too.
#[test]
fn hold_differs_from_one_that_is_just_being_made() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    // Both holds are written a second after such a mark, unless one knows of the other.
    let ahead = mark("refusal").replace("2026-", "2999-");

    install_slow_git(directory);
    make_store(directory);
    commit_log(directory, &format!("{ahead}\n"));

    let mut first = decide(directory, "hold", &[]);
    first.env(SLOW, "update-ref").stdout(Stdio::null());
    let mut first = process::start(&mut first).unwrap();

    wait_for(directory, "started");

    let second = run(decide(directory, "hold", &[]));

    assert!(first.wait().unwrap().success());
    assert!(second.status.success(), "{second:?}");

    let log = std::fs::read_to_string(directory.join("store/alpha/log.jsonl")).unwrap();
    let holds: BTreeSet<&str> = log
        .lines()
        .skip(1)
        .filter_map(|line| line.rsplit_once(r#""message":""#))
        .filter_map(|(_, rest)| rest.split_once(" Ada on "))
        .map(|(time, _)| time)
        .collect();

    assert_eq!(holds.len(), 2, "{log}");
}

/// A person who holds a session expects it to be held.
#[test]
fn hold_says_if_nothing_is_held_yet() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    let log = format!("{}\n", mark("refusal"));

    let warning = |decision: &str, setting: &str| {
        let mut command = decide(directory, decision, &[]);
        command.env("SUPERCOMPACTOR_ENFORCE_FLAGS_FROM", setting);

        commit_log(directory, &log);
        let finished = run(command);

        assert!(finished.status.success(), "{finished:?}");

        String::from_utf8(finished.stderr).unwrap()
    };

    make_store(directory);

    assert!(warning("hold", "").contains("nothing is held yet"));
    assert_eq!(warning("clear", ""), "");
    assert_eq!(warning("hold", "2026-12-01T00:00:00Z"), "");

    // Another subject's log says since when.
    commit_switch_on(directory, "2026-12-01T00:00:00Z");

    assert_eq!(warning("hold", ""), "");
}

/// A session can have a mark for each of several reasons, and a person decides on one of them.
#[test]
fn clear_ends_only_the_mark_that_it_names() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    make_store(directory);
    commit_log(
        directory,
        &format!("{}\n{}\n", mark("refusal"), mark("leak")),
    );

    assert_eq!(run(decide(directory, "clear", &[])).status.code(), Some(1));

    let cleared = run(decide(directory, "clear", &["--reason", "leak"]));

    assert!(cleared.status.success(), "{cleared:?}");

    let again = run(decide(directory, "clear", &["--reason", "leak"]));
    let other = run(decide(directory, "clear", &["--reason", "refusal"]));

    assert_eq!(again.status.code(), Some(1));
    assert!(other.status.success(), "{other:?}");
}

/// A program lets a person decide on what its list showed them. Another machine can have recorded
/// a stop before the latest one it showed.
#[test]
fn clear_and_hold_refuse_if_the_mark_is_not_as_it_was_seen() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    let digest = || {
        let list = list(directory, "contamination");
        let (_, digest) = list.split_once(r#""digest": ""#).unwrap();

        digest.split('"').next().unwrap().to_owned()
    };
    let seen = mark("refusal");
    let unseen = seen.replace("T12:00:00Z", "T11:00:00Z");

    make_store(directory);
    commit_log(directory, &format!("{seen}\n"));
    let before = digest();
    commit_log(directory, &format!("{unseen}\n{seen}\n"));
    let after = digest();

    for decision in ["clear", "hold"] {
        let refused = run(decide(directory, decision, &["--seen", &before]));

        assert_eq!(refused.status.code(), Some(1), "{refused:?}");
    }

    let cleared = run(decide(directory, "clear", &["--seen", &after]));

    assert!(cleared.status.success(), "{cleared:?}");
}

#[test]
fn status_goes_on_past_what_isnt_a_subjects() {
    let directory = tempfile::tempdir().unwrap();
    let states = directory.path().join("states");
    make_store(directory.path());

    for name in ["alpha", "docs.site", "notes.txt"] {
        std::fs::create_dir_all(states.join(name)).unwrap();
    }

    std::fs::write(
        states.join("docs.site/driver.yaml"),
        "audience: {team: T}\n",
    )
    .unwrap();

    let arguments = ["status", "--json", "--roll-at", "1", "--states", "states"];
    let output = run(program(directory.path(), &arguments));
    let printed = String::from_utf8(output.stdout).unwrap();

    assert!(output.status.success());
    assert_eq!(printed.matches(r#""subject":"#).count(), 1, "{printed}");
    assert!(printed.contains(r#""subject": "alpha""#), "{printed}");
    assert!(printed.contains(r#""roll": false"#), "{printed}");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "supercompactor: states/docs.site is skipped, as its name can't be a subject's\n"
    );
}

/// What `status --json` prints with these options, and its exit status.
fn print_status(directory: &Path, options: &[&str]) -> (String, Option<i32>) {
    let arguments = [&["status", "--json", "--states", "states"], options].concat();
    let output = run(program(directory, &arguments));

    (
        String::from_utf8(output.stdout).unwrap(),
        output.status.code(),
    )
}

/// How many marks hold their session, by what `status` printed.
fn count_held(printed: &str) -> usize {
    let statuses: serde_json::Value = serde_json::from_str(printed).unwrap();
    let statuses = statuses.as_array().unwrap();

    statuses
        .iter()
        .flat_map(|status| status["marks"].as_array().unwrap())
        .filter(|mark| mark["held"] == true)
        .count()
}

/// Has `alpha` be the subject of `local_1`, whose transcript has these lines.
fn add_session(directory: &Path, lines: &[&str]) {
    let records = if cfg!(target_os = "macos") {
        "Library/Application Support"
    } else {
        ".config"
    };

    for (path, text) in [
        (
            format!("{records}/Claude/claude-code-sessions/a/b/local_1.json"),
            r#"{"sessionId": "local_1", "cliSessionId": "t1"}"#.to_owned(),
        ),
        (
            ".claude/projects/p/t1.jsonl".to_owned(),
            lines.iter().map(|line| format!("{line}\n")).collect(),
        ),
        ("states/alpha/session".to_owned(), "local_1\n".to_owned()),
    ] {
        let path = directory.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

#[test]
fn status_holds_a_stopped_session_of_a_subject_without_a_log() {
    let directory = tempfile::tempdir().unwrap();
    make_store(directory.path());

    // Only the log of another subject says that stopped sessions are held.
    let switch_on = r#"{"time":"2026-12-01T00:00:00Z","subject":"beta","type":"holding","topic":"holding","title":"On","text":"On.","audience":"team","enforce_from":"2026-12-01T00:00:00Z"}"#;
    std::fs::create_dir_all(directory.path().join("store/beta")).unwrap();
    std::fs::write(
        directory.path().join("store/beta/log.jsonl"),
        format!("{switch_on}\n"),
    )
    .unwrap();
    git(directory.path(), &["add", "--all"]);
    git(directory.path(), &["commit", "--message=Log"]);

    let stop = r#"{"type": "assistant", "uuid": "m1", "timestamp": "2026-12-02T12:00:00Z", "message": {"stop_reason": "refusal"}}"#;
    add_session(directory.path(), &[stop]);

    for options in [&[][..], &["--subject", "alpha"], &["--all"]] {
        let (printed, status) = print_status(directory.path(), options);

        assert_eq!(status, Some(0));
        assert_eq!(count_held(&printed), 1, "{printed}");
    }
}

#[test]
fn status_goes_by_the_marks_of_subjects_it_doesnt_show() {
    let directory = tempfile::tempdir().unwrap();
    make_store(directory.path());
    let switch_on = r#"{"time":"2026-12-01T00:00:00Z","subject":"alpha","type":"holding","topic":"holding","title":"On","text":"On.","audience":"team","enforce_from":"2026-12-01T00:00:00Z"}"#;
    let evidence = r#""state":"contaminated","evidence":[{"message":"m9","time":"2026-12-01T12:00:00Z","transcript":"t1"}]"#;
    let mark = mark("refusal").replace(r#""state":"contaminated""#, evidence);
    commit_log(directory.path(), &format!("{switch_on}\n{mark}\n"));
    add_session(directory.path(), &[]);

    // `gamma` is about the same session.
    std::fs::rename(
        directory.path().join("states/alpha"),
        directory.path().join("states/gamma"),
    )
    .unwrap();

    let (printed, _) = print_status(directory.path(), &["--subject", "gamma"]);

    assert_eq!(count_held(&printed), 1, "{printed}");
    assert!(printed.contains("held by a mark of alpha"), "{printed}");
}

#[test]
fn status_fails_if_theres_no_telling_which_session_is_current() {
    let directory = tempfile::tempdir().unwrap();
    let states = directory.path().join("states");
    make_store(directory.path());

    for (subject, session) in [("alpha", "local 1"), ("beta", "local_2")] {
        std::fs::create_dir_all(states.join(subject)).unwrap();
        std::fs::write(states.join(subject).join("session"), session).unwrap();
    }

    let count = |options: &[&str]| {
        let (printed, status) = print_status(directory.path(), options);

        (printed.matches(r#""subject":"#).count(), status)
    };

    assert_eq!(count(&[]), (2, Some(1)));
    assert_eq!(count(&["--subject", "beta"]), (1, Some(0)));

    // A directory that isn't there just now isn't left out either.
    std::fs::remove_dir_all(states.join("alpha")).unwrap();
    std::os::unix::fs::symlink("nowhere", states.join("alpha")).unwrap();

    assert_eq!(count(&[]), (2, Some(1)));
}

/// A program that shows what became of things goes by nothing else, so it has to hear of each
/// record, in the order that snapshot goes by. Of what's hidden, it hears only that it's there.
#[test]
fn log_prints_every_branchs_records_and_what_is_hidden_only_by_its_place() {
    let directory = tempfile::tempdir().unwrap();
    let directory = directory.path();

    let one = r#"{"time":"2026-12-01T10:00:00Z","subject":"alpha","type":"summary","topic":"one","title":"Notes","text":"Text","audience":"team"}"#;
    let two = r#"{"time":"2026-12-01T11:00:00Z","subject":"alpha","type":"summary","topic":"two","title":"Notes","text":"Text","audience":"team"}"#;
    let stopped = r#"{"time":"2026-12-01T12:01:00Z","subject":"alpha","type":"contaminated","topic":"stopped","title":"Stopped","text":"A call.","audience":"team","session":"local_1","reason":"refusal","state":"contaminated","evidence":[{"message":"m1","time":"2026-12-01T12:00:00Z","transcript":"t1"}]}"#;
    let secret = r#"{"time":"2026-12-01T13:00:00Z","subject":"alpha","type":"summary","topic":"secret","title":"Notes","text":"Text","audience":"team","source":{"transcript":"t1"}}"#;
    let unclear = r#"{"time":"soon:00:00Z","subject":"alpha","type":"summary","topic":"secret","title":"Notes","text":"Text","audience":"team","source":{"transcript":"t1"}}"#;
    let newer = r#"{"time":"2026-12-01T15:00:00Z","subject":"alpha","type":"from_the_future","password":"x"}"#;
    let newer_mark = r#"{"time":"2026-12-01T16:00:00Z","subject":"alpha","type":"contaminated","topic":"stopped","title":"Stopped","text":"New words.","audience":"team","session":"local_2","reason":"refusal","state":"newer","evidence":[{"message":"m1","time":"2026-12-01T12:00:00Z","transcript":"t1"}]}"#;

    make_store(directory);
    commit_log(
        directory,
        &[one, stopped, secret, unclear, newer, newer_mark]
            .map(|line| format!("{line}\n"))
            .concat(),
    );
    git(directory, &["checkout", "--quiet", "-b", "laptop"]);
    commit_log(directory, &format!("{one}\n{two}\n"));

    let mut command = program(directory, &["log", "--subject=alpha"]);
    command.env("SUPERCOMPACTOR_ENFORCE_FLAGS_FROM", "2026-12-01T00:00:00Z");
    let printed = run(command);

    assert!(printed.status.success(), "{printed:?}");

    // What's on both branches is there once, as the first one has it. A name is the SHA-256 of the
    // line, as other tools work it out too.
    let line = |branch: &str, line: u32, name: &str, rest: &str| {
        format!(r#"{{"subject":"alpha","branch":"{branch}","line":{line},"name":"{name}",{rest}}}"#)
    };
    let shown = |record: &str, problem: &str| {
        format!(r#""hidden":false,"record":{record},"problem":{problem}"#)
    };
    let hidden = r#""hidden":true,"record":null,"problem":null"#;
    let stand_in = r#"{"time":"2026-12-01T16:00:00Z","subject":"alpha","type":"contaminated","topic":"contaminated_refusal_local_2","title":"Stopped by the model's safeguards","text":"This mark can't be read. It may be from a newer version of supercompactor. It stands until a person clears it.","audience":"team","session":"local_2","reason":"refusal","state":"contaminated","evidence":[{"message":"m1","time":"2026-12-01T12:00:00Z","transcript":"t1"}]}"#;

    let expected = [
        line(
            "laptop",
            1,
            "f0ac1cd4d22525c990c8c4d44cba0d2504165b1620c0f7d1f39e8a9ef399f8d5",
            &shown(one, "null"),
        ),
        line(
            "laptop",
            2,
            "4a5303df104dfa123751b20b41b4e47e12438d0910d9812cd25f63287444bb5e",
            &shown(two, "null"),
        ),
        line(
            "main",
            2,
            "a1baa6cd073f42f181963cd8a4749da43daa759b2ac76036a6563736f4cac4b5",
            &shown(stopped, "null"),
        ),
        line(
            "main",
            3,
            "7972540b51765b9d31b0b628df4fb1963071fd3b1ecb17bfd35ae22051e50018",
            hidden,
        ),
        line(
            "main",
            4,
            "ce46c1eec0e9a15e4616a202adf9c4a192c54e49be6926cfc44289762751f601",
            hidden,
        ),
        line(
            "main",
            5,
            "cf11238d1af342786485df8fedbf9a275d0808f06605f2080533cd9ec5d28a36",
            &shown(
                newer,
                r#"{"field":"type","message":"isn't a type of record"}"#,
            ),
        ),
        line(
            "main",
            6,
            "f498f6039bbbb2723a1a3392010408bea7c1ecb9697fc14582c9eebc2a0b4a84",
            &shown(
                stand_in,
                r#"{"field":"state","message":"isn't contaminated, looks_clean or cleared"}"#,
            ),
        ),
    ];
    let printed = String::from_utf8(printed.stdout).unwrap();
    let printed: Vec<&str> = printed.lines().collect();

    assert_eq!(printed, expected);
}
