//! How the store gets on with the git that it's given.

use std::os::unix::fs::PermissionsExt;

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::process::Running;
use supercompactor_conformance::store::Store;
use supercompactor_conformance::variables;

/// The Python ignores only those that name a directory.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_ignores_the_rest_of_gits_variables() {
    for (name, value) in [
        ("GIT_GLOB_PATHSPECS", "1"),
        ("GIT_ICASE_PATHSPECS", "1"),
        ("GIT_LITERAL_PATHSPECS", "1"),
        ("GIT_NOGLOB_PATHSPECS", "1"),
        ("GIT_QUARANTINE_PATH", "elsewhere"),
        ("GIT_REFERENCE_BACKEND", "reftable"),
    ] {
        variables::assert_ignored(name, value);
    }
}

/// Git sets more variables for this hook than for any other, and keeps what's pushed apart from the
/// repo until it ends.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn append_works_in_a_pre_receive_hook() {
    Harness::test(|harness| {
        let store = Store::new(harness);
        let git = |arguments: &[&str]| {
            Running::start(harness.command("git").args(arguments), b"")
                .wait()
                .assert_code(0);
        };
        let record = harness.write("record.json", marks::summary("pushed", "12:00").to_string());
        let script = format!(
            "#!/bin/sh\nexec '{}' append --store '{}' < '{}'\n",
            harness.binary().display(),
            store.name(),
            record.display()
        );

        git(&["init", "--bare", "shared"]);
        git(&["init", "work"]);
        let hook = harness.write("shared/hooks/pre-receive", script);
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755))
            .expect("making a hook executable");

        git(&["-C", "work", "commit", "--allow-empty", "--message=Work"]);
        git(&["-C", "work", "push", "../shared", "HEAD:main"]);

        assert!(store.shows("pushed"));
    });
}
