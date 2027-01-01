//! The asks: a chain of commits beside each branch, one for each batch with a new
//! `needs_*` record, for a reader to wait on.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::record;
use supercompactor_conformance::store::Store;

/// A record of `type` on `topic`.
fn on(topic: &str, r#type: &str) -> serde_json::Value {
    record::record(&serde_json::json!({"topic": topic, "type": r#type}))
}

/// What each of a branch's asks commits says, the latest first.
fn messages(store: &Store, branch: &str) -> Vec<String> {
    store
        .asks(branch)
        .into_iter()
        .map(|(message, _)| message)
        .collect()
}

/// An asks commit names the batch's commit and its asks, in an empty tree, and `needs-refs`
/// prints the chain's tip.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_adds_one_commit_for_a_batch_of_asks() {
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
fn append_adds_nothing_for_a_repeated_ask() {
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

        store.append(&[record::record(&serde_json::json!({
            "subject": "beta",
            "topic": "deploy",
            "type": "needs_orchestrator",
        }))]);

        assert_eq!(
            messages(&store, "main")[0],
            "beta: needs_orchestrator deploy"
        );

        store.append(&[on("deploy", "needs_orchestrator"), on("name", "needs_user")]);

        assert_eq!(messages(&store, "main")[0], "alpha: needs_user name");
    });
}

/// An ask written while catching up is history, so it wakes nobody, and a live one after it
/// is new.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_adds_nothing_for_a_backfilled_ask() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[record::record(&serde_json::json!({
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

/// Whether a topic waits goes by its latest record, by when what it's about happened, and not
/// by what was written last.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_goes_by_the_latest_event_on_a_topic() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let at = |r#type: &str, hour: &str, as_of: Option<&str>| {
            let mut fields = serde_json::json!({
                "topic": "deploy",
                "type": r#type,
                "time": format!("2026-12-01T{hour}:00:00Z"),
            });

            if let Some(as_of) = as_of {
                fields["as_of"] = format!("2026-12-01T{as_of}:00:00Z").into();
                fields["backfill"] = true.into();
            }

            record::record(&fields)
        };

        // The summary is about a time before the ask, so the topic is still waiting.
        store.append(&[at("needs_user", "12", None)]);
        store.append(&[at("summary", "13", Some("11"))]);
        store.append(&[at("needs_user", "14", None)]);

        assert_eq!(store.asks("main").len(), 1);

        // The ask was made before the summary, so the topic no longer is.
        store.append(&[at("summary", "16", None)]);
        store.append(&[at("needs_user", "15", None)]);
        store.append(&[at("needs_user", "17", None)]);

        assert_eq!(store.asks("main").len(), 3);
    });
}

/// Each branch has its own chain, and an ask that was answered on another machine is new
/// when it's asked again here.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_extends_its_own_branchs_chain() {
    Harness::test(|harness| {
        let laptop = Store::on_branch(harness, "laptop");
        let studio = Store::on_branch(harness, "studio");
        let at = |hour: u32, r#type: &str| {
            record::record(&serde_json::json!({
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

/// A subject that moves to another machine with a wait open asks again there, for whoever
/// waits on that machine's chain.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_repeats_an_ask_on_a_new_branch() {
    Harness::test(|harness| {
        let laptop = Store::on_branch(harness, "laptop");
        let studio = Store::on_branch(harness, "studio");
        laptop.append(&[on("deploy", "needs_user")]);
        studio.fetch(&laptop, "laptop");
        studio.append(&[on("deploy", "needs_user")]);

        assert_eq!(messages(&studio, "studio"), ["alpha: needs_user deploy"]);
    });
}

/// A chain from when a store had one branch goes on from there, with each ask since. It names
/// its commits in `Main:` lines, or in the oldest form, is a commit of the branch itself.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_extends_an_older_chain() {
    for names_commits in [true, false] {
        Harness::test(|harness| {
            let store = Store::new(harness);
            let cursor = store.append(&[on("deploy", "needs_user")]);
            store.append(&[on("handoff", "needs_user")]);
            let older = if names_commits {
                let tree = store.git(&["mktree"]);

                store.git(&[
                    "commit-tree",
                    &tree,
                    "-m",
                    "alpha: needs_user deploy",
                    "-m",
                    &format!("Main: {cursor}"),
                ])
            } else {
                cursor
            };
            store.git(&["update-ref", "refs/needs/main", &older]);
            store.append(&[on("name", "needs_user")]);

            assert_eq!(
                store.git(&["log", "--format=%s", "refs/needs/main"]),
                "alpha: needs_user name\nalpha: needs_user handoff\nalpha: needs_user deploy"
            );
            assert_eq!(store.git(&["ls-tree", "refs/needs/main"]), "");
        });
    }
}

/// A subject can have the name of the field that names an ask's commit.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_isnt_misled_by_a_subjects_name() {
    Harness::test(|harness| {
        let store = Store::new(harness);

        for topic in ["deploy", "handoff", "name"] {
            store.append(&[record::record(&serde_json::json!({
                "subject": "Commit",
                "topic": topic,
                "type": "needs_user",
            }))]);
            store.append(&[on("notes", "summary")]);
        }

        assert_eq!(
            messages(&store, "main"),
            [
                "Commit: needs_user name",
                "Commit: needs_user handoff",
                "Commit: needs_user deploy",
            ]
        );
    });
}

/// A chain that was deleted starts again from the latest ask, without replaying older ones.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_restarts_a_lost_chain_from_the_latest_ask() {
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
fn append_catches_up_a_stuck_chain() {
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
