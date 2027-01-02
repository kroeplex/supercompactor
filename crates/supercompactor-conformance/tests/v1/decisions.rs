//! What a person decides on a mark covers what they knew of, whatever other machines recorded and
//! whatever their clocks say.

use std::collections::BTreeSet;

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;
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

/// The Python goes by a mark's latest record alone. So it can clear one without the person having
/// seen each stop.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn clear_by_the_python_leaves_a_stop_that_it_does_not_list() {
    let [first, second] = [("r1", "12:00"), ("r2", "12:05")]
        .map(|(message, clock)| marks::stop(message, clock, "t1"));

    for (listed, is_held) in [
        (vec![&first, &second], false),
        (vec![&first], true),
        (vec![&second], true),
    ] {
        Harness::test(|harness| {
            harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

            let store = Store::new(harness);
            let fields = serde_json::json!({
                "state": "cleared",
                "by": "Sam",
                "evidence": listed,
            });
            store.append(&[
                marks::mark("12:00", &serde_json::json!({"evidence": [first]})),
                marks::mark("12:05", &serde_json::json!({"evidence": [second]})),
                marks::mark("12:10", &fields),
                marks::summary("later", "12:30"),
            ]);

            assert_eq!(store.is_held(), is_held, "{listed:?}");
            assert_eq!(store.shows("later"), !is_held, "{listed:?}");

            // Whoever reads the `snapshot` learns that the mark still needs them.
            let topic = "contaminated_refusal_local_1".to_owned();
            let state = if is_held { "needs_user" } else { "dormant" };

            assert!(
                store.shown().contains(&(topic, state.to_owned())),
                "{listed:?}"
            );
        });
    }
}

/// From then on, any version's list of the mark has both.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn scan_gathers_the_stops_of_two_machines_in_one_record() {
    Harness::test(|harness| {
        let machines = Machines::new(harness);
        let second = marks::stop("r2", "12:05", "t1");
        let fields = serde_json::json!({"evidence": [second]});
        Session::with_transcript(
            harness,
            "local_1",
            "t1",
            &[session::prompt("p1", "11:59", "Go on")],
        );

        machines.studio.append(&[marks::mark("12:05", &fields)]);
        machines.share();

        assert!(machines.laptop.has_change("local_1"));

        let records = machines.laptop.stored_marks();
        let gathered = records.last().expect("the scan added a record");
        let messages: BTreeSet<Option<&str>> = gathered["evidence"]
            .as_array()
            .expect("the evidence is an array")
            .iter()
            .map(|stop| stop["message"].as_str())
            .collect();

        assert_eq!(messages, BTreeSet::from([Some("r1"), Some("r2")]));
        assert!(!machines.laptop.has_change("local_1"));
    });
}

/// Other programs read the log, and the Python lists the item in its clears.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn hold_lists_itself_and_is_not_counted_as_a_stop() {
    Harness::test(|harness| {
        let machines = Machines::new(harness);
        machines.laptop.decide("hold", &[]).assert_code(0);

        let times = machines.laptop.read_field("time", &[]);
        let time = times.last().expect("the hold has a record");
        let name = time.as_str().map(|time| format!("{time} Sam on laptop"));
        let records = machines.laptop.stored_marks();
        let evidence = &records.last().expect("the hold has a record")["evidence"];

        assert_eq!(evidence[0]["message"], "r1");
        assert_eq!(evidence[1]["kind"], "hold");
        assert_eq!(evidence[1]["message"].as_str(), name.as_deref());
        assert_eq!(&evidence[1]["time"], time);

        let mark = machines.laptop.marks().remove(0);

        assert_eq!(mark["count"], 1, "{mark}");
    });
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
            let latest = |branch| {
                let times = machines.laptop.read_field("time", &["--branch", branch]);

                times
                    .last()
                    .and_then(serde_json::Value::as_str)
                    .expect("a record has a time")
                    .to_owned()
            };

            assert!(latest("laptop") > latest("studio"), "{decision}");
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
