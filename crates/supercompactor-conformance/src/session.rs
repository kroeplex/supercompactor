//! A made-up agent session in the harness's home, where the desktop app keeps its record and
//! Claude Code keeps its transcripts.

use std::path::PathBuf;

use crate::harness::Harness;
use crate::record;

/// Where the desktop app keeps its profiles, under the user's home.
const PROFILES: &str = if cfg!(target_os = "macos") {
    "Library/Application Support"
} else {
    ".config"
};

/// Where Claude Code keeps the transcripts of one project, under the user's home.
const PROJECT: &str = ".claude/projects/-home-sam-service";

/// A day's time in the form that transcripts use, for `clock`, such as `12:30`.
pub fn at(clock: &str) -> String {
    format!("2026-12-01T{clock}:00.000Z")
}

/// An entry of a transcript, with the message ID `id`, and each of `fields` set.
pub fn entry(r#type: &str, id: &str, clock: &str, fields: &serde_json::Value) -> serde_json::Value {
    let envelope = serde_json::json!({
        "type": r#type,
        "uuid": id,
        "timestamp": at(clock),
        "isSidechain": false,
    });

    record::with(envelope, fields)
}

/// What a person wrote.
pub fn prompt(id: &str, clock: &str, text: &str) -> serde_json::Value {
    entry(
        "user",
        id,
        clock,
        &serde_json::json!({"message": {"role": "user", "content": text}}),
    )
}

/// A reply that ended its turn.
pub fn reply(id: &str, clock: &str, text: &str) -> serde_json::Value {
    entry(
        "assistant",
        id,
        clock,
        &serde_json::json!({"message": {
            "role": "assistant",
            "content": [{"type": "text", "text": text}],
            "stop_reason": "end_turn",
        }}),
    )
}

/// A reply of `blocks` that its turn goes on after, such as one that calls a tool.
pub fn reply_blocks(id: &str, clock: &str, blocks: &serde_json::Value) -> serde_json::Value {
    entry(
        "assistant",
        id,
        clock,
        &serde_json::json!({"message": {
            "role": "assistant",
            "content": blocks,
            "stop_reason": "tool_use",
        }}),
    )
}

/// A call of the tool `name`, as the call `call`.
pub fn tool_call(
    id: &str,
    clock: &str,
    call: &str,
    name: &str,
    input: &serde_json::Value,
) -> serde_json::Value {
    let block = serde_json::json!({"type": "tool_use", "id": call, "name": name, "input": input});

    reply_blocks(id, clock, &serde_json::json!([block]))
}

/// What the call `call` gave.
pub fn tool_result(
    id: &str,
    clock: &str,
    call: &str,
    content: &serde_json::Value,
) -> serde_json::Value {
    let block = serde_json::json!({"type": "tool_result", "tool_use_id": call, "content": content});

    entry(
        "user",
        id,
        clock,
        &serde_json::json!({"message": {"role": "user", "content": [block]}}),
    )
}

/// A prompt that arrived while a turn was running, with each of `fields` set.
pub fn queued(id: &str, clock: &str, text: &str, fields: &serde_json::Value) -> serde_json::Value {
    let attachment = serde_json::json!({
        "type": "queued_command",
        "prompt": text,
        "commandMode": "prompt",
    });

    entry(
        "attachment",
        id,
        clock,
        &serde_json::json!({"attachment": record::with(attachment, fields)}),
    )
}

/// A reply that the model's safeguards stopped.
pub fn stopped(id: &str, clock: &str) -> serde_json::Value {
    entry(
        "assistant",
        id,
        clock,
        &serde_json::json!({
            "isApiErrorMessage": true,
            "message": {
                "role": "assistant",
                "model": "<synthetic>",
                "content": [{"type": "text", "text": "API Error"}],
                "stop_reason": "refusal",
            },
        }),
    )
}

/// A reply that failed for another reason, which ends its turn.
pub fn failed(id: &str, clock: &str) -> serde_json::Value {
    entry(
        "assistant",
        id,
        clock,
        &serde_json::json!({
            "isApiErrorMessage": true,
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "API Error: 500"}],
                "stop_reason": "stop_sequence",
            },
        }),
    )
}

