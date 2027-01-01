//! `drive` tells more of what it does.

use supercompactor_conformance::drive;
use supercompactor_conformance::drive::Driven;
use supercompactor_conformance::harness::Harness;

use crate::computer;

/// A subject that nobody has read for a day has to differ from one that has just failed, or that's
/// being restarted.
#[test]
#[ignore = "needs SUPERCOMPACTOR_BIN"]
fn drive_has_status_say_since_when_it_failed_or_stopped() {
    Harness::test(|harness| {
        let driven = Driven::new(harness, &computer::entries(), None);
        let fail_once = |name: &str| format!("{} > /dev/null; exit 75", driven.answer_once(name));
        driven.answer(1, "exit 75");
        driven.answer(2, &fail_once("again"));
        driven.answer(3, &driven.answer_once("go"));

        let look = || {
            let status = driven.states.status(&driven.store, &[]).remove(0);

            (status["state"].clone(), status["since"].clone())
        };
        let failed_at = || {
            let error = driven.wait_for_file("driver-error");

            error.split(' ').next().unwrap_or_default().to_owned()
        };

        let drive = driven.start(&[]);
        driven.wait_for_calls(2);
        let first = failed_at();

        assert_eq!(look(), ("failing".into(), first.as_str().into()));

        harness.write("again", "");
        driven.wait_for_calls(3);
        let last = failed_at();

        assert_ne!(last, first);
        assert_eq!(look(), ("failing".into(), first.as_str().into()));

        harness.write("go", "");
        driven.wait_for("driver-error", None);

        assert_eq!(look(), ("ok".into(), serde_json::Value::Null));

        drive::stop(drive);
        let (state, since) = look();

        assert_eq!(state, "stopped");
        assert!(since.as_str() > Some(&last), "{since}");
    });
}
