//! A computer with a session of a subject, whose every word is recognized if a command prints it.

use std::collections::BTreeMap;
use std::path::Path;

use supercompactor_conformance::harness::Harness;
use supercompactor_conformance::marks;
use supercompactor_conformance::process::Finished;
use supercompactor_conformance::record;
use supercompactor_conformance::session;
use supercompactor_conformance::session::Session;
use supercompactor_conformance::state::States;
use supercompactor_conformance::store::Store;

/// What the session's own words have in them.
pub const SECRET: &str = "Secret";

/// What its transcripts start with: a turn that left a step open, and a program that runs.
pub fn entries() -> Vec<serde_json::Value> {
    let plan = serde_json::json!({
        "items": [{"content": "Secret step", "status": "in_progress"}],
    });
    let build = serde_json::json!({"command": "make Secret", "run_in_background": true});
    let started = "Command running in background with ID: b1. Output is being written to: x";

    vec![
        session::prompt("p1", "12:00", "Secret plans"),
        session::tool_call("m1", "12:01", "c1", "mcp__ccd_turn__update_plan", &plan),
        session::tool_result("m2", "12:01", "c1", &serde_json::json!("Updated.")),
        session::tool_call("m3", "12:02", "c2", "Bash", &build),
        session::tool_result("m4", "12:02", "c2", &serde_json::json!(started)),
        session::reply("m5", "12:03", "Secret answer"),
    ]
}

/// The sessions that `status` has for a subject, and whether each is held.
pub fn held(status: &serde_json::Value) -> Vec<(&str, bool)> {
    let flags = status["flags"].as_array().expect("the flags are an array");
    let mut held: Vec<(&str, bool)> = flags
        .iter()
        .map(|flag| {
            let session = flag["session"].as_str().expect("a session is text");

            (session, flag["held"] == true)
        })
        .collect();
    held.sort_unstable();

    held
}

/// Checks that a program finds each held session in what `status` says, whether it goes by the
/// first mark on a session or by any, or by the `flags` of earlier versions, which are one for each
/// session.
#[track_caller]
fn assert_consistent(status: &serde_json::Value) {
    let mut by_first: BTreeMap<&str, bool> = BTreeMap::new();
    let mut by_any: BTreeMap<&str, bool> = BTreeMap::new();

    for mark in status["marks"].as_array().expect("the marks are an array") {
        let session = mark["session"].as_str().expect("a session is text");
        let is_held = mark["held"] == true;

        by_first.entry(session).or_insert(is_held);
        *by_any.entry(session).or_default() |= is_held;
    }

    let flags: Vec<(&str, bool)> = by_any
        .iter()
        .map(|(&session, &is_held)| (session, is_held))
        .collect();

    assert_eq!(by_first, by_any, "{status}");
    assert_eq!(held(status), flags, "{status}");

    let is_held = if let Some(session) = status["session"].as_str() {
        Some(by_any.get(session).copied().unwrap_or_default())
    } else {
        // It could be any of them.
        by_any.values().any(|&is_held| is_held).then_some(true)
    };

    assert_eq!(status["held"], serde_json::json!(is_held), "{status}");
}

/// The session `local_1`, its subject `alpha`, and the store that has a summary of it, on a
/// computer that holds marked sessions.
pub struct Computer<'a> {
    pub harness: &'a Harness,
    pub store: Store<'a>,
    pub states: States<'a>,
    pub session: Session<'a>,
}

impl<'a> Computer<'a> {
    pub fn new(harness: &'a Harness) -> Self {
        harness.set_env(marks::HOLDING, "2026-12-01T00:00:00Z");

        let computer = Self {
            harness,
            store: Store::new(harness),
            states: States::new(harness),
            session: Session::with_transcript(harness, "local_1", "t1", &entries()),
        };

        let summary = serde_json::json!({"title": "Secret work", "text": "Secret work."});
        computer
            .store
            .append(&[record::with(marks::summary("work", "12:30"), &summary)]);
        computer.states.add_driven("alpha", "local_1");
        computer.states.write("alpha", "cursor", "m5");

        computer
    }

    /// Writes this text in place of what the current transcript holds.
    pub fn write(&self, text: &str) {
        std::fs::write(self.session.path(), text).expect("writing a transcript");
    }

    /// Commits what `change` makes of the subject's log.
    pub fn commit_log(&self, change: impl FnOnce(&str) -> String) {
        let log = std::fs::read_to_string(self.store.log("alpha")).expect("reading a log");

        self.store.commit_log("alpha", &change(&log));
    }

    pub fn turns(&self) -> Finished {
        let arguments = ["local_1", "--subject", "alpha"];

        self.store.run(&["claude-code", "turns"], &arguments)
    }

    /// What `readable` says of these sessions.
    pub fn readable(&self, sessions: &[&str]) -> Finished {
        self.store.run(&["claude-code", "readable"], sessions)
    }

    /// What `status` says of `subject` as JSON.
    #[track_caller]
    pub fn status(&self, subject: &str) -> serde_json::Value {
        let status = self
            .states
            .status(&self.store, &["--subject", subject])
            .remove(0);

        assert_consistent(&status);

        status
    }

    /// The table that `status` prints.
    #[track_caller]
    pub fn table(&self) -> String {
        let states = self.harness.path("states");
        let states = states.to_str().expect("a scratch path is UTF-8");
        let table = self.store.succeed(&["status"], &["--states", states]);

        table.text().to_owned()
    }

    /// Whether `status` has the session held.
    #[track_caller]
    pub fn is_held(&self) -> bool {
        held(&self.status("alpha")).contains(&("local_1", true))
    }

    /// Checks that `readable` doesn't let a program read the session, and says so by its exit
    /// status.
    #[track_caller]
    fn assert_unreadable(&self, case: &str) {
        let finished = self.readable(&["local_1", "--json"]);

        let answer = finished.json()[0]["readable"].clone();

        finished.assert_code(if answer == false { 3 } else { 1 });
        assert_ne!(answer, true, "{case}");
        assert!(!finished.text().contains(SECRET), "{case}");
    }

    /// Checks that `status` has the session held, that `readable` says so too, and that neither
    /// they nor `turns` give out anything of it.
    #[track_caller]
    pub fn assert_held(&self, case: &str) {
        let status = self.status("alpha");

        assert!(self.is_held(), "{case}: {status}");

        for printed in [&status.to_string(), &self.table(), self.turns().text()] {
            assert!(!printed.contains(SECRET), "{case}: {printed}");
        }

        self.assert_unreadable(case);
    }
}

/// Puts a directory in the place of a file, which can't be read as one.
pub fn replace(path: &Path) {
    std::fs::remove_file(path).expect("removing a file");
    std::fs::create_dir(path).expect("making a directory in its place");
}
