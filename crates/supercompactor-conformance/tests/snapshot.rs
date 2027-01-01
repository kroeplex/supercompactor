//! `snapshot`: each subject's topics as they stand, as Markdown and as JSON.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::record;
use supercompactor_conformance::secrets;
use supercompactor_conformance::store::Store;

/// The topics of the one subject a snapshot shows, each with its state.
#[track_caller]
fn topics(store: &Store, extra: &[&str]) -> Vec<(String, String)> {
    let snapshots = store
        .succeed(&["snapshot"], &[&["--json"], extra].concat())
        .json();
    let text = |value: &serde_json::Value| value.as_str().expect("a name is a string").to_owned();

    assert_eq!(snapshots.as_array().map(Vec::len), Some(1));

    snapshots[0]["topics"]
        .as_array()
        .expect("a snapshot lists its topics")
        .iter()
        .map(|topic| (text(&topic["topic"]), text(&topic["state"])))
        .collect()
}

/// The names of `topics`.
fn names(topics: Vec<(String, String)>) -> Vec<String> {
    topics.into_iter().map(|(name, _)| name).collect()
}

/// What a writer that crashed left uncommitted isn't in the store.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_leaves_out_what_isnt_committed() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let on = |topic: &str| record::record(&serde_json::json!({"topic": topic}));
        store.append(&[on("kept")]);
        store.leave("alpha", &format!("{}\n", on("left")));

        assert_eq!(names(topics(&store, &[])), ["kept"]);
    });
}

/// The Markdown is what a model's prompt holds, so it's compared whole.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_renders_every_kind_of_topic() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[
            record::record(&serde_json::json!({
                "topic": "old_idea",
                "type": "summary",
                "title": "Try another parser",
                "time": "2026-12-01T12:30:00Z",
                "as_of": "2026-11-20T08:15:30Z",
                "backfill": true,
            })),
            record::record(&serde_json::json!({
                "topic": "cleanup",
                "type": "topic_dormant",
                "title": "Tidy the scripts",
                "time": "2026-12-01T09:00:00Z",
            })),
            record::record(&serde_json::json!({
                "topic": "release",
                "type": "needs_user",
                "title": "Release 2.0",
                "status": "blocked",
                "time": "2026-12-01T11:00:00Z",
                "action": "Merge or hold example-org/service#59",
                "blocking": false,
                "refused": "git push origin `main`",
                "links": ["https://example.com/pull/59", "https://example.com/pull/60"],
            })),
            record::record(&serde_json::json!({
                "topic": "handoff",
                "type": "needs_orchestrator",
                "title": "Hand the docs over",
                "time": "2026-12-01T10:00:00Z",
                "action": "Pick who takes the docs",
            })),
            record::record(&serde_json::json!({
                "topic": "parser",
                "type": "decision",
                "title": "Keep the parser",
                "text": "It's fast enough.",
                "time": "2026-12-01T12:00:00Z",
            })),
        ]);

        assert_eq!(
            store.succeed(&["snapshot"], &[]).text(),
            "# alpha\n\
             \n\
             Updated 2026-12-01 12:00Z\n\
             \n\
             ## Needs the user\n\
             \n\
             ### release: Release 2.0 (blocked)\n\
             \n\
             **Action:** Merge or hold example-org/service#59 (not blocking)\n\
             \n\
             **Refused:** `` git push origin `main` ``\n\
             \n\
             Drafted the notes.\n\
             \n\
             _needs_user, 2026-12-01 11:00Z, audience `team`_\n\
             \n\
             - https://example.com/pull/59\n\
             - https://example.com/pull/60\n\
             \n\
             ## Needs the orchestrator\n\
             \n\
             ### handoff: Hand the docs over\n\
             \n\
             **Action:** Pick who takes the docs\n\
             \n\
             Drafted the notes.\n\
             \n\
             _needs_orchestrator, 2026-12-01 10:00Z, audience `team`_\n\
             \n\
             ## Open\n\
             \n\
             ### parser: Keep the parser\n\
             \n\
             It's fast enough.\n\
             \n\
             _decision, 2026-12-01 12:00Z, audience `team`_\n\
             \n\
             ## Dormant\n\
             \n\
             - **cleanup:** Tidy the scripts (2026-12-01 09:00Z)\n\
             \n\
             ## Backfilled, not seen since\n\
             \n\
             - **old_idea:** Try another parser (summary, 2026-11-20 08:15Z)\n\
             \n"
        );
    });
}

