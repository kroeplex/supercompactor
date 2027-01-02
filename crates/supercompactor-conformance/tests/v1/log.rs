//! `log` prints every record of a subject, and only says of what's hidden that it's there.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::store::Store;

/// A program that shows what became of things goes by nothing else, so it has to hear of each
/// record, in the order that snapshot goes by. Of what's hidden, it hears only that it's there.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn log_prints_every_branchs_records_and_what_is_hidden_only_by_its_place() {
    Harness::test(|harness| {
        let one = r#"{"time":"2026-12-01T10:00:00Z","subject":"alpha","type":"summary","topic":"one","title":"Notes","text":"Text","audience":"team"}"#;
        let two = r#"{"time":"2026-12-01T11:00:00Z","subject":"alpha","type":"summary","topic":"two","title":"Notes","text":"Text","audience":"team"}"#;
        let stopped = r#"{"time":"2026-12-01T12:01:00Z","subject":"alpha","type":"contaminated","topic":"stopped","title":"Stopped","text":"A call.","audience":"team","session":"local_1","reason":"refusal","state":"contaminated","evidence":[{"message":"m1","time":"2026-12-01T12:00:00Z","transcript":"t1"}]}"#;
        let secret = r#"{"time":"2026-12-01T13:00:00Z","subject":"alpha","type":"summary","topic":"secret","title":"Notes","text":"Text","audience":"team","source":{"transcript":"t1"}}"#;
        let unclear = r#"{"time":"soon:00:00Z","subject":"alpha","type":"summary","topic":"secret","title":"Notes","text":"Text","audience":"team","source":{"transcript":"t1"}}"#;
        let newer = r#"{"time":"2026-12-01T15:00:00Z","subject":"alpha","type":"from_the_future","password":"x"}"#;
        let newer_mark = r#"{"time":"2026-12-01T16:00:00Z","subject":"alpha","type":"contaminated","topic":"stopped","title":"Stopped","text":"New words.","audience":"team","session":"local_2","reason":"refusal","state":"newer","evidence":[{"message":"m1","time":"2026-12-01T12:00:00Z","transcript":"t1"}]}"#;

        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let store = Store::new(harness);
        store.commit_log(
            "alpha",
            &[one, stopped, secret, unclear, newer, newer_mark]
                .map(|line| format!("{line}\n"))
                .concat(),
        );
        store.git(&["checkout", "--quiet", "-b", "laptop"]);
        store.commit_log("alpha", &format!("{one}\n{two}\n"));

        let printed = store.succeed(&["log"], &["--subject", "alpha"]);

        // What's on both branches is there once, as the first one has it. A name is the SHA-256 of
        // the line, as other tools work it out too.
        let line = |branch: &str, line: u32, name: &str, rest: &str| {
            format!(
                r#"{{"subject":"alpha","branch":"{branch}","line":{line},"name":"{name}",{rest}}}"#
            )
        };
        let shown = |record: &str, problem: &str| {
            format!(r#""hidden":false,"record":{record},"problem":{problem}"#)
        };
        let hidden = r#""hidden":true,"record":null,"problem":null"#;
        let stand_in = r#"{"time":"2026-12-01T16:00:00Z","subject":"alpha","type":"contaminated","topic":"contaminated_refusal_local_2","title":"Stopped by the model's safeguards","text":"This mark can't be read. It may be from a newer version of supercompactor. It stands until a person clears it.","audience":"team","session":"local_2","reason":"refusal","state":"contaminated","evidence":[{"message":"m1","time":"2026-12-01T12:00:00Z","transcript":"t1"}]}"#;

        let expected = [
            line(
                "laptop",
                1,
                "f0ac1cd4d22525c990c8c4d44cba0d2504165b1620c0f7d1f39e8a9ef399f8d5",
                &shown(one, "null"),
            ),
            line(
                "laptop",
                2,
                "4a5303df104dfa123751b20b41b4e47e12438d0910d9812cd25f63287444bb5e",
                &shown(two, "null"),
            ),
            line(
                "main",
                2,
                "a1baa6cd073f42f181963cd8a4749da43daa759b2ac76036a6563736f4cac4b5",
                &shown(stopped, "null"),
            ),
            line(
                "main",
                3,
                "7972540b51765b9d31b0b628df4fb1963071fd3b1ecb17bfd35ae22051e50018",
                hidden,
            ),
            line(
                "main",
                4,
                "ce46c1eec0e9a15e4616a202adf9c4a192c54e49be6926cfc44289762751f601",
                hidden,
            ),
            line(
                "main",
                5,
                "cf11238d1af342786485df8fedbf9a275d0808f06605f2080533cd9ec5d28a36",
                &shown(
                    newer,
                    r#"{"field":"type","message":"isn't a type of record"}"#,
                ),
            ),
            line(
                "main",
                6,
                "f498f6039bbbb2723a1a3392010408bea7c1ecb9697fc14582c9eebc2a0b4a84",
                &shown(
                    stand_in,
                    r#"{"field":"state","message":"isn't contaminated, looks_clean or cleared"}"#,
                ),
            ),
        ];
        let printed: Vec<&str> = printed.text().lines().collect();

        assert_eq!(printed, expected);
    });
}
