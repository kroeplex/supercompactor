//! Git's own variables, which could mislead a command that runs git.

use crate::harness::Harness;
use crate::marks;
use crate::store::Store;

/// Checks that a store gets its records, and gives them out, while git's variable `name` is set to
/// `value`, and also once it's gone.
#[track_caller]
pub fn assert_ignored(name: &str, value: &str) {
    Harness::test(|harness| {
        harness.set_env(name, value);

        let store = Store::new(harness);
        let first = store.append(&[marks::summary("one", "12:00")]);
        store.append(&[marks::summary("two", "12:01")]);

        for state in ["set", "gone"] {
            assert!(store.log("alpha").exists(), "{name} is {state}");
            assert!(store.shows("one"), "{name} is {state}");
            assert!(store.shows("two"), "{name} is {state}");
            assert!(store.marks().is_empty(), "{name} is {state}");

            let added = store.read_field("topic", &["--since", &first]);

            assert_eq!(added, ["two"], "{name} is {state}");

            harness.unset_env(name);
        }
    });
}
