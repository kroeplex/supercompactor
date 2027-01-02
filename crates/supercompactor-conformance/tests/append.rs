//! `init` and `append`: what a batch of records becomes in the store, what's refused, and
//! that nothing else on the machine gets in the way.

use std::fs::File;
use std::fs::Permissions;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;

use nix::fcntl::Flock;
use nix::fcntl::FlockArg;
use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::process::Running;
use supercompactor_conformance::record;
use supercompactor_conformance::secrets;
use supercompactor_conformance::store::Store;
use supercompactor_conformance::variables;

/// A batch is one commit, whatever its subjects, and its cursor is that commit.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_commits_a_batch_at_once() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let batch = [
            record::record(&serde_json::json!({})),
            record::record(
                &serde_json::json!({"subject": "beta", "type": "needs_user", "topic": "deploy"}),
            ),
        ];
        let cursor = store.append(&batch);

        assert_eq!(store.git(&["rev-parse", "main"]), cursor);
        assert_eq!(store.git(&["rev-list", "--count", "main"]), "1");
        assert_eq!(
            store.git(&["log", "--format=%an <%ae>, %cn <%ce>"]),
            "Sam Writer <sam@example.com>, Kim Keeper <kim@example.com>"
        );
        assert_eq!(
            store.git(&["log", "--format=%s"]),
            "alpha: summary release_notes; beta: needs_user deploy"
        );
        assert_eq!(
            store.read(&[]),
            batch.map(|record| serde_json::json!({"cursor": cursor, "record": record}))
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
            record::record(&serde_json::json!({})),
            record::record(&serde_json::json!({"text": "Sent them — “done”."})),
        ];

        for record in &records {
            store.append(std::slice::from_ref(record));
        }

        let log = std::fs::read_to_string(store.log("alpha")).expect("reading a log");
        let stored: Vec<serde_json::Value> = log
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

        // A plain file, which nobody can run.
        let entry = store.git(&["ls-tree", "main", "alpha/log.jsonl"]);

        assert!(entry.starts_with("100644 blob "), "{entry}");
    });
}

/// A time is stored in UTC, to the second; fields at their defaults are left out; and fields
/// this version doesn't know are kept.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_normalizes_a_record() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[record::record(&serde_json::json!({
            "time": "2026-12-01T14:00:00.750+02:00",
            "title": "  Write the release notes ",
            "backfill": false,
            "status": null,
            "links": [],
            "mood": {"new": [1, "two"]},
        }))]);

        assert_eq!(
            store.read(&[])[0]["record"],
            record::record(&serde_json::json!({"mood": {"new": [1, "two"]}}))
        );
    });
}

/// Every optional field is stored, those within `source` too, whether this version knows
/// them or not.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_keeps_every_field() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let summary = record::record(&serde_json::json!({
            "as_of": "2026-12-01T11:00:00Z",
            "backfill": true,
            "status": "in review",
            "links": ["https://example.com/pull/59"],
            "continues": "draft_notes",
            "related": ["release", "deploy"],
            "proposed_type": "risk",
            "source": {
                "transcript": "t1",
                "first": "m1",
                "last": "m9",
                "after": "m0",
                "end": "m9",
                "session": "local_1",
                "pages": 2,
            },
        }));
        let ask = record::record(&serde_json::json!({
            "type": "needs_user",
            "action": "Merge the fix",
            "blocking": false,
            "refused": "git push origin main",
        }));
        let batch = [summary, ask];
        store.append(&batch);

        let stored: Vec<serde_json::Value> = store
            .read(&[])
            .iter()
            .map(|entry| entry["record"].clone())
            .collect();

        assert_eq!(stored, batch);
    });
}