/// The same entry in a subagent's part of the conversation.
pub fn of_subagent(entry: serde_json::Value) -> serde_json::Value {
    record::with(entry, &serde_json::json!({"isSidechain": true}))
}

/// The same entry, written at another time, as a transcript has it, or at none.
pub fn written_at(entry: serde_json::Value, time: Option<&str>) -> serde_json::Value {
    record::with(entry, &serde_json::json!({"timestamp": time}))
}

/// Claude Code's note that it ran a stopped reply again on another model.
pub fn rerun(id: &str, clock: &str) -> serde_json::Value {
    entry(
        "system",
        id,
        clock,
        &serde_json::json!({"subtype": "model_refusal_fallback", "content": "Switched models."}),
    )
}

impl Harness {
    /// The path of the transcript `id`.
    pub fn transcript_path(&self, id: &str) -> PathBuf {
        self.path(&format!("{PROJECT}/{id}.jsonl"))
    }

    /// Writes the transcript `id`, which holds `entries`.
    pub fn write_transcript(&self, id: &str, entries: &[serde_json::Value]) {
        self.write(&format!("{PROJECT}/{id}.jsonl"), record::lines(entries));
    }

    /// The path where `profile` of the desktop app keeps the session `id`'s record for `account`.
    pub fn session_path(&self, profile: &str, account: &str, id: &str) -> PathBuf {
        let directory = format!("{PROFILES}/{profile}/claude-code-sessions/{account}");

        self.path(&format!("{directory}/organization/{id}.json"))
    }

    /// Writes `text` where `profile` of the desktop app keeps the session `id`'s record for
    /// `account`.
    pub fn write_session_text(&self, profile: &str, account: &str, id: &str, text: &str) {
        let path = self.session_path(profile, account, id);

        self.write(path.to_str().expect("a scratch path is UTF-8"), text);
    }

    /// Writes `record`, a session's record, as `profile` of the desktop app keeps it for
    /// `account`.
    pub fn write_session(&self, profile: &str, account: &str, record: &serde_json::Value) {
        let id = record["sessionId"].as_str().expect("a record has an ID");

        self.write_session_text(profile, account, id, &record.to_string());
    }
}

/// A session, and the transcripts it has had.
pub struct Session<'a> {
    harness: &'a Harness,
    id: String,

    /// Its transcripts' IDs, the current one last.
    transcripts: Vec<String>,
}

impl<'a> Session<'a> {
    /// A session whose one transcript, `transcript`, holds `entries`.
    pub fn with_transcript(
        harness: &'a Harness,
        id: &str,
        transcript: &str,
        entries: &[serde_json::Value],
    ) -> Self {
        let mut session = Self {
            harness,
            id: id.to_owned(),
            transcripts: Vec::new(),
        };
        session.start_transcript(transcript, entries);
        session
    }

    /// A session whose one transcript, named for it, holds `entries`.
    pub fn new(harness: &'a Harness, id: &str, entries: &[serde_json::Value]) -> Self {
        Self::with_transcript(harness, id, &format!("{id}-first"), entries)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// The current transcript's ID.
    pub fn transcript(&self) -> &str {
        self.transcripts.last().expect("a session has a transcript")
    }

    /// The current transcript's path.
    pub fn path(&self) -> PathBuf {
        self.harness.transcript_path(self.transcript())
    }

    /// Goes on in a new transcript `id`, which holds `entries`, as after a rewind or a fork.
    pub fn start_transcript(&mut self, id: &str, entries: &[serde_json::Value]) {
        let earlier = self.transcripts.clone();
        self.transcripts.push(id.to_owned());

        let record = serde_json::json!({
            "recordKind": "ccd",
            "sessionId": self.id,
            "cliSessionId": id,
            "priorCliSessionIds": earlier,
        });

        self.harness.write_session("Claude", "account", &record);
        self.write(entries);
    }

    /// Replaces the current transcript's entries.
    pub fn write(&self, entries: &[serde_json::Value]) {
        self.harness.write_transcript(self.transcript(), entries);
    }

    /// Writes the transcript of a subagent that the current one started.
    pub fn write_subagent(&self, name: &str, entries: &[serde_json::Value]) {
        self.harness.write(
            &format!("{PROJECT}/{}/subagents/{name}.jsonl", self.transcript()),
            record::lines(entries),
        );
    }
}
