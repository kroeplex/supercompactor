//! What a line of a transcript means: everything that's asked of one line by itself is
//! answered here, so that each command that reads a transcript answers it alike.
//!
//! Claude Code appends an entry, a JSON object, for each message and event. The format isn't a
//! documented contract, so this reads as few of its fields as it can. A field or a list's
//! item that is another kind of value than it should be counts as missing, except that a flag
//! such as `isMeta` is set by whatever Python takes as true.

pub mod text;
pub mod speaker;
pub mod plan;
pub mod call;
pub mod result;
pub mod prompt;
pub mod arrival;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io;
use std::io::BufRead;

use chrono::DateTime;
use chrono::Utc;
use serde::Deserialize;
use serde::Serialize;

use crate::json::Object;
use crate::json::Value;
use crate::line::arrival::Arrival;
use crate::line::call::ToolCall;
use crate::line::prompt::Prompt;
use crate::line::result::ToolResult;
use crate::line::speaker::Speaker;
use crate::line::text::Content;
use crate::time;

/// What the text of a turn that the user interrupted starts with.
const INTERRUPTED: &str = "[Request interrupted by user";

/// What a slash command that ran in the client starts with, and what it printed.
const LOCAL_COMMAND: [&str; 2] = ["<command-name>", "<local-command-"];

/// One part of a reply.
#[derive(Clone, Debug)]
pub enum ReplyPart<'a> {
    /// What it says, which can be blank.
    Text(Cow<'a, str>),

    /// A tool call it makes.
    Call(ToolCall<'a>),
}

/// The part that one of a reply's blocks is, if it's one that shows.
fn reply_part<'a>(block: &Object<'a>) -> Option<ReplyPart<'a>> {
    if text::is_type(block, "text") {
        let text = block.get("text").and_then(Value::text);

        Some(ReplyPart::Text(text.unwrap_or_default()))
    } else {
        text::is_type(block, "tool_use").then(|| ReplyPart::Call(ToolCall::of(block)))
    }
}

/// Where a main-thread message leaves the turn it's in.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Turn {
    UnderWay,

    /// It ended, with a final reply, an API error or the user's interrupt. A step that was in
    /// progress stays open.
    Over,
}

/// What an entry is, as far as anything here depends on it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    /// A prompt, or the results of tool calls.
    User,

    /// A reply, or one block of it.
    Assistant,

    /// Something attached to the conversation, such as a prompt queued while a turn runs.
    Attachment,

    /// A note about the session.
    System,

    Other,
}

impl Kind {
    fn of(entry: &Object<'_>) -> Self {
        match entry.get("type").and_then(Value::text).as_deref() {
            Some("user") => Self::User,
            Some("assistant") => Self::Assistant,
            Some("attachment") => Self::Attachment,
            Some("system") => Self::System,
            _ => Self::Other,
        }
    }
}

/// An entry of a transcript: a message or an event.
#[derive(Clone, Debug)]
pub struct Entry<'a> {
    kind: Kind,

    /// Whether it's of the session's own thread, and not of a subagent's.
    is_main: bool,

    fields: Object<'a>,

    /// The message's own fields.
    message: Object<'a>,

    content: Content<'a>,
}

impl<'a> Entry<'a> {
    /// The entry that `json` is, or `None` if it isn't an object.
    fn parse(json: &'a [u8]) -> Option<Self> {
        let fields = Object::parse(json)?;
        let message = fields
            .get("message")
            .and_then(Value::object)
            .unwrap_or_default();
        let content = Content::of(message.get("content"));

        Some(Self {
            kind: Kind::of(&fields),
            is_main: !fields.get("isSidechain").is_some_and(Value::is_truthy),
            fields,
            message,
            content,
        })
    }

    /// Whether it's a prompt in the main thread, or the results of tool calls.
    fn is_main_prompt(&self) -> bool {
        self.kind == Kind::User && self.is_main
    }

    /// Whether it's a reply in the main thread.
    fn is_main_reply(&self) -> bool {
        self.kind == Kind::Assistant && self.is_main
    }