/// `--subject` names the subject of each record that doesn't, and a record without a time
/// gets the current one. Blank lines are skipped.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_fills_in_the_subject_and_the_time() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let now = || {
            let mut date = harness.command("date");
            date.args(["-u", "+%Y-%m-%dT%H:%M:%SZ"]);

            Running::start(&mut date, b"")
                .wait()
                .text()
                .trim_end()
                .to_owned()
        };
        harness.set_env("TZ", "Asia/Tokyo");
        let partial = record::record(&serde_json::json!({"subject": null, "time": null}));
        let before = now();
        let finished =
            store.append_input(&format!("\n{partial}\n \t\n\n"), &["--subject", "gamma"]);
        let after = now();

        finished.assert_code(0);

        let stored = store.read(&[])[0]["record"].clone();
        let time = stored["time"].as_str().expect("a time is a string");

        assert_eq!(stored["subject"], "gamma");
        assert!(
            time.len() == before.len() && *before <= *time && *time <= *after,
            "{time} isn't from {before} to {after}"
        );
    });
}

/// A batch with a line that isn't a valid record is refused whole, naming the line.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_refuses_an_invalid_record() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let mark = serde_json::json!({
            "type": "contaminated",
            "session": "local_1",
            "reason": "refusal",
            "state": "contaminated",
        });
        let cases = [
            serde_json::json!({"topic": null}),
            serde_json::json!({"audience": ""}),
            serde_json::json!({"time": "2026-12-01T12:00:00"}),
            serde_json::json!({"time": "yesterday"}),
            serde_json::json!({"type": "progress"}),
            serde_json::json!({"topic": "Release Notes"}),
            serde_json::json!({"topic": "a".repeat(65)}),
            serde_json::json!({"subject": "../etc"}),
            serde_json::json!({"subject": "a".repeat(65)}),
            serde_json::json!({"continues": "Not A Slug"}),
            serde_json::json!({"type": "decision", "proposed_type": "risk"}),
            serde_json::json!({"proposed_type": "decision"}),
            serde_json::json!({"action": "Merge it"}),
            serde_json::json!({"blocking": true}),
            serde_json::json!({"refused": "git push"}),
            serde_json::json!({"type": "needs_user", "action": " "}),
            serde_json::json!({"type": "needs_user", "action": "Merge the fix\nthen tag it"}),
            serde_json::json!({"type": "needs_user", "refused": "git commit -m 'Fix\nthe loop'"}),
            serde_json::json!({"as_of": "2026-12-01T12:00:01Z"}),
            serde_json::json!({"session": "local_1"}),
            serde_json::json!({"type": "contaminated"}),
            serde_json::json!({"type": "holding"}),
            record::with(mark, &serde_json::json!({"state": "unsure"})),
        ];

        for fields in cases {
            let batch = [
                record::record(&serde_json::json!({})),
                record::record(&fields),
            ];
            let finished = store.append_input(&record::lines(&batch), &[]);

            assert_eq!(finished.code, 2, "{fields}: {}", finished.stderr);
            assert!(finished.stderr.contains("line 2"), "{}", finished.stderr);
        }

        assert_eq!(store.read(&[]), Vec::<serde_json::Value>::new());
    });
}

/// A subject's name can have capitals, digits, `_` and `-`, a topic's digits and `_`, and
/// both 64 characters.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_takes_every_valid_name() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let batch = [
            record::record(
                &serde_json::json!({"subject": "Docs_site-2", "topic": "release_2_notes"}),
            ),
            record::record(
                &serde_json::json!({"subject": "a".repeat(64), "topic": "b".repeat(64)}),
            ),
        ];
        store.append(&batch);

        assert_eq!(
            store
                .read(&[])
                .iter()
                .map(|entry| entry["record"].clone())
                .collect::<Vec<_>>(),
            batch
        );
    });
}

/// Input that isn't records of the subject that's given is refused, and so is none at all.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_refuses_what_isnt_a_record() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let other = record::lines(&[record::record(&serde_json::json!({"subject": "beta"}))]);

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

        assert_eq!(store.read(&[]), Vec::<serde_json::Value>::new());
    });
}

