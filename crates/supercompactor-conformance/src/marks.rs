//! Marks on sessions, as the `contamination` commands make, show and end them, and what they
//! hold back.

use crate::process::Finished;
use crate::record;
use crate::session;
use crate::store::Store;

/// The setting that switches holding on, at a time.
pub const HOLDING: &str = "SUPERCOMPACTOR_ENFORCE_FLAGS_FROM";

/// A stop, as a mark's evidence lists it: the reply `message`, stopped at `clock`.
pub fn stop(message: &str, clock: &str, transcript: &str) -> serde_json::Value {
    serde_json::json!({
        "message": message,
        "time": session::at(clock),
        "transcript": transcript,
    })
}

/// A mark on `local_1` for a reply stopped at `clock`, as it's stored, with each of `fields`
/// set, a null one being left out.
pub fn mark(clock: &str, fields: &serde_json::Value) -> serde_json::Value {
    let mark = serde_json::json!({
        "type": "contaminated",
        "topic": "contaminated_refusal_local_1",
        "time": session::at(clock),
        "session": "local_1",
        "reason": "refusal",
        "state": "contaminated",
        "evidence": [stop("r1", clock, "t1")],
    });

    record::with(record::record(&mark), fields)
}

/// The record that holding was switched on at `time`.
pub fn switch_on(time: &str) -> serde_json::Value {
    record::record(&serde_json::json!({
        "type": "holding",
        "topic": "holding",
        "enforce_from": time,
    }))
}

/// A summary on `topic` that was read from the transcript `t1` and written at `clock`.
pub fn summary(topic: &str, clock: &str) -> serde_json::Value {
    record::record(&serde_json::json!({
        "topic": topic,
        "time": session::at(clock),
        "source": {"transcript": "t1", "session": "local_1"},
    }))
}

impl Store<'_> {
    /// Runs `contamination scan` on `session` as `alpha`'s, with `extra` arguments.
    pub fn scan(&self, session: &str, extra: &[&str]) -> Finished {
        let arguments = ["--subject", "alpha", "--session", session];

        self.run(&["contamination", "scan"], &[&arguments, extra].concat())
    }

    /// Scans `session` and returns whether that appended anything, which it prints a cursor
    /// for.
    #[track_caller]
    pub fn has_change(&self, session: &str) -> bool {
        let finished = self.scan(session, &[]);

        finished.assert_code(0);

        !finished.text().is_empty()
    }

    /// Has Sam decide on `local_1`'s mark: `clear` or `hold`.
    pub fn decide(&self, decision: &str, extra: &[&str]) -> Finished {
        let arguments = ["--subject", "alpha", "--session", "local_1", "--by", "Sam"];

        self.run(&["contamination", decision], &[&arguments, extra].concat())
    }

    /// Each mark that `list` shows with these arguments, under this name of the command:
    /// `contamination`, or `flag`.
    #[track_caller]
    pub fn list(&self, command: &str, extra: &[&str]) -> Vec<serde_json::Value> {
        self.succeed(&[command, "list"], &[&["--json"], extra].concat())
            .json()
            .as_array()
            .expect("the list is an array")
            .clone()
    }

    /// Each mark that `contamination list` shows.
    #[track_caller]
    pub fn marks(&self) -> Vec<serde_json::Value> {
        self.list("contamination", &[])
    }

    /// The state of `local_1`'s mark, and whether it holds the session.
    #[track_caller]
    pub fn state(&self) -> (String, bool) {
        let marks = self.marks();
        let mark = marks
            .iter()
            .find(|mark| mark["session"] == "local_1")
            .expect("local_1 has a mark");

        (
            mark["state"].as_str().expect("a state is text").to_owned(),
            mark["held"].as_bool().expect("held is true or false"),
        )
    }

    /// Whether `local_1`'s mark holds it.
    #[track_caller]
    pub fn is_held(&self) -> bool {
        self.state().1
    }

    /// The marks' records, without what varies or is only for a person to read.
    #[track_caller]
    pub fn stored_marks(&self) -> Vec<serde_json::Value> {
        self.read(&[])
            .iter()
            .map(|entry| entry["record"].clone())
            .filter(|record| record["type"] == "contaminated")
            .map(|record| {
                record::with(
                    record,
                    &serde_json::json!({"time": null, "title": null, "text": null}),
                )
            })
            .collect()
    }

    /// The topics that `snapshot` shows of `alpha`, each with its state.
    #[track_caller]
    pub fn shown(&self) -> Vec<(String, String)> {
        let snapshots = self.succeed(&["snapshot"], &["--json"]).json();
        let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_owned();

        snapshots[0]["topics"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|topic| (text(&topic["topic"]), text(&topic["state"])))
            .collect()
    }

    /// Whether `snapshot` shows `topic`.
    #[track_caller]
    pub fn shows(&self, topic: &str) -> bool {
        self.shown().iter().any(|(shown, _)| shown == topic)
    }
}