/// It shows every subject, or only those named, one after the other.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_shows_the_subjects_asked_for() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[
            record::record(&serde_json::json!({"subject": "beta"})),
            record::record(&serde_json::json!({"subject": "alpha"})),
        ]);
        let print = |extra: &[&str]| store.succeed(&["snapshot"], extra).text().to_owned();
        let alpha = print(&["--subject", "alpha"]);
        let beta = print(&["--subject", "beta"]);

        assert!(alpha.starts_with("# alpha\n"), "{alpha}");
        assert!(beta.starts_with("# beta\n"), "{beta}");
        assert_eq!(print(&[]), format!("{alpha}{beta}"));
        assert_eq!(
            print(&["--subject", "beta", "--subject", "alpha"]),
            format!("{beta}{alpha}")
        );
    });
}

/// A key that got into a log some other way, as from another program, isn't shown.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_blanks_keys() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let (kind, secret) = secrets::samples().swap_remove(0);
        store.commit_log("alpha", &record::lines(&[secrets::ask(&secret)]));
        let snapshot = store.succeed(&["snapshot"], &[]);

        assert!(snapshot.text().contains(&format!("[redacted {kind}]")));
        assert!(!snapshot.text().contains(&secret));
        assert_eq!(
            store.succeed(&["snapshot"], &["--json"]).json()[0]["topics"][0]["record"],
            secrets::ask(&format!("[redacted {kind}]"))
        );
    });
}

/// The JSON has each subject's topics, with each one's latest record as it's stored.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_prints_json() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let first = record::record(&serde_json::json!({"mood": "new"}));
        let second = record::record(&serde_json::json!({"subject": "beta", "type": "needs_user"}));
        store.append(&[first.clone(), second.clone()]);

        assert_eq!(
            store.succeed(&["snapshot"], &["--json"]).json(),
            serde_json::json!([
                {
                    "subject": "alpha",
                    "updated": "2026-12-01T12:00:00Z",
                    "topics": [{
                        "topic": "release_notes",
                        "state": "open",
                        "backfill": false,
                        "record": first,
                    }],
                    "skipped": 0,
                },
                {
                    "subject": "beta",
                    "updated": "2026-12-01T12:00:00Z",
                    "topics": [{
                        "topic": "release_notes",
                        "state": "needs_user",
                        "backfill": false,
                        "record": second,
                    }],
                    "skipped": 0,
                },
            ])
        );
    });
}

/// A topic's latest record is the one whose events happened last; of two at once, the one
/// written later. The topics come in the same order, the latest first.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_shows_the_latest_record_on_a_topic() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let on = |topic: &str, r#type: &str, fields: serde_json::Value| {
            let record = record::record(&serde_json::json!({"topic": topic, "type": r#type}));

            record::with(record, &fields)
        };
        store.append(&[
            on("caught_up", "needs_user", serde_json::json!({})),
            on(
                "caught_up",
                "summary",
                serde_json::json!({
                    "time": "2026-12-01T13:00:00Z",
                    "as_of": "2026-12-01T11:00:00Z",
                    "backfill": true,
                }),
            ),
            on(
                "approval",
                "needs_user",
                serde_json::json!({"time": "2026-12-01T11:30:00Z"}),
            ),
            on(
                "approval",
                "summary",
                serde_json::json!({"time": "2026-12-01T11:30:00Z"}),
            ),
        ]);

        assert_eq!(
            topics(&store, &[]),
            [
                ("caught_up".to_owned(), "needs_user".to_owned()),
                ("approval".to_owned(), "open".to_owned()),
            ]
        );
    });
}

/// A topic is shown to an audience only while its latest record is for it.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_shows_only_the_audiences_asked_for() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let on = |topic: &str, audience: &str| {
            record::record(&serde_json::json!({"topic": topic, "audience": audience}))
        };
        store.append(&[
            on("moved", "team"),
            on("moved", "private"),
            on("shared", "team"),
            on("open", "public"),
        ]);

        assert_eq!(names(topics(&store, &["--audience", "team"])), ["shared"]);
        assert_eq!(
            names(topics(
                &store,
                &["--audience", "team", "--audience", "public"]
            )),
            ["open", "shared"]
        );
        assert_eq!(
            store.succeed(&["snapshot"], &["--audience", "none"]).text(),
            ""
        );
        assert_eq!(
            store
                .succeed(&["snapshot"], &["--audience", "none", "--json"])
                .json(),
            serde_json::json!([])
        );
    });
}