/// A key never reaches the store, whichever field of a record it's in.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_blanks_keys() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let (kind, secret) = secrets::samples().swap_remove(0);
        store.append(&[secrets::ask(&secret)]);
        let log = std::fs::read_to_string(store.log("alpha")).expect("reading a log");

        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&log).expect("a log's line is JSON"),
            secrets::ask(&format!("[redacted {kind}]"))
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
                let text = |part| {
                    record::record(
                        &serde_json::json!({"text": format!("Writer {i}, part {part}.")}),
                    )
                };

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
        let started = Instant::now();
        store.append(&[record::record(&serde_json::json!({}))]);
        let usual = started.elapsed();
        let file = File::create(store.path().join(".git/supercompactor.lock"))
            .expect("creating the lock file");
        let lock = Flock::lock(file, FlockArg::LockExclusive)
            .map_err(|(_, error)| error)
            .expect("taking the lock");
        let mut append = store.start_append(&[record::record(&serde_json::json!({}))]);

        assert!(append.outlasts(usual * 3 + Duration::from_millis(500)));
        assert_eq!(store.read(&[]).len(), 1);

        drop(lock);

        append.wait().assert_code(0);

        assert_eq!(store.read(&[]).len(), 2);
    });
}

/// What a writer that crashed left uncommitted isn't in the store, even if git already has it
/// staged: `read` doesn't show it, an append to another subject leaves it out, and the next one
/// to the same log drops it, whole lines too.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_drops_a_crashed_writers_lines() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let of = |subject: &str, text: &str| {
            record::record(&serde_json::json!({"subject": subject, "text": text}))
        };
        store.append(&[of("alpha", "Kept.")]);

        for subject in ["alpha", "beta"] {
            let left = of(subject, "Left.");
            store.leave(subject, &format!("{left}\n{{\"time\": \"2026-12-"));
        }

        assert_eq!(store.read_field("text", &[]), ["Kept."]);

        store.git(&["add", "--force", "beta"]);
        store.append(&[of("gamma", "Other.")]);

        assert_eq!(store.read_field("text", &[]), ["Kept.", "Other."]);

        store.append(&[of("alpha", "Next."), of("beta", "First.")]);

        assert_eq!(
            store.read_field("text", &[]),
            ["Kept.", "Other.", "Next.", "First."]
        );
        assert_eq!(store.git(&["status", "--porcelain"]), "");
    });
}

/// A lock that git left behind over a minute ago is a dead process's, and is cleared.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_clears_a_dead_git_lock() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[record::record(&serde_json::json!({"type": "needs_user"}))]);

        for name in ["index.lock", "refs/heads/main.lock", "refs/needs/main.lock"] {
            let lock =
                File::create(store.path().join(".git").join(name)).expect("creating a git lock");
            lock.set_modified(SystemTime::now() - Duration::from_secs(120))
                .expect("dating a git lock");
        }

        store.append(&[record::record(
            &serde_json::json!({"text": "Next.", "topic": "deploy", "type": "needs_user"}),
        )]);

        assert_eq!(store.read(&[]).len(), 2);
        assert_eq!(store.asks("main").len(), 2);
    });
}

/// A newer lock is another git process's, which may still be writing, so the append fails
/// and leaves it. So is one from the future, made before the clock was set back.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_respects_a_live_git_lock() {
    let half_a_minute = Duration::from_secs(30);
    let times = [
        SystemTime::now() - half_a_minute,
        SystemTime::now() + half_a_minute * 10,
    ];

    for (name, time) in ["index.lock", "refs/heads/main.lock"]
        .into_iter()
        .zip(times)
    {
        Harness::test(|harness| {
            let store = Store::new(harness);
            store.append(&[record::record(&serde_json::json!({}))]);
            let lock = store.path().join(".git").join(name);
            File::create(&lock)
                .and_then(|lock| lock.set_modified(time))
                .expect("making a git lock");

            store
                .append_input(
                    &record::lines(&[record::record(&serde_json::json!({}))]),
                    &[],
                )
                .assert_code(1);

            assert!(lock.exists(), "{name}");
            assert_eq!(store.read(&[]).len(), 1, "{name}");
        });
    }
}

/// With no branch checked out, a commit would be on none, and so never read.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_needs_a_branch() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[record::record(&serde_json::json!({}))]);
        store.git(&["checkout", "-q", "--detach"]);

        let finished = store.append_input(
            &record::lines(&[record::record(&serde_json::json!({}))]),
            &[],
        );

        finished.assert_code(1);

        assert_eq!(finished.text(), "");
        assert_eq!(store.git(&["rev-list", "--count", "main"]), "1");
    });
}

