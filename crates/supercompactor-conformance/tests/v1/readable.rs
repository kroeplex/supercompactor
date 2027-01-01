//! `claude-code readable` says whether sessions may be read, for a program that's about to.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::record;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;

use crate::computer;
use crate::computer::Computer;

/// What a command says of a session: whether all of it may be read, from when on it may be, and
/// whether a stopped reply is still in its context.
type Answer = (Option<bool>, Option<String>, Option<bool>);

/// Adds a stopped reply to the session, which nothing has recorded.
fn stop(computer: &Computer<'_>) {
    let stopped = session::stopped("r1", "12:04");

    computer
        .session
        .write(&[computer::entries(), vec![stopped]].concat());
}

/// Has a person clear the session, and gives the time of that.
fn clear(computer: &Computer<'_>) -> String {
    assert!(computer.store.has_change("local_1"));
    computer.store.decide("clear", &[]).assert_code(0);

    let times = computer.store.read_field("time", &[]);
    let time = times.last().and_then(|time| time.as_str());

    time.expect("a clear has a time").to_owned()
}

fn ask(computer: &Computer<'_>) -> Answer {
    let answer = computer.readable(&["local_1", "--json"]).json()[0].clone();

    (
        answer["readable"].as_bool(),
        answer["since"].as_str().map(str::to_owned),
        answer["in_context"].as_bool(),
    )
}

/// Every file in this directory and those in it, and what's in each.
pub fn read_files(directory: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let entries = std::fs::read_dir(directory).expect("listing a directory");

    entries
        .map(|entry| entry.expect("listing a directory").path())
        .flat_map(|path| {
            if path.is_dir() {
                read_files(&path)
            } else {
                let contents = std::fs::read(&path).expect("reading a file");

                BTreeMap::from([(path, contents)])
            }
        })
        .collect()
}

/// A script may look at the exit status alone, so it's that of the worst answer.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn readable_answers_for_each_session_and_ends_with_the_worst() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        stop(&computer);
        clear(&computer);
        Session::new(harness, "local_2", &[session::prompt("p2", "12:00", "Hi")]);
        Session::new(harness, "local_3", &[session::stopped("r3", "12:04")]);

        let (cleared, free, held, unknown) = ("local_1", "local_2", "local_3", "local_4");

        for (sessions, code, readable) in [
            (&[free][..], 0, &[Some(true)][..]),
            (&[cleared, free], 4, &[Some(false), Some(true)]),
            (
                &[cleared, held, free],
                3,
                &[Some(false), Some(false), Some(true)],
            ),
            (&[unknown, held, free], 1, &[None, Some(false), Some(true)]),
        ] {
            let finished = computer.readable(&[sessions, &["--json"]].concat());
            let answers = finished.json();
            let answers = answers.as_array().expect("the answers are an array");

            finished.assert_code(code);

            for (answer, session) in answers.iter().zip(sessions) {
                assert_eq!(answer["session"], *session);
                assert_eq!(answer["reason"].is_null(), answer["readable"] == true);
                assert_eq!(answer["since"].is_string(), *session == cleared);
            }

            let given: Vec<Option<bool>> = answers
                .iter()
                .map(|answer| answer["readable"].as_bool())
                .collect();

            assert_eq!(given, readable);
        }
    });
}

/// Without `--json`, each session has a line.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn readable_says_why_not_all_of_a_session_may_be_read() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let look = || {
            let finished = computer.readable(&["local_1"]);

            finished.text().trim_end().to_owned()
        };

        assert_eq!(look(), "local_1: yes");

        stop(&computer);

        assert_eq!(
            look(),
            "local_1: no, it was stopped at 2026-12-01T12:04:00Z, and nobody has cleared that"
        );

        let since = clear(&computer);

        assert_eq!(
            look(),
            format!(
                "local_1: in part, only what came since a person cleared it at {since}, but for a \
                 compaction's summary"
            )
        );

        // A person who looks for a reply that was stopped then would find none.
        let transcript =
            std::fs::read_to_string(computer.session.path()).expect("reading a transcript");
        computer.write(&format!("{transcript}{{\"type\": \n"));

        assert_eq!(
            look(),
            "local_1: no, a line from about 2026-12-01T12:04:00Z is a stopped reply or could be \
             one, and nobody has cleared that"
        );

        // A clear covers the reply too, so a person has to hear of that.
        let stopped = record::lines(&[session::stopped("r2", "12:06")]);
        computer.write(&format!("{transcript}{{\"type\": \n{stopped}"));

        assert_eq!(
            look(),
            "local_1: no, it was stopped at 2026-12-01T12:06:00Z, and nobody has cleared that"
        );
    });
}

