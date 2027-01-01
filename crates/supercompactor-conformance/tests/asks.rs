//! The asks: a chain of commits beside each branch, one for each batch with a new
//! `needs_*` record, for a reader to wait on.

use serde_json::Value;
use serde_json::json;
use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::record::record;
use supercompactor_conformance::store::Store;

/// A record of `type` on `topic`.
fn on(topic: &str, r#type: &str) -> Value {
    record(&json!({"topic": topic, "type": r#type}))
}

/// What each of a branch's asks commits says, the latest first.
fn messages(store: &Store, branch: &str) -> Vec<String> {
    store
        .asks(branch)
        .into_iter()
        .map(|(message, _)| message)
        .collect()
}

#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn an_ask_adds_one_commit_to_the_chain() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[on("notes", "summary")]);

        assert_eq!(store.succeed(&["needs-refs"], &[]).text(), "");

        let first = store.append(&[on("notes", "summary"), on("deploy", "needs_user")]);
        store.append(&[on("notes", "decision")]);
        let second = store.append(&[
            on("handoff", "needs_orchestrator"),
            on("name", "needs_user"),
        ]);
        let tip = store.git(&["rev-parse", "refs/needs/main"]);

        assert_eq!(
            store.asks("main"),
            [
                (
                    "alpha: needs_orchestrator handoff; alpha: needs_user name".to_owned(),
                    second
                ),
                ("alpha: needs_user deploy".to_owned(), first),
            ]
        );
        assert_eq!(store.git(&["ls-tree", "refs/needs/main"]), "");
        assert_eq!(
            store.succeed(&["needs-refs"], &[]).text(),
            format!("refs/needs/main {tip}\n")
        );
    });
}

/// A wait that goes on isn't a new ask. One that ends and starts again is, and so is one
/// that changes who it waits on.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn a_repeated_ask_adds_nothing() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[on("deploy", "needs_user")]);
        store.append(&[on("deploy", "needs_user")]);

        assert_eq!(
            store.git(&["log", "-1", "--format=%s"]),
            "alpha: still needs_user deploy"
        );
        assert_eq!(store.asks("main").len(), 1);

        store.append(&[on("deploy", "needs_orchestrator")]);

        assert_eq!(store.asks("main").len(), 2);

        store.append(&[on("deploy", "summary")]);
        store.append(&[on("deploy", "needs_orchestrator")]);

        assert_eq!(store.asks("main").len(), 3);

        store.append(&[record(&json!({
            "subject": "beta",
            "topic": "deploy",
            "type": "needs_orchestrator",
        }))]);

        assert_eq!(
            messages(&store, "main")[0],
            "beta: needs_orchestrator deploy"
        );
    });
}

/// An ask written while catching up is history, so it wakes nobody, and a live one after it
/// is new.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn a_backfilled_ask_adds_nothing() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[record(&json!({
            "topic": "deploy",
            "type": "needs_user",
            "as_of": "2026-11-28T12:00:00Z",
            "backfill": true,
        }))]);

        assert_eq!(
            store.git(&["log", "-1", "--format=%s"]),
            "alpha: backfill needs_user deploy"
        );
        assert_eq!(store.succeed(&["needs-refs"], &[]).text(), "");

        store.append(&[on("deploy", "needs_user")]);

        assert_eq!(messages(&store, "main"), ["alpha: needs_user deploy"]);
    });
}

/// Each branch has its own chain, and an ask that was answered on another machine is new
/// when it's asked again here.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn each_branch_has_a_chain() {
    Harness::test(|harness| {
        let laptop = Store::on_branch(harness, "laptop");
        let studio = Store::on_branch(harness, "studio");
        let at = |hour: u32, r#type: &str| {
            record(&json!({
                "topic": "deploy",
                "type": r#type,
                "time": format!("2026-12-01T{hour}:00:00Z"),
            }))
        };
        laptop.append(&[at(10, "needs_user")]);
        studio.append(&[at(11, "needs_user")]);
        studio.append(&[at(12, "summary")]);
        laptop.fetch(&studio, "studio");
        laptop.append(&[at(13, "needs_user")]);

        assert_eq!(laptop.asks("laptop").len(), 2);

        let refs = laptop.succeed(&["needs-refs"], &[]);
        let names: Vec<&str> = refs
            .text()
            .lines()
            .filter_map(|line| line.split(' ').next())
            .collect();

        assert_eq!(names, ["refs/needs/laptop", "refs/needs/studio"]);
    });
}

/// A chain that was deleted starts again from the latest ask, without replaying older ones.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn a_lost_chain_restarts_from_the_latest_ask() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[on("deploy", "needs_user")]);
        store.append(&[on("handoff", "needs_user")]);
        store.git(&["update-ref", "-d", "refs/needs/main"]);
        store.append(&[on("notes", "summary")]);

        assert_eq!(messages(&store, "main"), ["alpha: needs_user handoff"]);
    });
}

/// A chain that can't be moved doesn't fail the append, whose records have landed, and the
/// next append adds what's missing.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn a_stuck_chain_catches_up() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[on("deploy", "needs_user")]);
        let lock = store.path().join(".git/refs/needs/main.lock");
        std::fs::write(&lock, "").expect("creating a git lock");
        store.append(&[on("handoff", "needs_user")]);

        assert_eq!(store.asks("main").len(), 1);

        std::fs::remove_file(&lock).expect("removing a git lock");
        store.append(&[on("notes", "summary")]);

        assert_eq!(
            messages(&store, "main"),
            ["alpha: needs_user handoff", "alpha: needs_user deploy"]
        );
    });
}