/// A log that doesn't end in a newline can't be added to, so the append fails and changes
/// nothing.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_refuses_a_log_cut_short() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.commit_log("alpha", &record::record(&serde_json::json!({})).to_string());
        let before = store.git(&["rev-parse", "main"]);

        store
            .append_input(
                &record::lines(&[record::record(&serde_json::json!({}))]),
                &[],
            )
            .assert_code(1);

        assert_eq!(store.git(&["rev-parse", "main"]), before);
    });
}

/// Writes a hook for each event that a commit has to `directory`, and returns the events. Each
/// hook fails, and leaves a file that says it ran.
fn write_hooks(harness: &Harness, directory: &str) -> [&'static str; 8] {
    let events = [
        "pre-commit",
        "prepare-commit-msg",
        "commit-msg",
        "post-commit",
        "post-checkout",
        "post-index-change",
        "pre-auto-gc",
        "reference-transaction",
    ];

    for event in events {
        let hook = harness.write(
            &format!("{directory}/{event}"),
            "#!/bin/sh\ntouch ~/ran\nexit 1\n",
        );

        std::fs::set_permissions(hook, Permissions::from_mode(0o755))
            .expect("making a hook executable");
    }

    events
}

/// No git hook runs, whether it's in the user's own directory, git's config, or the repo: it
/// could stop an append or wait for an answer, and nobody is there to give one. Hooks in git's
/// config need git 2.54. In 2.54 itself, an event can't be switched off, so some run there,
/// and the Python fails this too.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_runs_no_hooks() {
    let ask = record::record(&serde_json::json!({"type": "needs_user"}));

    Harness::test(|harness| {
        let events = write_hooks(harness, "hooks").join("\n\tevent = ");
        harness.write(
            ".gitconfig",
            format!(
                "[core]\n\thooksPath = ~/hooks\n\
                 [hook \"mine\"]\n\tcommand = touch ~/ran\n\tevent = {events}\n"
            ),
        );
        let store = Store::new(harness);
        store.append(std::slice::from_ref(&ask));

        assert_eq!(store.read(&[]).len(), 1);
        assert!(!harness.path("ran").exists());
    });

    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(std::slice::from_ref(&ask));

        // Undoing what a crash left is a checkout, which has a hook of its own.
        std::fs::File::options()
            .append(true)
            .open(store.log("alpha"))
            .and_then(|mut log| log.write_all(b"{\"time\": "))
            .expect("writing what a crash leaves");

        write_hooks(harness, "store/.git/hooks");
        store.append(&[record::with(ask, &serde_json::json!({"topic": "rollout"}))]);

        assert_eq!(store.read(&[]).len(), 2);
        assert!(!harness.path("ran").exists());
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
             [core]\n\tautocrlf = true\n\texcludesFile = ~/ignored\n\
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
        let first = store.append(&[record::record(&serde_json::json!({"type": "needs_user"}))]);
        let second = store.append(&[record::record(&serde_json::json!({"text": "Next."}))]);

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

        // Another program may read the logs themselves.
        let log = std::fs::read_to_string(store.log("alpha")).expect("reading a log");

        assert!(!log.contains('\r'), "{log:?}");
    });
}

/// Git sets some of these for the hooks that it runs, and a person could set any.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_ignores_variables_that_point_git_elsewhere() {
    for (name, value) in [
        ("GIT_COMMON_DIR", "elsewhere"),
        ("GIT_DIR", "elsewhere"),
        ("GIT_INDEX_FILE", "elsewhere/index"),
        ("GIT_NAMESPACE", "elsewhere"),
        ("GIT_OBJECT_DIRECTORY", "elsewhere"),
        ("GIT_WORK_TREE", "elsewhere"),
    ] {
        variables::assert_ignored(name, value);
    }
}