    /// Whether the message is a reply that stopped for this reason.
    fn is_stopped_for(&self, reason: &str) -> bool {
        let given = self.message.get("stop_reason");

        self.kind == Kind::Assistant && given.is_some_and(|given| given.is(reason))
    }

    /// Whether it's a slash command that ran in the client, or what that printed.
    fn is_local_command(&self) -> bool {
        match &self.content {
            Content::Text(text) => LOCAL_COMMAND
                .iter()
                .any(|opening| text::trim_start(text).starts_with(opening)),
            Content::Blocks(_) => false,
        }
    }

    /// Whether it says that a request to the model failed.
    fn is_error(&self) -> bool {
        self.fields
            .get("isApiErrorMessage")
            .is_some_and(Value::is_true)
    }

    /// Whether it says that the user interrupted the turn.
    fn is_interrupt(&self) -> bool {
        self.is_main_prompt() && text::trim_start(&self.content.flatten()).starts_with(INTERRUPTED)
    }

    /// What's attached in the main thread, if it's of this type.
    fn attachment(&self, kind: &str) -> Option<Object<'a>> {
        let is_attached = self.kind == Kind::Attachment && self.is_main;
        let attachment = self.fields.get("attachment").filter(|_| is_attached);

        attachment
            .and_then(Value::object)
            .filter(|attachment| text::is_type(attachment, kind))
    }

    /// The entry's ID. A transcript can hold an entry twice, and another can copy it.
    pub fn id(&self) -> Option<Cow<'a, str>> {
        self.fields.get("uuid")?.text()
    }

    /// Whether it's of the session's own thread, and not of a subagent's.
    pub fn is_main(&self) -> bool {
        self.is_main
    }

    /// When it was written, as the transcript says it.
    pub fn timestamp(&self) -> Option<Cow<'a, str>> {
        self.fields.get("timestamp")?.text()
    }

    /// When it was written, if it says so in a form that can be read. It's in UTC unless it
    /// says otherwise.
    pub fn time(&self) -> Option<DateTime<Utc>> {
        time::parse_as_utc(&self.timestamp()?)
    }

    /// The prompt it is, if it's one in the main thread, or one queued there while a turn
    /// runs, which joins that turn. `None` for text that the harness put there from nowhere.
    pub fn prompt(&self) -> Option<Prompt<'a>> {
        if self.is_main_prompt() {
            Prompt::of(&self.fields, &self.content)
        } else {
            let queued = self.attachment("queued_command")?;

            Prompt::of(&queued, &Content::of(queued.get("prompt")))
        }
    }

    /// The parts of the main-thread reply it is, in order.
    pub fn reply(&self) -> Option<Vec<ReplyPart<'a>>> {
        self.is_main_reply().then(|| {
            self.content
                .blocks()
                .iter()
                .filter_map(reply_part)
                .collect()
        })
    }

    /// Each text that a main-thread reply says, without white space around it, leaving out
    /// blank ones.
    pub fn said(&self) -> Vec<String> {
        self.reply()
            .unwrap_or_default()
            .iter()
            .filter_map(|part| match part {
                ReplyPart::Text(text) => Some(text::trim(text).to_owned()),
                ReplyPart::Call(_) => None,
            })
            .filter(|text| !text.is_empty())
            .collect()
    }

    /// The tool calls that a main-thread reply makes.
    pub fn calls(&self) -> Vec<ToolCall<'a>> {
        self.content
            .blocks()
            .iter()
            .filter(|block| self.is_main_reply() && text::is_type(block, "tool_use"))
            .map(ToolCall::of)
            .collect()
    }

    /// The tool results that a main-thread message holds.
    pub fn results(&self) -> Vec<ToolResult<'a>> {
        self.content
            .blocks()
            .iter()
            .filter(|block| self.is_main_prompt() && text::is_type(block, "tool_result"))
            .map(ToolResult::of)
            .collect()
    }

    /// Whether it starts a turn: a prompt with words, from a person, another session, a
    /// schedule or a notification. A prompt queued while a turn runs joins that turn, and so
    /// does a compaction's summary.
    pub fn starts_turn(&self) -> bool {
        self.is_main_prompt()
            && self
                .prompt()
                .is_some_and(|prompt| prompt.speaker != Speaker::Compacted && prompt.has_words())
    }

    /// Whether it records a reply that the model's safeguards stopped, in the main thread or a
    /// subagent's: the stopped reply, or the note that there was one, which is the only trace
    /// of one that was run again on another model. It can lack an ID, and is a stop all the same.
    pub fn is_stopped_reply(&self) -> bool {
        let subtype = self.fields.get("subtype").and_then(Value::text);
        let is_note = subtype.is_some_and(|subtype| subtype.starts_with("model_refusal"));

        self.is_stopped_for("refusal") || (self.kind == Kind::System && is_note)
    }

    /// Whether the model replied, in the main thread or with a reply that was stopped.
    pub fn is_reply(&self) -> bool {
        self.is_main_reply() || self.is_stopped_reply()
    }

    /// Whether it's the final reply of a main-thread turn, whose time is when the turn ended.
    /// [`turn`](Self::turn) knows other ends too, which have no such time.
    pub fn is_final_reply(&self) -> bool {
        self.is_main && self.is_stopped_for("end_turn")
    }

    /// Where it leaves the turn it's in, or `None` for an entry that doesn't say: an event, a
    /// subagent's message, or a slash command that ran in the client.
    pub fn turn(&self) -> Option<Turn> {
        let has_turn = self.is_main_prompt() || self.is_main_reply();

        (has_turn && !self.is_local_command()).then(|| {
            if self.is_final_reply() || self.is_error() || self.is_interrupt() {
                Turn::Over
            } else {
                Turn::UnderWay
            }
        })
    }

    /// The prompt that arrives in the main thread with it, for what that brings to an end. A
    /// message with tool results brings none.
    pub fn arrival(&self) -> Option<Arrival> {
        let text = if self.is_main_prompt() {
            let has_results = !self.results().is_empty();

            (!has_results).then(|| self.content.flatten())?
        } else {
            Content::of(self.attachment("queued_command")?.get("prompt")).flatten()
        };

        let origin = self.fields.get("turnOrigin");

        Some(Arrival {
            text: text::trim(&text).to_owned(),
            scheduled: origin.is_some_and(|origin| origin.is("scheduled")),
        })
    }

    /// The IDs of the scheduled prompts that a compaction kept, if it's the snapshot of them
    /// taken at one. Any it leaves out are gone.
    pub fn kept_prompts(&self) -> Option<BTreeSet<String>> {
        let snapshot = self.attachment("session_cron_carry")?;

        let kept = Content::of(snapshot.get("tasks"))
            .blocks()
            .iter()
            .filter_map(|task| task.get("id")?.text())
            .map(Cow::into_owned)
            .collect();

        Some(kept)
    }
}

