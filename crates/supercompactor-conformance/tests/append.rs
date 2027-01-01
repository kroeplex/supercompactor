//! `init` and `append`: what a batch of records becomes in the store, what's refused, and
//! that nothing else on the machine gets in the way.

use std::fs::File;
use std::fs::OpenOptions;
use std::io::Write;
use std::time::Duration;
use std::time::SystemTime;

use nix::fcntl::Flock;
use nix::fcntl::FlockArg;
use serde_json::Value;
use serde_json::json;
use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::record::lines;
use supercompactor_conformance::record::record;
use supercompactor_conformance::secrets;
use supercompactor_conformance::store::Store;

/// A batch is one commit, whatever its subjects, and its cursor is that commit.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_commits_a_batch_at_once() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let batch = [
            record(&json!({})),
            record(&json!({"subject": "beta", "type": "needs_user", "topic": "deploy"})),
        ];
        let cursor = store.append(&batch);

        assert_eq!(store.git(&["rev-parse", "main"]), cursor);
        assert_eq!(store.git(&["rev-list", "--count", "main"]), "1");
        assert_eq!(
            store.git(&["log", "--format=%s"]),
            "alpha: summary release_notes; beta: needs_user deploy"
        );
        assert_eq!(
            store.read(&[]),
            batch.map(|record| json!({"cursor": cursor, "record": record}))
        );
    });
}

/// Another program reads the logs themselves: a line for each record, in the file of its
/// subject, both committed and in the working tree.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_writes_a_line_for_each_record() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let records = [
            record(&json!({})),
            record(&json!({"text": "Sent them — “done”."})),
        ];

        for record in &records {
            store.append(std::slice::from_ref(record));
        }

        let log = std::fs::read_to_string(store.log("alpha")).expect("reading a log");
        let stored: Vec<Value> = log
            .lines()
            .map(|line| serde_json::from_str(line).expect("a log's line is JSON"))
            .collect();

        assert!(log.ends_with('\n'));
        assert_eq!(stored, records);
        assert_eq!(
            store.git(&["show", "main:alpha/log.jsonl"]),
            log.trim_end_matches('\n')
        );
        assert_eq!(store.git(&["status", "--porcelain"]), "");
    });
}

/// A time is stored in UTC, to the second; fields at their defaults are left out; and fields
/// this version doesn't know are kept.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_normalizes_a_record() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[record(&json!({
            "time": "2026-12-01T14:00:00.750+02:00",
            "title": "  Write the release notes ",
            "backfill": false,
            "status": null,
            "links": [],
            "mood": {"new": [1, "two"]},
        }))]);

        assert_eq!(
            store.read(&[])[0]["record"],
            record(&json!({"mood": {"new": [1, "two"]}}))
        );
    });
}

/// `--subject` names the subject of each record that doesn't, and a record without a time
/// gets the current one. Blank lines are skipped.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_fills_in_the_subject_and_the_time() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let partial = record(&json!({"subject": null, "time": null}));
        let finished = store.append_input(&format!("\n{partial}\n\n"), &["--subject", "gamma"]);

        finished.assert_code(0);

        let stored = store.read(&[])[0]["record"].clone();
        let time = stored["time"].as_str().expect("a time is a string");

        assert_eq!(stored["subject"], "gamma");
        assert!(
            time.len() == 20 && time.ends_with('Z') && time > "2026-12-01",
            "{time}"
        );
    });
}

