//! `claude-code readable` says whether sessions may be read, for a program that's about to.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;

use crate::computer;
use crate::computer::Computer;

/// Adds a stopped reply to the session, which nothing has recorded.
fn stop(computer: &Computer<'_>) {
    let stopped = session::stopped("r1", "12:04");

    computer
        .session
        .write(&[computer::entries(), vec![stopped]].concat());
}

/// It's the worst answer that counts: no telling before no, and no before yes.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn readable_answers_for_each_session_and_ends_with_the_worst() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        Session::new(harness, "local_2", &[session::prompt("p2", "12:00", "Hi")]);
        stop(&computer);

        let read = |sessions: &[&str]| {
            let finished = computer.readable(&[sessions, &["--json"]].concat());
            let answers = finished.json();
            let answers = answers.as_array().expect("the answers are an array");

            for (answer, session) in answers.iter().zip(sessions) {
                assert_eq!(answer["session"], *session);
                assert_eq!(answer["reason"].is_null(), answer["readable"] == true);
            }

            let readable: Vec<Option<bool>> = answers
                .iter()
                .map(|answer| answer["readable"].as_bool())
                .collect();

            (finished, readable)
        };

        let (finished, readable) = read(&["local_2"]);
        finished.assert_code(0);
        assert_eq!(readable, [Some(true)]);

        let (finished, readable) = read(&["local_1", "local_2"]);
        finished.assert_code(3);
        assert_eq!(readable, [Some(false), Some(true)]);

        let (finished, readable) = read(&["local_3", "local_1", "local_2"]);
        finished.assert_code(1);
        assert_eq!(readable, [None, Some(false), Some(true)]);

        // Without --json, there's a line for each.
        let finished = computer.readable(&["local_2", "local_1"]);
        let lines: Vec<&str> = finished.text().lines().collect();

        finished.assert_code(3);
        assert_eq!(
            lines,
            [
                "local_2: yes",
                "local_1: no, it was stopped at 2026-12-01T12:04:00Z, and nobody has cleared that"
            ]
        );
    });
}

/// Without a store, there's no telling what a person decided, so a stop counts for good.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn readable_goes_by_the_transcripts_and_the_setting_without_a_store() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        let ask = || harness.run(&["claude-code", "readable", "local_1"]);

        ask().assert_code(0);
        stop(&computer);

        assert!(computer.store.has_change("local_1"));
        computer.store.decide("clear", &[]).assert_code(0);

        computer.readable(&["local_1"]).assert_code(0);
        ask().assert_code(3);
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

/// A clear lets a program read what comes after it, but the model still reads the stopped reply until
/// a rewind undoes it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn readable_says_since_when_and_whether_the_stop_is_in_context() {
    Harness::test(|harness| {
        let mut computer = Computer::new(harness);
        let ask = |computer: &Computer<'_>| {
            let answer = computer.readable(&["local_1", "--json"]).json()[0].clone();

            (
                answer["readable"] == true,
                answer["since"].as_str().map(str::to_owned),
                answer["in_context"].as_bool(),
            )
        };

        assert_eq!(ask(&computer), (true, None, Some(false)));

        stop(&computer);

        assert_eq!(ask(&computer), (false, None, Some(true)));

        // A line that can't be read could be a stop too, which makes no difference here.
        let stopped =
            std::fs::read_to_string(computer.session.path()).expect("reading a transcript");
        computer.write(&format!("{stopped}{{\"type\": \n"));

        assert_eq!(ask(&computer), (false, None, Some(true)));

        computer.write(&stopped);

        assert!(computer.store.has_change("local_1"));
        computer.store.decide("clear", &[]).assert_code(0);
        let cleared = ask(&computer);
        let times = computer.store.read_field("time", &[]);
        let since = times
            .last()
            .and_then(|time| time.as_str())
            .map(str::to_owned);

        assert_eq!(cleared, (true, since.clone(), Some(true)));
        assert_eq!(
            computer.readable(&["local_1"]).text().trim_end(),
            format!(
                "local_1: yes, what came since {}",
                since.as_ref().expect("a clear has a time")
            )
        );

        let instead = session::prompt("p2", "12:05", "Go on");
        computer
            .session
            .start_transcript("t2", &[computer::entries(), vec![instead]].concat());

        assert_eq!(ask(&computer), (true, since, Some(false)));

        // A line that can't be read could be anything.
        let transcript =
            std::fs::read_to_string(computer.session.path()).expect("reading a transcript");
        computer.write(&(transcript + "{\"type\": \n"));

        assert_eq!(ask(&computer), (false, None, None));
    });
}

/// A program may ask at any time, also where it can't write to the store.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn readable_records_nothing() {
    Harness::test(|harness| {
        let computer = Computer::new(harness);
        stop(&computer);
        let before = computer.store.git(&["rev-parse", "HEAD"]);

        computer.readable(&["local_1"]).assert_code(3);

        assert_eq!(computer.store.git(&["rev-parse", "HEAD"]), before);
    });
}