/// What a line of a transcript holds.
#[derive(Clone, Debug)]
pub enum Line<'a> {
    Entry(Entry<'a>),

    /// A complete line with nothing on it, so there's nothing to miss.
    Blank,

    /// A complete line that can't be parsed, or isn't an object. It could be hiding anything.
    Broken,

    /// The file's last line, without its newline, which may still be being written. It holds
    /// the entry if all of that is there.
    Unfinished(Option<Entry<'a>>),
}

impl<'a> Line<'a> {
    /// Reads a line, given with its newline if it has one. Without it, the line counts as
    /// unfinished.
    fn read(line: &'a [u8]) -> Self {
        let entry = Entry::parse(line);

        match entry {
            _ if !line.ends_with(b"\n") => Self::Unfinished(entry),
            Some(entry) => Self::Entry(entry),
            None if line.trim_ascii().is_empty() => Self::Blank,
            None => Self::Broken,
        }
    }
}

/// A transcript's lines, in order. Only `\n` ends one. An unfinished line is always the last,
/// even if the transcript grows meanwhile, so the next read of it starts there.
#[derive(Debug)]
pub struct Lines<R> {
    input: R,

    /// Where the line that was read last starts.
    start: u64,

    /// That line, with its newline.
    line: Vec<u8>,
}

impl<R: BufRead> Lines<R> {
    /// The lines of a transcript from byte `start` on, where a line starts and `input` is.
    pub fn new(input: R, start: u64) -> Self {
        Self {
            input,
            start,
            line: Vec::new(),
        }
    }

    /// Reads the next line, with the byte where it starts, or `None` at the end.
    pub fn read(&mut self) -> io::Result<Option<(u64, Line<'_>)>> {
        let is_over = self.line.last().is_some_and(|byte| *byte != b'\n');

        if !is_over {
            self.start += self.line.len() as u64;
            self.line.clear();
            self.input.read_until(b'\n', &mut self.line)?;
        }

        let has_line = !is_over && !self.line.is_empty();

        Ok(has_line.then(|| (self.start, Line::read(&self.line))))
    }

    /// Where the whole lines that were read end, which is where the next read has to start.
    pub fn end(&self) -> u64 {
        let length = if self.line.ends_with(b"\n") {
            self.line.len()
        } else {
            0
        };

        self.start + length as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::line::call::Action;
    use crate::line::prompt::Part;

    fn entry(json: &str) -> Entry<'_> {
        Entry::parse(json.as_bytes()).unwrap()
    }

    /// An entry of this type, whose message has these fields, with more fields of its own.
    fn message(kind: &str, message: &str, more: &str) -> String {
        format!(r#"{{"type": "{kind}", "message": {{{message}}}{more}}}"#)
    }

    /// An entry with this attached to it.
    fn attached(attachment: &str, more: &str) -> String {
        format!(r#"{{"type": "attachment", "attachment": {{{attachment}}}{more}}}"#)
    }

    /// A transcript that grows each time its end is reached.
    struct Growing(Vec<&'static [u8]>);

    impl io::Read for Growing {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let piece = if self.0.is_empty() {
                b"".as_slice()
            } else {
                self.0.remove(0)
            };

            buffer[..piece.len()].copy_from_slice(piece);

            Ok(piece.len())
        }
    }

    #[test]
    fn read_tells_an_entry_from_a_broken_line() {
        assert!(matches!(Line::read(b"{}\n"), Line::Entry(_)));
        assert!(matches!(
            Line::read(b" {\"type\": \"user\"}\r\n"),
            Line::Entry(_)
        ));

        for line in ["[1]\n", "null\n", "{\"type\": \"us\n", "{}{}\n", "\0\n"] {
            assert!(
                matches!(Line::read(line.as_bytes()), Line::Broken),
                "{line}"
            );
        }
    }

    #[test]
    fn read_takes_a_blank_line_as_neither() {
        assert!(matches!(Line::read(b"\n"), Line::Blank));
        assert!(matches!(Line::read(b" \t\r\n"), Line::Blank));
        assert!(matches!(Line::read(b"  "), Line::Unfinished(None)));
    }

    #[test]
    fn read_leaves_a_line_without_its_newline_unfinished() {
        assert!(matches!(Line::read(b"{}"), Line::Unfinished(Some(_))));
        assert!(matches!(Line::read(b""), Line::Unfinished(None)));
    }

    #[test]
    fn read_finds_no_entry_in_a_line_cut_anywhere() {
        let line = br#"{"type": "user", "message": {"content": [{"n": [1, -2.5e3, true]}, "\ud83d\ude00"]}}"#;

        for end in 0..line.len() {
            assert!(
                matches!(Line::read(&line[..end]), Line::Unfinished(None)),
                "{end}"
            );
        }
    }

    #[test]
    fn lines_says_what_each_is_and_where_it_starts() {
        let text = b"{\"type\": \"us\n\n{}\r\n{}\n{\"type\"";
        let mut lines = Lines::new(text.as_slice(), 100);

        assert!(matches!(lines.read().unwrap(), Some((100, Line::Broken))));
        assert!(matches!(lines.read().unwrap(), Some((113, Line::Blank))));
        assert!(matches!(lines.read().unwrap(), Some((114, Line::Entry(_)))));
        assert!(matches!(lines.read().unwrap(), Some((118, Line::Entry(_)))));
        assert!(matches!(
            lines.read().unwrap(),
            Some((121, Line::Unfinished(None)))
        ));
        assert!(lines.read().unwrap().is_none());
        assert!(lines.read().unwrap().is_none());
    }

    #[test]
    fn lines_ends_at_an_unfinished_line_though_the_transcript_grows() {
        let halves: [[&[u8]; 2]; 2] = [[b"{\"type\": \"us", b"er\"}\n"], [b"{}", b"\n{}\n"]];

        for [written, rest] in halves {
            let pieces = vec![b"{}\n".as_slice(), written, b"", rest];
            let mut lines = Lines::new(io::BufReader::new(Growing(pieces)), 0);

            assert!(matches!(lines.read().unwrap(), Some((0, Line::Entry(_)))));
            assert!(matches!(
                lines.read().unwrap(),
                Some((3, Line::Unfinished(_)))
            ));
            assert!(lines.read().unwrap().is_none());
            assert!(lines.read().unwrap().is_none());
        }
    }

    #[test]
    fn lines_end_after_the_last_whole_one() {
        let ends = |text: &str| {
            let mut lines = Lines::new(text.as_bytes(), 100);
            let mut ends = vec![lines.end()];

            while lines.read().unwrap().is_some() {
                ends.push(lines.end());
            }

            ends.push(lines.end());
            ends
        };

        assert_eq!(ends("{}\n{}\r\n"), [100, 103, 107, 107]);
        assert_eq!(ends("{}\n{}"), [100, 103, 103, 103]);
        assert_eq!(ends(""), [100, 100]);
    }

    #[test]
    fn is_main_leaves_out_subagents() {
        assert!(entry("{}").is_main());
        assert!(entry(r#"{"isSidechain": false}"#).is_main());
        assert!(!entry(r#"{"isSidechain": true}"#).is_main());
    }

    #[test]
    fn id_and_timestamp_are_as_written() {
        let stamped = entry(
            r#"{"uuid": "3f1c9a52-7d0e-4a7b-9b1e-52d6c1a8e001", "timestamp": "2026-12-01T12:00:00+01:00"}"#,
        );

        assert_eq!(
            stamped.id().unwrap(),
            "3f1c9a52-7d0e-4a7b-9b1e-52d6c1a8e001"
        );
        assert_eq!(stamped.timestamp().unwrap(), "2026-12-01T12:00:00+01:00");
        assert_eq!(stamped.time(), time::parse("2026-12-01T11:00:00Z"));
    }

    #[test]
    fn id_and_timestamp_can_be_missing() {
        let bare = entry(r#"{"uuid": null, "timestamp": 1796126400}"#);

        assert_eq!(bare.id(), None);
        assert_eq!(bare.timestamp(), None);
        assert_eq!(bare.time(), None);
        assert_eq!(entry(r#"{"timestamp": "soon"}"#).time(), None);
    }

    #[test]
    fn prompt_reads_a_main_thread_message() {
        let json = message(
            "user",
            r#""content": "Ship it.""#,
            r#", "origin": {"kind": "human"}"#,
        );
        let prompt = entry(&json).prompt().unwrap();

        assert_eq!(prompt.speaker, Speaker::User);
        assert!(matches!(prompt.parts.as_slice(), [Part::Words(words)] if words == "Ship it."));
    }

    #[test]
    fn prompt_reads_one_queued_while_a_turn_runs_by_its_own_fields() {
        let json = attached(
            r#""type": "queued_command", "prompt": "b7fe is done", "commandMode": "task-notification""#,
            r#", "turnOrigin": "human""#,
        );
        let prompt = entry(&json).prompt().unwrap();

        assert_eq!(
            prompt.speaker,
            Speaker::Other("task-notification".to_owned())
        );
        assert!(prompt.has_words());
    }

    #[test]
    fn prompt_leaves_out_subagents_replies_and_other_attachments() {
        let content = r#""content": "Ship it.""#;
        let sidechain = r#", "isSidechain": true"#;
        let queued = r#""type": "queued_command", "prompt": "Ship it.""#;

        assert!(
            entry(&message("user", content, sidechain))
                .prompt()
                .is_none()
        );
        assert!(entry(&message("assistant", content, "")).prompt().is_none());
        assert!(entry(&attached(queued, sidechain)).prompt().is_none());
        assert!(
            entry(&attached(r#""type": "file", "prompt": "Ship it.""#, ""))
                .prompt()
                .is_none()
        );
    }

    #[test]
    fn reply_keeps_text_and_calls_in_order() {
        let json = message(
            "assistant",
            r#""content": [
                {"type": "thinking", "thinking": "Hm."},
                {"type": "text", "text": "<system-reminder>quoted</system-reminder> "},
                {"type": "tool_use", "id": "toolu_01", "name": "Bash", "input": {"command": "make"}},
                {"type": "text", "text": " "}
            ]"#,
            "",
        );
        let reply = entry(&json);
        let parts = reply.reply().unwrap();

        let [
            ReplyPart::Text(text),
            ReplyPart::Call(call),
            ReplyPart::Text(blank),
        ] = parts.as_slice()
        else {
            panic!("expected text, a call, then text");
        };

        // A reply is the model's own words, so nothing is taken out of it.
        assert_eq!(text, "<system-reminder>quoted</system-reminder> ");
        assert_eq!(call.input(), r#"{"command": "make"}"#);
        assert_eq!(blank, " ");
        assert_eq!(reply.said(), ["<system-reminder>quoted</system-reminder>"]);
        assert!(matches!(
            reply.calls()[0].action(),
            Some(Action::Start { .. })
        ));
    }

    #[test]
    fn reply_leaves_out_subagents() {
        let json = message(
            "assistant",
            r#""content": [{"type": "tool_use", "name": "Bash"}]"#,
            r#", "isSidechain": true"#,
        );

        assert!(entry(&json).reply().is_none());
        assert!(entry(&json).calls().is_empty());
        assert!(entry(&json).said().is_empty());
    }

    #[test]
    fn results_are_read_whoever_they_are_from() {
        let content = r#""content": [{"type": "tool_result", "tool_use_id": "toolu_01"}]"#;

        assert_eq!(
            entry(&message("user", content, r#", "isMeta": true"#)).results()[0].call,
            "toolu_01"
        );
        assert!(
            entry(&message("user", content, r#", "isSidechain": true"#))
                .results()
                .is_empty()
        );
        assert!(
            entry(&message("assistant", content, ""))
                .results()
                .is_empty()
        );
    }

    #[test]
    fn starts_turn_takes_any_prompt_with_words() {
        let starts_turn = |content, more| entry(&message("user", content, more)).starts_turn();
        let words = r#""content": "Ship it.""#;

        assert!(starts_turn(words, ""));
        assert!(starts_turn(words, r#", "turnOrigin": "scheduled""#));
        assert!(starts_turn(
            words,
            r#", "isMeta": true, "origin": {"kind": "peer"}"#
        ));
        assert!(!starts_turn(words, r#", "isMeta": true"#));
        assert!(!starts_turn(words, r#", "isSidechain": true"#));
        assert!(!starts_turn(words, r#", "isCompactSummary": true"#));
        assert!(!starts_turn(r#""content": " ""#, ""));
        assert!(!starts_turn(
            r#""content": [{"type": "tool_result", "content": "ok"}]"#,
            ""
        ));
    }

    #[test]
    fn starts_turn_leaves_out_one_queued_while_a_turn_runs() {
        let queued = attached(r#""type": "queued_command", "prompt": "Ship it.""#, "");

        assert!(!entry(&queued).starts_turn());
    }

    #[test]
    fn is_stopped_reply_takes_each_form() {
        let refusal = r#""stop_reason": "refusal""#;
        let stopped = [
            message("assistant", refusal, ""),
            message("assistant", refusal, r#", "isApiErrorMessage": true"#),
            message("assistant", refusal, r#", "isSidechain": true"#),
            message("assistant", r#""stop_reason": "\u0072efusal""#, ""),
            r#"{"type": "system", "subtype": "model_refusal_fallback"}"#.to_owned(),
            r#"{"type": "system", "subtype": "model_refusal_no_fallback", "isSidechain": true}"#
                .to_owned(),
            r#"{"type": "system", "subtype": "model_refusal"}"#.to_owned(),
        ];

        for json in &stopped {
            assert!(entry(json).is_stopped_reply(), "{json}");
            assert!(entry(json).is_reply(), "{json}");
        }
    }

    #[test]
    fn is_stopped_reply_needs_no_id() {
        let json = message("assistant", r#""stop_reason": "refusal""#, "");

        assert!(entry(&json).is_stopped_reply());
        assert_eq!(entry(&json).id(), None);
    }

    #[test]
    fn is_stopped_reply_goes_by_those_fields_alone() {
        let others = [
            message("assistant", r#""stop_reason": "end_turn""#, ""),
            message("user", r#""stop_reason": "refusal""#, ""),
            message(
                "assistant",
                r#""content": [{"type": "text", "text": "refusal"}]"#,
                "",
            ),
            r#"{"type": "system", "subtype": "compact_boundary"}"#.to_owned(),
            r#"{"type": "assistant", "subtype": "model_refusal"}"#.to_owned(),
        ];

        for json in &others {
            assert!(!entry(json).is_stopped_reply(), "{json}");
        }
    }

    #[test]
    fn is_reply_takes_the_main_threads_replies() {
        assert!(entry(&message("assistant", "", "")).is_reply());
        assert!(!entry(&message("assistant", "", r#", "isSidechain": true"#)).is_reply());
        assert!(!entry(&message("user", "", "")).is_reply());
    }

    #[test]
    fn turn_ends_with_a_final_reply() {
        let last = message("assistant", r#""stop_reason": "end_turn""#, "");
        let going = message("assistant", r#""stop_reason": "tool_use""#, "");
        let sidechain = message(
            "assistant",
            r#""stop_reason": "end_turn""#,
            r#", "isSidechain": true"#,
        );

        assert!(entry(&last).is_final_reply());
        assert_eq!(entry(&last).turn(), Some(Turn::Over));
        assert!(!entry(&going).is_final_reply());
        assert_eq!(entry(&going).turn(), Some(Turn::UnderWay));
        assert!(!entry(&sidechain).is_final_reply());
        assert_eq!(entry(&sidechain).turn(), None);
    }

    #[test]
    fn turn_ends_without_a_final_reply_on_an_error_or_an_interrupt() {
        let error = message(
            "assistant",
            r#""stop_reason": "stop_sequence""#,
            r#", "isApiErrorMessage": true"#,
        );
        let interrupt = message(
            "user",
            r#""content": [{"type": "text", "text": "[Request interrupted by user for tool use]"}]"#,
            "",
        );

        for json in [&error, &interrupt] {
            assert!(!entry(json).is_final_reply(), "{json}");
            assert_eq!(entry(json).turn(), Some(Turn::Over), "{json}");
        }
    }

    #[test]
    fn turn_is_under_way_after_a_prompt_or_a_result() {
        let prompt = message("user", r#""content": "Ship it.""#, "");
        let result = message("user", r#""content": [{"type": "tool_result"}]"#, "");

        assert_eq!(entry(&prompt).turn(), Some(Turn::UnderWay));
        assert_eq!(entry(&result).turn(), Some(Turn::UnderWay));
    }

    #[test]
    fn turn_takes_an_interrupt_or_a_command_only_where_one_starts() {
        let interrupt = r#""content": "It said [Request interrupted by user] again.""#;
        let command = r#""content": "What does <command-name>/model</command-name> do?""#;
        let quoted = r#""content": [{"type": "text", "text": "[Request interrupted by user] is what it said."}]"#;

        for json in [
            message("user", interrupt, ""),
            message("user", command, ""),
            message("assistant", quoted, ""),
        ] {
            assert_eq!(entry(&json).turn(), Some(Turn::UnderWay), "{json}");
        }
    }

    #[test]
    fn turn_says_nothing_of_local_commands_and_events() {
        let others = [
            message(
                "user",
                r#""content": "\n<command-name>/model</command-name>""#,
                "",
            ),
            message(
                "user",
                r#""content": "<local-command-stdout>Done</local-command-stdout>""#,
                "",
            ),
            attached(r#""type": "queued_command", "prompt": "Ship it.""#, ""),
            r#"{"type": "system", "subtype": "turn_duration"}"#.to_owned(),
            "{}".to_owned(),
        ];

        for json in &others {
            assert_eq!(entry(json).turn(), None, "{json}");
        }
    }

    #[test]
    fn arrival_reads_a_prompt_even_from_nowhere() {
        let json = message(
            "user",
            r#""content": " check the build\n""#,
            r#", "isMeta": true, "turnOrigin": "scheduled""#,
        );
        let arrival = entry(&json).arrival().unwrap();

        assert_eq!(arrival.text, "check the build");
        assert!(arrival.scheduled);
    }

    #[test]
    fn arrival_reads_one_queued_while_a_turn_runs() {
        let json = attached(
            r#""type": "queued_command", "prompt": [{"type": "text", "text": "<task-notification><task-id>b7fe</task-id>"}]"#,
            "",
        );
        let arrival = entry(&json).arrival().unwrap();

        assert_eq!(arrival.ended_tasks(), ["b7fe"]);
        assert!(!arrival.scheduled);
    }

    #[test]
    fn arrival_takes_a_queued_prompts_schedule_from_its_entry() {
        let queued = r#""type": "queued_command", "prompt": "check the build""#;
        let scheduled = attached(queued, r#", "turnOrigin": "scheduled""#);

        assert!(entry(&scheduled).arrival().unwrap().scheduled);
    }

    #[test]
    fn attachment_needs_an_entry_of_its_type() {
        let json = r#"{"type": "progress", "attachment": {"type": "queued_command", "prompt": "Ship it."}}"#;

        assert!(entry(json).prompt().is_none());
        assert_eq!(entry(json).arrival(), None);
    }

    #[test]
    fn arrival_leaves_out_results_subagents_and_replies() {
        let content = r#""content": [{"type": "tool_result"}, {"type": "text", "text": "Hm."}]"#;
        let words = r#""content": "Ship it.""#;

        assert_eq!(entry(&message("user", content, "")).arrival(), None);
        assert_eq!(
            entry(&message("user", words, r#", "isSidechain": true"#)).arrival(),
            None
        );
        assert_eq!(entry(&message("assistant", words, "")).arrival(), None);
    }

    #[test]
    fn kept_prompts_lists_what_a_compaction_kept() {
        let snapshot = attached(
            r#""type": "session_cron_carry", "tasks": [{"id": "ff01"}, {"id": "0a1b"}, {"cron": "* * * * *"}]"#,
            "",
        );
        let none = attached(r#""type": "session_cron_carry""#, "");
        let other = attached(r#""type": "file", "tasks": [{"id": "ff01"}]"#, "");

        let kept: Vec<String> = entry(&snapshot)
            .kept_prompts()
            .unwrap()
            .into_iter()
            .collect();

        assert_eq!(kept, ["0a1b", "ff01"]);
        assert_eq!(entry(&none).kept_prompts(), Some(BTreeSet::new()));
        assert_eq!(entry(&other).kept_prompts(), None);
    }
}