/// A batch with a line that isn't a valid record is refused whole, naming the line.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_refuses_an_invalid_record() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let mark = json!({
            "type": "contaminated",
            "session": "local_1",
            "reason": "refusal",
            "state": "contaminated",
        });
        let cases = [
            json!({"topic": null}),
            json!({"audience": ""}),
            json!({"time": "2026-12-01T12:00:00"}),
            json!({"time": "yesterday"}),
            json!({"type": "progress"}),
            json!({"topic": "Release Notes"}),
            json!({"subject": "../etc"}),
            json!({"continues": "Not A Slug"}),
            json!({"type": "decision", "proposed_type": "risk"}),
            json!({"proposed_type": "decision"}),
            json!({"action": "Merge it"}),
            json!({"blocking": true}),
            json!({"refused": "git push"}),
            json!({"type": "needs_user", "action": " "}),
            json!({"type": "needs_user", "action": "Merge the fix\nthen tag it"}),
            json!({"type": "needs_user", "refused": "git commit -m 'Fix\nthe loop'"}),
            json!({"as_of": "2026-12-01T12:00:01Z"}),
            json!({"session": "local_1"}),
            json!({"type": "contaminated"}),
            json!({"type": "holding"}),
            supercompactor_conformance::record::with(mark, &json!({"state": "unsure"})),
        ];

        for fields in cases {
            let batch = [record(&json!({})), record(&fields)];
            let finished = store.append_input(&lines(&batch), &[]);

            assert_eq!(finished.code, 2, "{fields}: {}", finished.stderr);
            assert!(finished.stderr.contains("line 2"), "{}", finished.stderr);
        }

        assert_eq!(store.read(&[]), Vec::<Value>::new());
    });
}

#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_refuses_what_isnt_a_record() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let other = lines(&[record(&json!({"subject": "beta"}))]);

        for input in [
            "",
            "\n",
            "[1]\n",
            "{\"subject\": \"alpha\"\n",
            other.as_str(),
        ] {
            let finished = store.append_input(input, &["--subject", "alpha"]);

            assert_eq!(finished.code, 2, "{input:?}: {}", finished.stderr);
            assert_eq!(finished.text(), "");
        }

        assert_eq!(store.read(&[]), Vec::<Value>::new());
    });
}

/// A key in a record never reaches the store.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_blanks_keys() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let (kind, secret) = secrets::samples().swap_remove(0);
        store.append(&[record(&json!({"text": format!("Used {secret} to test.")}))]);

        assert_eq!(
            store.read_field("text", &[]),
            [format!("Used [redacted {kind}] to test.")]
        );
        assert!(!store.git(&["log", "-p", "--all"]).contains(&secret));
    });
}

/// Appends at the same moment all land, each in one commit.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_lets_several_writers_in() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let writers: Vec<_> = (0..6)
            .map(|i| {
                let text = |part| record(&json!({"text": format!("Writer {i}, part {part}.")}));

                store.start_append(&[text(1), text(2)])
            })
            .collect();

        for writer in writers {
            writer.wait().assert_code(0);
        }

        let mut texts = store.read_field("text", &[]);

        assert_eq!(store.git(&["rev-list", "--count", "main"]), "6");
        assert!(texts.chunks(2).all(|pair| {
            let first = pair[0].as_str().unwrap_or_default();

            pair[1] == first.replace("part 1", "part 2")
        }));

        texts.sort_by_key(ToString::to_string);
        texts.dedup();

        assert_eq!(texts.len(), 12);
    });
}

/// An append waits for the lock on `supercompactor.lock`, which other programs take too.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_waits_for_the_lock() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let file = File::create(store.path().join(".git/supercompactor.lock"))
            .expect("creating the lock file");
        let lock = Flock::lock(file, FlockArg::LockExclusive)
            .map_err(|(_, error)| error)
            .expect("taking the lock");
        let mut append = store.start_append(&[record(&json!({}))]);

        assert!(append.outlasts(Duration::from_secs(1)));
        assert_eq!(store.read(&[]), Vec::<Value>::new());

        drop(lock);

        append.wait().assert_code(0);

        assert_eq!(store.read(&[]).len(), 1);
    });
}

