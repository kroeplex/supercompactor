//! `read`: which records it prints after a cursor, and what makes it fail.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::record;
use supercompactor_conformance::secrets;
use supercompactor_conformance::secrets::BEGIN;
use supercompactor_conformance::store::Store;

/// Appends three batches, returning their cursors: one of `alpha`'s, one of `beta`'s, and
/// one of both.
fn fill(store: &Store) -> [String; 3] {
    [
        store.append(&[record::record(&serde_json::json!({"text": "One."}))]),
        store.append(&[record::record(
            &serde_json::json!({"text": "Two.", "subject": "beta"}),
        )]),
        store.append(&[
            record::record(&serde_json::json!({"text": "Three."})),
            record::record(&serde_json::json!({"text": "Four.", "subject": "beta"})),
        ]),
    ]
}

/// Without a cursor, it prints every record; after one, those of later commits, each with
/// its commit as its cursor.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn read_prints_what_a_cursor_hasnt_seen() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let [first, second, third] = fill(&store);

        assert_eq!(
            store.read_field("text", &[]),
            ["One.", "Two.", "Three.", "Four."]
        );
        assert_eq!(
            store.read_field("text", &["--since", &first]),
            ["Two.", "Three.", "Four."]
        );
        assert_eq!(
            store
                .read(&["--since", &second])
                .iter()
                .map(|entry| entry["cursor"].clone())
                .collect::<Vec<_>>(),
            [third.clone(), third.clone()]
        );
        assert_eq!(
            store.read(&["--since", &third]),
            Vec::<serde_json::Value>::new()
        );
        assert_eq!(
            store.read_field("text", &["--subject", "beta"]),
            ["Two.", "Four."]
        );
        assert_eq!(
            store.read_field("text", &["--subject", "beta", "--subject", "alpha"]),
            ["One.", "Two.", "Three.", "Four."]
        );
    });
}

/// A store with no commit yet has no records, which isn't an error.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn read_of_an_empty_store_prints_nothing() {
    Harness::test(|harness| {
        assert_eq!(Store::new(harness).succeed(&["read"], &[]).text(), "");
    });
}

/// A cursor belongs to one branch, so `read` takes one branch at a time.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn read_reads_one_branch() {
    Harness::test(|harness| {
        let laptop = Store::on_branch(harness, "laptop");
        let studio = Store::on_branch(harness, "studio");
        laptop.append(&[record::record(
            &serde_json::json!({"text": "On the laptop."}),
        )]);
        let cursor = studio.append(&[record::record(
            &serde_json::json!({"text": "In the studio."}),
        )]);
        studio.append(&[record::record(
            &serde_json::json!({"text": "Later in the studio."}),
        )]);
        laptop.fetch(&studio, "studio");

        assert_eq!(laptop.read_field("text", &[]), ["On the laptop."]);
        assert_eq!(
            laptop.read_field("text", &["--branch", "studio", "--since", &cursor]),
            ["Later in the studio."]
        );

        laptop.run(&["read"], &["--since", &cursor]).assert_code(1);
        laptop.run(&["read"], &["--branch", "phone"]).assert_code(1);
    });
}

/// A record comes out as it was stored: one from before marks had reasons keeps its names,
/// and so does one of a type this version doesn't know.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn read_prints_a_record_as_stored() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let stored = [
            record::record(&serde_json::json!({
                "type": "flagged",
                "topic": "flagged_local_1",
                "session": "local_1",
                "state": "flagged",
                "refusals": [
                    {"message": "m1", "time": "2026-12-01T11:59:00Z", "transcript": "t1"},
                ],
            })),
            record::record(&serde_json::json!({"type": "from_the_future", "level": 3})),
            record::record(&serde_json::json!({"text": "Two\u{2028}lines\u{85}or three\u{c}."})),
        ];
        store.commit_log("alpha", &record::lines(&stored));

        assert_eq!(
            store
                .read(&[])
                .iter()
                .map(|entry| entry["record"].clone())
                .collect::<Vec<_>>(),
            stored
        );
    });
}

/// A key that another program wrote to a log is blanked, whichever field it's in.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn read_blanks_keys() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let (kind, secret) = secrets::samples().swap_remove(0);
        store.commit_log("alpha", &record::lines(&[secrets::ask(&secret)]));

        assert_eq!(
            store.read(&[])[0]["record"],
            secrets::ask(&format!("[redacted {kind}]"))
        );
    });
}

/// A record is one line of output, even if it holds the start of a key, which is blanked up
/// to where a key could end.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn read_blanks_keys_within_a_line() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let printed = record::record(&serde_json::json!({"text": format!("Printed {BEGIN}")}));
        store.commit_log(
            "alpha",
            &record::lines(&[
                printed,
                record::record(&serde_json::json!({"text": "Next."})),
            ]),
        );

        assert_eq!(
            store.read_field("text", &[]),
            ["Printed [redacted private_key]", "Next."]
        );
    });
}

/// Only the subjects' logs are the stream; other files in the repo aren't.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn read_ignores_other_files() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[record::record(&serde_json::json!({}))]);
        std::fs::write(store.path().join("NOTES.md"), "Not a record.\n").expect("writing a file");
        store.git(&["add", "NOTES.md"]);
        store.git(&["commit", "-q", "-m", "Add notes"]);

        assert_eq!(store.read(&[]).len(), 1);
    });
}

/// A log that was rewritten, whatever its new length, or deleted, fails the read rather than
/// hiding records. That's so from a cursor too, and in a store that was read before.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn read_fails_on_a_rewritten_log() {
    let rewritten: [&[&str]; 5] = [
        &["Two."],
        &["Won.", "Two."],
        &["One, and more.", "Two."],
        &["Two.", "One.", "Three."],
        &[],
    ];

    for texts in rewritten {
        Harness::test(|harness| {
            let store = Store::new(harness);
            let of = |text: &str| record::record(&serde_json::json!({"text": text}));
            let first = store.append(&[of("One.")]);
            store.append(&[of("Two.")]);

            assert_eq!(store.read(&[]).len(), 2);

            if texts.is_empty() {
                store.git(&["rm", "-q", "-r", "alpha"]);
                store.git(&["commit", "-q", "-m", "Delete a log"]);
            } else {
                let records: Vec<_> = texts.iter().map(|text| of(text)).collect();

                store.commit_log("alpha", &record::lines(&records));
            }

            for extra in [&[][..], &["--since", &first]] {
                let finished = store.run(&["read"], extra);

                assert_eq!(finished.code, 1, "{texts:?}: {}", finished.stderr);
            }
        });
    }
}

/// So does a line that isn't a JSON object.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn read_fails_on_a_damaged_log() {
    for line in ["{\"not json", "[1, 2]", "\"text\""] {
        Harness::test(|harness| {
            let store = Store::new(harness);
            store.commit_log(
                "alpha",
                &format!("{}\n{line}\n", record::record(&serde_json::json!({}))),
            );
            store.run(&["read"], &[]).assert_code(1);
        });
    }
}

/// `--store` names the store, or else `SUPERCOMPACTOR_STORE` does.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn read_finds_the_store() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[record::record(&serde_json::json!({}))]);

        harness.run(&["read"]).assert_code(2);
        harness.run(&["read", "--store", "missing"]).assert_code(1);
        store
            .run(&["read"], &["--since", "0123abcd"])
            .assert_code(1);

        harness.set_env("SUPERCOMPACTOR_STORE", store.name());

        assert_eq!(harness.succeed(&["read"]).json_lines().len(), 1);

        let other = Store::on_branch(harness, "other");

        assert_eq!(other.read(&[]), Vec::<serde_json::Value>::new());
    });
}