/// Git doesn't write what it finds in the directories that this variable names, so the store would
/// lose that once the variable is gone.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_writes_what_another_repo_already_has() {
    Harness::test(|harness| {
        let records = [marks::summary("shared", "12:00")];
        let other = Store::on_branch(harness, "other");
        other.append(&records);
        let objects = other.path().join(".git/objects");
        let objects = objects.to_str().expect("a scratch path is UTF-8");

        harness.set_env("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects);
        let store = Store::new(harness);
        store.append(&records);
        harness.unset_env("GIT_ALTERNATE_OBJECT_DIRECTORIES");

        assert!(store.shows("shared"));
    });
}

/// A directory inside another repo isn't a store, and that repo is left alone.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_needs_a_store() {
    Harness::test(|harness| {
        let repo = Store::new(harness);
        let inside = Store::at(harness, "store/inside");
        std::fs::create_dir(inside.path()).expect("creating a directory in the repo");

        inside
            .append_input(
                &record::lines(&[record::record(&serde_json::json!({}))]),
                &[],
            )
            .assert_code(1);

        assert_eq!(repo.git(&["rev-list", "--all", "--count"]), "0");
        assert_eq!(
            repo.git(&["status", "--porcelain", "--untracked-files=all"]),
            ""
        );
    });
}

/// Git packs a store now and then, as it does for any repo, so that it doesn't slow down. It
/// doesn't if the user has turned that off.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_lets_git_pack_the_store() {
    for (is_on, packs) in [(None, true), (Some("true"), true), (Some("false"), false)] {
        Harness::test(|harness| {
            let store = Store::new(harness);

            // As soon as there's anything to pack, and before the append is done.
            for (setting, value) in [
                ("maintenance.gc.enabled", "false"),
                ("maintenance.loose-objects.enabled", "true"),
                ("maintenance.loose-objects.auto", "1"),
                ("maintenance.autoDetach", "false"),
            ] {
                store.git(&["config", setting, value]);
            }

            if let Some(is_on) = is_on {
                store.git(&["config", "maintenance.auto", is_on]);
            }

            store.append(&[record::record(&serde_json::json!({}))]);

            let counts = store.git(&["count-objects", "-v"]);

            assert_eq!(!counts.contains("\nin-pack: 0\n"), packs, "{counts}");
        });
    }
}

/// Two subjects whose IDs differ only in case may have the same file in the store's directory,
/// on a computer that doesn't tell those apart. Whether or not the second one is taken there,
/// neither ever loses a record.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_keeps_subjects_apart_that_differ_in_case() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let subjects = ["alpha", "Alpha", "alpha", "Alpha"];
        let mut taken = Vec::new();

        for subject in subjects {
            let record = record::record(&serde_json::json!({"subject": subject}));
            let finished = store.append_input(&record::lines(&[record]), &[]);

            if finished.code == 0 {
                taken.push(subject);
            }
        }

        for subject in ["alpha", "Alpha"] {
            let expected = taken.iter().filter(|name| **name == subject).count();
            let log = store.try_git(&["show", &format!("main:{subject}/log.jsonl")]);

            assert_eq!(log.text().lines().count(), expected, "{subject}: {taken:?}");
        }

        assert_eq!(taken.iter().filter(|name| **name == "alpha").count(), 2);
    });
}

/// A store is a directory like any other, and can be moved.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn init_makes_a_store_that_can_be_moved() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        store.append(&[record::record(&serde_json::json!({}))]);

        std::fs::rename(store.path(), harness.path("moved")).expect("moving the store");
        let moved = Store::at(harness, "moved");

        assert_eq!(moved.git(&["status", "--porcelain"]), "");
        assert_eq!(moved.read(&[]).len(), 1);
    });
}

/// `init` opens a store that's there, but not to write another branch.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn init_keeps_a_store_on_its_branch() {
    Harness::test(|harness| {
        let store = Store::on_branch(harness, "laptop");
        store.append(&[record::record(&serde_json::json!({}))]);

        harness.succeed(&["init", store.name()]);
        harness.succeed(&["init", "--branch", "laptop", store.name()]);
        harness
            .run(&["init", "--branch", "studio", store.name()])
            .assert_code(1);

        assert_eq!(store.git(&["symbolic-ref", "HEAD"]), "refs/heads/laptop");
        assert_eq!(store.read(&[]).len(), 1);
    });
}