/// What a person decided is only in the store, and so is that holding is on, as another computer
/// can have recorded it. A program may have been started without the variable that names it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn readable_cant_tell_without_a_store() {
    Harness::test(|harness| {
        let _computer = Computer::new(harness);

        for arguments in [&["--store", "elsewhere"][..], &[]] {
            let command = ["claude-code", "readable", "local_1", "local_2", "--json"];
            let finished = harness.run(&[&command, arguments].concat());

            finished.assert_code(1);

            let answers = finished.json();
            let answers = answers.as_array().expect("the answers are an array");

            assert_eq!(answers.len(), 2);

            for answer in answers {
                assert!(answer["readable"].is_null(), "{answer}");
                assert!(answer["reason"].is_string(), "{answer}");
            }
        }
    });
}

/// What's printed can end up anywhere.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn readable_blanks_a_key() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let key = format!("AKIA{}", "A".repeat(16));

        for arguments in [&[key.as_str()][..], &[&key, "--json"]] {
            let finished = computer.readable(arguments);

            finished.assert_code(1);
            assert!(!finished.text().contains(&key), "{}", finished.text());
        }
    });
}

/// A clear lets a program read what comes after it, but the model still reads the stopped reply
/// until a rewind undoes it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn readable_says_since_when_and_whether_the_stop_is_in_context() {
    Harness::test(|harness| {
        let mut computer = Computer::new(harness);

        assert_eq!(ask(&computer), (Some(true), None, Some(false)));

        stop(&computer);

        assert_eq!(ask(&computer), (Some(false), None, Some(true)));

        // A line that can't be read could be a stop too, which makes no difference here.
        let stopped =
            std::fs::read_to_string(computer.session.path()).expect("reading a transcript");
        computer.write(&format!("{stopped}{{\"type\": \n"));

        assert_eq!(ask(&computer), (Some(false), None, Some(true)));

        computer.write(&stopped);
        let since = Some(clear(&computer));

        assert_eq!(ask(&computer), (Some(false), since.clone(), Some(true)));

        let instead = session::prompt("p2", "12:05", "Go on");
        computer
            .session
            .start_transcript("t2", &[computer::entries(), vec![instead]].concat());

        assert_eq!(ask(&computer), (Some(false), since, Some(false)));

        // A line that can't be read could be anything.
        let transcript =
            std::fs::read_to_string(computer.session.path()).expect("reading a transcript");
        computer.write(&(transcript + "{\"type\": \n"));

        assert_eq!(ask(&computer), (Some(false), None, None));
    });
}

/// A rewind of the session does nothing about a subagent's stopped reply, and needn't.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn readable_counts_no_subagents_stop_as_in_context() {
    for (entry, case) in [
        (session::stopped("r1", "12:04"), "a stopped reply"),
        (
            record::with(
                session::stopped("r1", "12:04"),
                &serde_json::json!({"uuid": null}),
            ),
            "one that could be",
        ),
    ] {
        Harness::test(|harness| {
            let computer = Computer::new(harness);
            computer.session.write_subagent("agent-1", &[entry]);

            assert_eq!(ask(&computer), (Some(false), None, Some(false)), "{case}");
        });
    }
}

/// A program may ask at any time, and it isn't a scan.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn readable_changes_no_file_of_the_store() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        stop(&computer);
        let before = read_files(computer.store.path());

        computer.readable(&["local_1"]).assert_code(3);

        assert!(before.len() > 1);
        assert!(read_files(computer.store.path()) == before);
    });
}