/// What a writer that crashed left uncommitted is dropped by the next append.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_drops_a_crashed_writers_lines() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[record(&json!({"text": "Kept."}))]);

        let mut log = OpenOptions::new()
            .append(true)
            .open(store.log("alpha"))
            .expect("opening a log");
        log.write_all(b"{\"time\": \"2026-12-")
            .expect("writing part of a line");
        store.append(&[record(&json!({"text": "Next."}))]);

        assert_eq!(store.read_field("text", &[]), ["Kept.", "Next."]);
        assert_eq!(store.git(&["status", "--porcelain"]), "");
    });
}

/// A lock that git left behind over a minute ago is a dead process's, and is cleared.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_clears_a_dead_git_lock() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[record(&json!({"type": "needs_user"}))]);

        for name in ["index.lock", "refs/heads/main.lock", "refs/needs/main.lock"] {
            let lock =
                File::create(store.path().join(".git").join(name)).expect("creating a git lock");
            lock.set_modified(SystemTime::now() - Duration::from_secs(120))
                .expect("dating a git lock");
        }

        store.append(&[record(
            &json!({"text": "Next.", "topic": "deploy", "type": "needs_user"}),
        )]);

        assert_eq!(store.read(&[]).len(), 2);
        assert_eq!(store.asks("main").len(), 2);
    });
}

/// A log that doesn't end in a newline can't be added to, so the append fails and changes
/// nothing.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_refuses_a_log_cut_short() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.commit_log("alpha", &record(&json!({})).to_string());
        let before = store.git(&["rev-parse", "main"]);

        store
            .append_input(&lines(&[record(&json!({}))]), &[])
            .assert_code(1);

        assert_eq!(store.git(&["rev-parse", "main"]), before);
    });
}

/// The user's git config, and variables that point git at another repo, change nothing.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_ignores_the_users_git_settings() {
    Harness::test(|harness| {
        harness.write(
            ".gitconfig",
            "[commit]\n\tgpgsign = true\n\
             [gpg]\n\tprogram = false\n\
             [core]\n\thooksPath = hooks\n\texcludesFile = ~/ignored\n\
             [color]\n\tui = always\n\
             [diff]\n\tnoprefix = true\n\texternal = false\n\
             [log]\n\tshowSignature = true\n\
             [trailer]\n\tseparators = \"=\"\n",
        );
        harness.write("ignored", "*.jsonl\n");
        harness.set_env("GIT_DIR", "elsewhere");
        harness.set_env("GIT_INDEX_FILE", "elsewhere/index");

        // `Store` runs git itself, which those variables would mislead, so this test looks
        // only at what the command prints.
        let store = Store::new(harness);
        let first = store.append(&[record(&json!({"type": "needs_user"}))]);
        let second = store.append(&[record(&json!({"text": "Next."}))]);

        assert_eq!(
            store
                .read(&[])
                .iter()
                .map(|entry| entry["cursor"].clone())
                .collect::<Vec<_>>(),
            [first, second]
        );
        assert!(
            store
                .succeed(&["needs-refs"], &[])
                .text()
                .starts_with("refs/needs/main ")
        );
    });
}

/// A directory inside another repo isn't a store, and that repo is left alone.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_needs_a_store() {
    Harness::test(|harness| {
        let repo = Store::new(harness);
        let inside = Store::at(harness, "store/inside");

        inside
            .append_input(&lines(&[record(&json!({}))]), &[])
            .assert_code(1);

        assert_eq!(
            repo.git(&["status", "--porcelain", "--untracked-files=all"]),
            ""
        );
    });
}

/// `init` opens a store that's there, but not to write another branch.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn init_keeps_a_store_on_its_branch() {
    Harness::test(|harness| {
        let store = Store::on_branch(harness, "laptop");
        store.append(&[record(&json!({}))]);

        harness.succeed(&["init", store.name()]);
        harness.succeed(&["init", "--branch", "laptop", store.name()]);
        harness
            .run(&["init", "--branch", "studio", store.name()])
            .assert_code(1);

        assert_eq!(store.git(&["symbolic-ref", "HEAD"]), "refs/heads/laptop");
        assert_eq!(store.read(&[]).len(), 1);
    });
}
