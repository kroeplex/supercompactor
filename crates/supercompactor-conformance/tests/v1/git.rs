//! How the store gets on with the git that it's given.

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::store::Store;

/// Git sets some of these for the hooks that it runs, and a person could set any.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn store_ignores_gits_own_variables() {
    for (name, value) in [
        ("GIT_ALTERNATE_OBJECT_DIRECTORIES", "elsewhere"),
        ("GIT_COMMON_DIR", "elsewhere"),
        ("GIT_DIR", "elsewhere"),
        ("GIT_GLOB_PATHSPECS", "1"),
        ("GIT_ICASE_PATHSPECS", "1"),
        ("GIT_INDEX_FILE", "elsewhere/index"),
        ("GIT_LITERAL_PATHSPECS", "1"),
        ("GIT_NAMESPACE", "elsewhere"),
        ("GIT_NOGLOB_PATHSPECS", "1"),
        ("GIT_OBJECT_DIRECTORY", "elsewhere"),
        ("GIT_REFERENCE_BACKEND", "reftable"),
        ("GIT_WORK_TREE", "elsewhere"),
    ] {
        Harness::test(|harness| {
            harness.set_env(name, value);

            let store = Store::new(harness);
            let first = store.append(&[marks::summary("one", "12:00")]);
            store.append(&[marks::summary("two", "12:01")]);

            assert!(store.log("alpha").exists(), "{name}");
            assert!(store.shows("one"), "{name}");
            assert!(store.shows("two"), "{name}");
            assert!(store.marks().is_empty(), "{name}");

            let added = store.read_field("topic", &["--since", &first]);

            assert_eq!(added, ["two"], "{name}");
        });
    }
}