/// Records it can't read are counted, not shown, and don't hide the others.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_counts_what_it_skips() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.commit_log(
            "alpha",
            &record::lines(&[
                record::record(&serde_json::json!({})),
                record::record(&serde_json::json!({"type": "from_the_future"})),
                record::record(&serde_json::json!({"title": null})),
            ]),
        );

        assert_eq!(
            store.succeed(&["snapshot"], &["--json"]).json()[0]["skipped"],
            2
        );
        assert!(
            store
                .succeed(&["snapshot"], &[])
                .text()
                .contains("\n_Skipped 2 unknown or invalid records._\n")
        );
    });
}

/// A subject's records are merged from every branch by time, each branch keeping its own
/// order.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_merges_every_branch() {
    Harness::test(|harness| {
        let laptop = Store::on_branch(harness, "laptop");
        let studio = Store::on_branch(harness, "studio");
        let at = |hour: u32, r#type: &str| {
            record::record(
                &serde_json::json!({"time": format!("2026-12-01T{hour}:00:00Z"), "type": r#type}),
            )
        };
        laptop.append(&[
            at(10, "needs_user"),
            record::record(&serde_json::json!({"topic": "upgrade"})),
        ]);
        studio.append(&[at(11, "topic_dormant")]);
        laptop.fetch(&studio, "studio");

        assert_eq!(
            topics(&laptop, &[]),
            [
                ("upgrade".to_owned(), "open".to_owned()),
                ("release_notes".to_owned(), "dormant".to_owned()),
            ]
        );
    });
}

/// Of two records on branches whose events happened at once, the one written later counts,
/// whichever branch comes first.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_merges_branches_by_when_records_were_written() {
    for (laptop_hour, studio_hour, state) in [(13, 14, "dormant"), (14, 13, "needs_user")] {
        Harness::test(|harness| {
            let laptop = Store::on_branch(harness, "laptop");
            let studio = Store::on_branch(harness, "studio");
            let at = |hour: u32, r#type: &str| {
                record::record(&serde_json::json!({
                    "time": format!("2026-12-01T{hour}:00:00Z"),
                    "as_of": "2026-12-01T10:00:00Z",
                    "type": r#type,
                }))
            };
            laptop.append(&[at(laptop_hour, "needs_user")]);
            studio.append(&[at(studio_hour, "topic_dormant")]);
            laptop.fetch(&studio, "studio");

            assert_eq!(
                topics(&laptop, &[]),
                [("release_notes".to_owned(), state.to_owned())]
            );
        });
    }
}

/// A branch that began as a copy of another shares its records, which count once. The same
/// record written twice on one branch counts twice.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_counts_a_shared_record_once() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let unknown = record::record(&serde_json::json!({"type": "from_the_future"}));
        store.commit_log(
            "alpha",
            &record::lines(&[
                record::record(&serde_json::json!({})),
                unknown.clone(),
                unknown,
            ]),
        );
        store.git(&["branch", "copy"]);

        assert_eq!(
            store.succeed(&["snapshot"], &["--json"]).json()[0]["skipped"],
            2
        );
    });
}

/// If there's no telling since when marked sessions are held, all of them are. A reader who misses
/// something has to learn why.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_says_that_every_mark_holds() {
    Harness::test(|harness| {
        let stopped = marks::mark("11:00", &serde_json::json!({}));
        let read = marks::summary("during_it", "11:30");
        harness.set_env(marks::HOLDING, "soon");

        let store = Store::new(harness);
        store.commit_log("alpha", &record::lines(&[stopped, read]));

        let snapshot = store.succeed(&["snapshot"], &[]);

        assert!(!snapshot.text().contains("during_it"));
        assert!(
            snapshot.stderr.contains(marks::HOLDING),
            "{}",
            snapshot.stderr
        );
    });
}

/// A line that can't be parsed could be a mark, so it fails the snapshot.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn snapshot_fails_on_a_line_that_isnt_json() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.commit_log(
            "alpha",
            &format!("{}\n{{\"not json\n", record::record(&serde_json::json!({}))),
        );
        store.run(&["snapshot"], &[]).assert_code(1);
    });
}
