//! What a person decides on a mark covers what they knew of, whatever other machines recorded and
//! whatever their clocks say.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::store::Store;

/// Two machines that share a store. Each has the mark on `local_1`, and a branch of its own.
struct Machines<'a> {
    laptop: Store<'a>,
    studio: Store<'a>,
}

impl<'a> Machines<'a> {
    fn new(harness: &'a Harness) -> Self {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let machines = Self {
            laptop: Store::on_branch(harness, "laptop"),
            studio: Store::on_branch(harness, "studio"),
        };
        machines
            .laptop
            .append(&[marks::mark("12:00", &serde_json::json!({}))]);
        machines.studio.append(&[marks::summary("other", "12:00")]);
        machines.share();

        machines
    }

    /// Gives each machine what the other one has.
    fn share(&self) {
        self.laptop.fetch(&self.studio, "studio");
        self.studio.fetch(&self.laptop, "laptop");
    }

    /// Whether the session is held, on which both machines agree.
    #[track_caller]
    fn is_held(&self) -> bool {
        let is_held = self.laptop.is_held();

        assert_eq!(self.studio.is_held(), is_held);

        is_held
    }
}

/// The mark on `local_1` with a second stop, recorded on a day of December or later.
fn next_mark(time: &str) -> serde_json::Value {
    marks::mark(
        "12:00",
        &serde_json::json!({
            "time": time,
            "evidence": [marks::stop("r1", "12:00", "t1"), marks::stop("r2", "12:05", "t1")],
        }),
    )
}

/// The digest that the list gives of the mark on `local_1`.
fn digest(store: &Store<'_>) -> String {
    let marks = store.marks();

    marks[0]["digest"]
        .as_str()
        .expect("a mark has a digest")
        .to_owned()
}

/// A stop that the person couldn't know of holds the session, whatever either clock says.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_leaves_a_stop_from_another_machine() {
    for time in ["2026-12-01T12:05:00Z", "2100-01-01T00:00:00Z"] {
        Harness::test(|harness| {
            let machines = Machines::new(harness);
            machines.studio.append(&[next_mark(time)]);
            machines.laptop.decide("clear", &[]).assert_code(0);

            assert!(!machines.laptop.is_held());

            machines.share();

            assert!(machines.is_held(), "{time}");

            machines.laptop.decide("clear", &[]).assert_code(0);
            machines.share();

            assert!(!machines.is_held(), "{time}");
        });
    }
}

/// So does a hold by another person, whichever version they have.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_leaves_a_hold_from_another_machine() {
    let by_the_python = marks::mark("12:10", &serde_json::json!({"by": "Kim"}));

    for is_new in [true, false] {
        Harness::test(|harness| {
            let machines = Machines::new(harness);

            if is_new {
                machines.studio.decide("hold", &[]).assert_code(0);
            } else {
                machines.studio.append(std::slice::from_ref(&by_the_python));
            }

            machines.laptop.decide("clear", &[]).assert_code(0);

            assert!(!machines.laptop.is_held());

            machines.share();

            assert!(machines.is_held());

            machines.studio.decide("clear", &[]).assert_code(0);
            machines.share();

            assert!(!machines.is_held());
        });
    }
}

/// A machine whose clock is ahead makes a mark that looks later than any decision for a while.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_and_hold_outrank_a_mark_from_a_clock_that_is_ahead() {
    Harness::test(|harness| {
        let machines = Machines::new(harness);
        machines.studio.append(&[next_mark("2100-01-01T00:00:00Z")]);
        machines.share();

        for (decision, state, is_held) in
            [("hold", "contaminated", true), ("clear", "cleared", false)]
        {
            machines.laptop.decide(decision, &[]).assert_code(0);
            machines.share();
            let mark = machines.studio.marks().remove(0);

            assert_eq!(machines.is_held(), is_held, "{decision}");
            assert_eq!(mark["state"], state, "{decision}");

            // Any version takes the decision for the latest record.
            let records = machines.laptop.read(&[]);
            let latest = records
                .iter()
                .filter_map(|entry| entry["record"]["time"].as_str())
                .max();
            let decided = records
                .last()
                .and_then(|entry| entry["record"]["time"].as_str());

            assert_eq!(decided, latest, "{decision}");
        }
    });
}

/// A program that has a person decide says with the digest what they saw.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_and_hold_refuse_if_the_mark_is_not_as_it_was_seen() {
    for decision in ["clear", "hold"] {
        Harness::test(|harness| {
            let machines = Machines::new(harness);
            machines
                .laptop
                .append(&[marks::mark("12:10", &serde_json::json!({}))]);
            let seen = digest(&machines.laptop);

            // This comes before the latest record, so the mark's time stays the same.
            machines.studio.append(&[next_mark("2026-12-01T12:05:00Z")]);
            machines.share();
            let finished = machines.laptop.decide(decision, &["--seen", &seen]);

            finished.assert_code(1);
            assert_eq!(finished.text(), "", "{decision}");
            assert!(machines.laptop.is_held(), "{decision}");

            let seen = digest(&machines.laptop);

            assert_eq!(digest(&machines.studio), seen);

            machines
                .laptop
                .decide(decision, &["--seen", &seen])
                .assert_code(0);

            assert_eq!(machines.laptop.is_held(), decision == "hold");
        });
    }
}

/// Each reason has a mark of its own, and clearing one leaves the others.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_ends_the_mark_for_one_reason() {
    Harness::test(|harness| {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        store.append(&[
            marks::mark("12:00", &serde_json::json!({})),
            marks::mark("12:01", &serde_json::json!({"reason": "leak"})),
        ]);
        let held = || -> Vec<(String, bool)> {
            let marks = store.marks();
            let mut held: Vec<(String, bool)> = marks
                .iter()
                .map(|mark| (mark["reason"].to_string(), mark["held"] == true))
                .collect();
            held.sort();

            held
        };

        store.decide("clear", &[]).assert_code(1);

        assert_eq!(held().len(), 2);
        assert!(held().iter().all(|(_, is_held)| *is_held));

        store
            .decide("clear", &["--reason", "refusal"])
            .assert_code(0);

        assert_eq!(
            held(),
            [
                ("\"leak\"".to_owned(), true),
                ("\"refusal\"".to_owned(), false)
            ]
        );

        // Only one is left now, so there's no question which one is meant.
        store.decide("clear", &[]).assert_code(0);

        assert!(held().iter().all(|(_, is_held)| !is_held));
    });
}
