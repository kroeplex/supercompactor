//! Made-up transcripts, git repos, and trees of files, some of which can't be read, for
//! tests.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;
use std::sync::Arc;
#[cfg(unix)]
use std::sync::PoisonError;
use std::time::Duration;

use chrono::DateTime;
use chrono::Utc;

use crate::environment::NoHome;
use crate::git;
use crate::history::History;
use crate::holding::Holding;
use crate::id::Id;
use crate::index::Index;
use crate::index::cache::Cache;
use crate::index::follow::Findings;
use crate::index::follow::Followed;
use crate::line::Entry;
use crate::line::Line;
use crate::line::Lines;
use crate::log::AllLogs;
use crate::process;
use crate::projects::Transcript;

/// Ends a transcript in the middle of a line.
pub const CUT: &str = "<cut>";

/// That marked sessions are held since this time, if there's one, as far as anything but a
/// subject's own log says.
pub fn holding(since: Option<DateTime<Utc>>) -> Holding {
    Holding::in_store(&Ok(since), &AllLogs::new(BTreeMap::new()))
}

/// That there's no telling since when marked sessions are held.
pub fn unsure() -> Holding {
    Holding::in_store(
        &Err(Arc::new(NoHome.into())),
        &AllLogs::new(BTreeMap::new()),
    )
}

/// What `read` gives for the entry that `json`, on one line, is.
pub fn with_entry<T>(json: &str, read: impl FnOnce(&Entry<'_>) -> T) -> T {
    let mut lines = Lines::new(json.as_bytes(), 0);

    let Some((_, Line::Entry(entry) | Line::Unfinished(Some(entry)))) = lines.read().unwrap()
    else {
        panic!("expected an entry: {json}");
    };

    read(&entry)
}

/// What a file with this text is found to hold.
pub fn found<F: Findings>(text: &str) -> F {
    let tree = tempfile::tempdir().unwrap();
    let path = write(&tree.path().join("a1.jsonl"), text);
    let mut followed: Followed<F> = Followed::default();
    followed.read_on(&path).unwrap();

    followed.found().clone()
}

/// A reply with this ID that makes one call, by the ID `toolu_` and `call`.
pub fn call(id: &str, call: &str, tool: &str, input: &str) -> String {
    format!(
        r#"{{"type": "assistant", "uuid": "{id}", "message": {{"content": [{{"type": "tool_use", "id": "toolu_{call}", "name": "{tool}", "input": {{{input}}}}}]}}}}"#
    )
}

/// The result of that call, written at noon on this day of December.
pub fn result(id: &str, call: &str, day: u32, text: &str) -> String {
    format!(
        r#"{{"type": "user", "uuid": "{id}", "timestamp": "2026-12-{day:02}T12:00:00Z", "message": {{"content": [{{"type": "tool_result", "tool_use_id": "toolu_{call}", "content": "{text}"}}]}}}}"#
    )
}

/// A prompt that arrives on a schedule, at noon on this day of December.
pub fn run(id: &str, day: u32, text: &str) -> String {
    format!(
        r#"{{"type": "user", "uuid": "{id}", "timestamp": "2026-12-{day:02}T12:00:00Z", "turnOrigin": "scheduled", "message": {{"content": "{text}"}}}}"#
    )
}

/// A compaction's snapshot of the scheduled prompts, which kept only this one.
pub fn snapshot(id: &str, kept: &str) -> String {
    format!(
        r#"{{"type": "attachment", "uuid": "{id}", "attachment": {{"type": "session_cron_carry", "tasks": [{{"id": "{kept}"}}]}}}}"#
    )
}

/// A prompt's call and its result, which schedule it at noon on the first.
pub fn schedule(id: &str, text: &str, result_text: &str) -> [String; 2] {
    [
        call(
            &format!("call-{id}"),
            id,
            "CronCreate",
            &format!(r#""prompt": "{text}""#),
        ),
        result(&format!("result-{id}"), id, 1, result_text),
    ]
}

/// A prompt or a reply with this ID and message, written at noon on this day of December.
pub fn message(kind: &str, id: &str, day: u32, message: &str) -> String {
    format!(
        r#"{{"type": "{kind}", "uuid": "{id}", "timestamp": "2026-12-{day:02}T12:00:00Z", "message": {{{message}}}}}"#
    )
}

/// A prompt from a person.
pub fn prompt(id: &str, day: u32) -> String {
    message("user", id, day, r#""content": "Ship it.""#)
}

/// The final reply of a turn.
pub fn last_reply(id: &str, day: u32) -> String {
    message("assistant", id, day, r#""stop_reason": "end_turn""#)
}

/// A reply that the model's safeguards stopped.
pub fn stopped_reply(id: &str, day: u32) -> String {
    message("assistant", id, day, r#""stop_reason": "refusal""#)
}

/// A session with these transcripts, whose IDs are `t1`, `t2` and so on. Each of its
/// subagents' has the ID of its transcript, a hyphen and its number.
pub struct Session {
    pub indexes: Vec<Index>,

    /// Holds the transcripts, which are removed with it.
    _tree: tempfile::TempDir,
}

impl Session {
    /// One whose transcripts have these lines, and no subagents.
    pub fn new(transcripts: &[&[String]]) -> Self {
        let none = vec![[].as_slice(); transcripts.len()];

        Self::with_subagents(&transcripts.iter().copied().zip(none).collect::<Vec<_>>())
    }

    /// One with these lines in each transcript and in each of its subagents'.
    pub fn with_subagents(transcripts: &[(&[String], &[&[String]])]) -> Self {
        let tree = tempfile::tempdir().unwrap();
        let file = |name: &str, lines: &[String]| {
            let text: String = lines.iter().map(|line| format!("{line}\n")).collect();

            // A line that ends in `CUT` was cut off there.
            let text = text.split(CUT).next().unwrap_or_default();

            write(&tree.path().join(format!("{name}.jsonl")), text)
        };

        let open = |(number, (lines, subagents)): (usize, &(&[String], &[&[String]]))| {
            let id = format!("t{}", number + 1);

            let transcript = Transcript {
                id: Id::parse(&id).unwrap(),
                path: Some(file(&id, lines)),
                subagents: (1..)
                    .zip(*subagents)
                    .map(|(number, lines)| file(&format!("{id}-{number}"), lines))
                    .collect(),
            };

            Cache(None).open(&transcript).unwrap()
        };

        Self {
            indexes: transcripts.iter().enumerate().map(open).collect(),
            _tree: tree,
        }
    }

    /// What its transcripts say together.
    pub fn history(&self) -> History<'_> {
        History::of(&self.indexes)
    }
}

/// Makes choices, the same ones for the same seed.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    /// A number below `limit`.
    pub fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;

        usize::try_from(self.0 >> 33).unwrap() % limit
    }

    pub fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

/// Makes up a transcript that holds, in some order, every kind of line that matters to an
/// index, and some that are broken, blank or given twice.
struct Story {
    random: Random,
    lines: Vec<String>,

    /// Each call that has no result yet, by its ID and what the result will say.
    open: Vec<(String, String)>,

    /// The ID of each task.
    tasks: Vec<String>,

    /// The ID and the text of each scheduled prompt.
    prompts: Vec<(String, String)>,
}

impl Story {
    /// The fields that any entry has: an ID and a time, half an hour after the last one's,
    /// but for some that lack either.
    fn fields(&mut self) -> String {
        let number = self.lines.len();
        let (day, hour, minute) = (1 + number / 48, number / 2 % 24, number % 2 * 30);
        let time = format!(r#""timestamp": "2026-12-{day:02}T{hour:02}:{minute:02}:00.123456Z""#);

        match self.random.below(12) {
            0 => time,
            1 => format!(r#""uuid": "m{number}", "timestamp": "soon""#),
            2 => format!(r#""uuid": "m{number}", {time}"#),
            _ => format!(r#""uuid": "3f1c9a52-7d0e-4a7b-9b1e-{number:012x}", {time}"#),
        }
    }

    /// A reply that calls a tool. Its result comes later.
    fn call(&mut self) -> String {
        let fields = self.fields();
        let id = format!("{:x}", self.lines.len());
        let text = self
            .random
            .pick(&["check the build", "check the tests", "sleep"]);
        let task = self.tasks.last().cloned().unwrap_or_default();
        let (prompt, _) = self.prompts.first().cloned().unwrap_or_default();

        let (tool, input, result) = match self.random.below(11) {
            0 => (
                "Bash",
                r#""command": "make\n test""#.to_owned(),
                format!("Command running in background with ID: {id}. Output is in a file"),
            ),
            1 => (
                "Agent",
                r#""description": "Review the caf\u00e9 é""#.to_owned(),
                format!(r"Async agent launched.\nagentId: {id}"),
            ),
            2 => (
                "SendMessage",
                r#""summary": "Ask again""#.to_owned(),
                format!(r#"{{\"resumedAgentId\": \"{task}\"}}"#),
            ),
            3 => (
                "CronCreate",
                format!(r#""cron": "*/4 * * * *", "prompt": "{text}""#),
                format!("Scheduled recurring job {id}. Auto-expires after 1 day"),
            ),
            4 => (
                "CronCreate",
                format!(r#""cron": "0 9 * * *", "prompt": "{text}""#),
                format!("Scheduled one-shot task {id}"),
            ),
            5 => ("CronDelete", format!(r#""id": "{prompt}""#), "ok".to_owned()),
            6 => ("TaskStop", format!(r#""task_id": "{task}""#), "ok".to_owned()),
            7 => (
                "mcp__ccd_turn__update_plan",
                r#""items": [{"content": "Write", "status": "in_progress"}, {"content": "Ship", "status": "pending"}]"#.to_owned(),
                "ok".to_owned(),
            ),
            8 => (
                "mcp__ccd_turn__update_plan",
                r#""advance": true"#.to_owned(),
                "ok".to_owned(),
            ),
            9 => ("mcp__ccd_turn__wrap_up", String::new(), "ok".to_owned()),
            _ => ("Read", r#""file_path": "/srv/a""#.to_owned(), "ok".to_owned()),
        };

        match tool {
            "Bash" | "Agent" => self.tasks.push(id.clone()),
            "CronCreate" => self.prompts.push((id.clone(), text.to_owned())),
            _ => {}
        }

        self.open.push((format!("toolu_{id}"), result));

        format!(
            r#"{{"type": "assistant", {fields}, "message": {{"content": [{{"type": "tool_use", "name": "Glob"}}, {{"type": "tool_use", "id": "toolu_{id}", "name": "{tool}", "input": {{{input}}}}}]}}}}"#
        )
    }

    /// The result of a call that waits for one, or else of one that isn't there.
    fn result(&mut self) -> String {
        let fields = self.fields();
        let failed = self.random.below(6) == 0;

        let (id, result) = if self.open.is_empty() {
            ("toolu_gone".to_owned(), "ok".to_owned())
        } else {
            let index = self.random.below(self.open.len());

            self.open.remove(index)
        };

        format!(
            r#"{{"type": "user", {fields}, "message": {{"content": [{{"type": "tool_result", "tool_use_id": "{id}", "is_error": {failed}, "content": "{result}"}}]}}}}"#
        )
    }

    /// A prompt that arrives by itself, or while a turn runs.
    fn prompt(&mut self, text: &str, origin: &str) -> String {
        let fields = self.fields();

        if self.random.below(2) == 0 {
            format!(
                r#"{{"type": "user", {fields}, "turnOrigin": "{origin}", "message": {{"content": "{text}"}}}}"#
            )
        } else {
            format!(
                r#"{{"type": "attachment", {fields}, "turnOrigin": "{origin}", "attachment": {{"type": "queued_command", "prompt": "{text}"}}}}"#
            )
        }
    }

    /// The end of a turn, in the main thread or a subagent's: for one of several reasons.
    fn end(&mut self) -> String {
        let fields = self.fields();
        let is_sidechain = self.random.below(4) == 0;
        let reason = self.random.pick(&["end_turn", "end_turn", "refusal"]);

        match self.random.below(4) {
            0 => format!(r#"{{"type": "system", {fields}, "subtype": "model_refusal_fallback"}}"#),
            1 => format!(
                r#"{{"type": "user", {fields}, "message": {{"content": "[Request interrupted by user]"}}}}"#
            ),
            _ => format!(
                r#"{{"type": "assistant", {fields}, "isSidechain": {is_sidechain}, "message": {{"stop_reason": "{reason}"}}}}"#
            ),
        }
    }

    /// A compaction's snapshot of the scheduled prompts, which leaves out some of them.
    fn snapshot(&mut self) -> String {
        let fields = self.fields();
        let left_out = self.random.below(self.prompts.len() + 1);

        let kept: Vec<String> = self.prompts[left_out..]
            .iter()
            .map(|(id, _)| format!(r#"{{"id": "{id}"}}"#))
            .collect();

        format!(
            r#"{{"type": "attachment", {fields}, "attachment": {{"type": "session_cron_carry", "tasks": [{}]}}}}"#,
            kept.join(", ")
        )
    }

    fn line(&mut self) -> String {
        match self.random.below(16) {
            0..5 => self.call(),
            5..9 => self.result(),
            9 | 10 => self.end(),
            11 => self.prompt("Ship it. \\ud83d\\ude00 \u{1f600}", "human"),
            12 => {
                let (_, text) = self.prompts.last().cloned().unwrap_or_default();

                self.prompt(&text, "scheduled")
            }
            13 => {
                let task = self.tasks.last().cloned().unwrap_or_default();
                let text = format!("<task-notification><task-id>{task}</task-id>");

                self.prompt(&text, "task-notification")
            }
            14 if self.random.below(2) == 0 => self.snapshot(),
            14 => self
                .random
                .pick(&["", " \t", r#"{"type": "assis"#, "[1]", "\0"])
                .to_owned(),
            _ => {
                let index = self.random.below(self.lines.len() + 1);

                self.lines.get(index).cloned().unwrap_or_default()
            }
        }
    }
}

/// A made-up transcript of this many lines, which end in one way or another.
pub fn story(seed: u64, length: usize) -> String {
    let mut story = Story {
        random: Random::new(seed),
        lines: Vec::new(),
        open: Vec::new(),
        tasks: Vec::new(),
        prompts: Vec::new(),
    };

    for _ in 0..length {
        let line = story.line();
        story.lines.push(line);
    }

    let mut text = String::new();

    for line in &story.lines {
        text += line;
        text += story.random.pick(&["\n", "\n", "\r\n"]);
    }

    text
}

/// Waits until a change to a file is sure to have another time than the last one. Some
/// systems' clocks tick only every 10 ms.
pub fn wait_for_tick() {
    std::thread::sleep(Duration::from_millis(20));
}

/// A file with this text, with the directories above it.
pub fn write(path: &Path, text: &str) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();

    path.to_path_buf()
}

/// Sets what may be done with the file or directory at `path`.
#[cfg(unix)]
pub fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;

    let permissions = std::fs::Permissions::from_mode(mode);

    std::fs::set_permissions(path, permissions).unwrap();
}

/// Writes a shell script that can be run. None starts meanwhile, since Linux runs no file that
/// another program has open for writing, and one that starts has all that this process has open.
/// It's always a new file, since macOS kills a program at times if its file was written to after
/// it ran.
#[cfg(unix)]
pub fn write_program(path: &Path, script: &str) -> PathBuf {
    let _starting = process::STARTING
        .lock()
        .unwrap_or_else(PoisonError::into_inner);

    let new = write(&path.with_extension("new"), &format!("#!/bin/sh\n{script}"));
    set_mode(&new, 0o755);
    std::fs::rename(new, path).unwrap();

    path.to_path_buf()
}

/// A file or a directory that can't be read until this is dropped.
#[cfg(unix)]
pub struct Locked(PathBuf);

#[cfg(unix)]
impl Locked {
    /// Takes away every permission on `path`, or gives `None` for a user, such as root, who
    /// can read it all the same.
    pub fn new(path: &Path) -> Option<Self> {
        let locked = Self(path.to_path_buf());
        set_mode(path, 0);

        let is_read = path.read_dir().is_ok() || std::fs::read(path).is_ok();

        (!is_read).then_some(locked)
    }
}

#[cfg(unix)]
impl Drop for Locked {
    fn drop(&mut self) {
        set_mode(&self.0, 0o700);
    }
}

/// A git repo in a directory that's deleted with it, made by git itself.
pub struct Repo(tempfile::TempDir);

impl Repo {
    /// An empty one, with `main` checked out.
    pub fn new() -> Self {
        Self::with(&[])
    }

    /// An empty one that `git init` makes with these options.
    pub fn with(options: &[&str]) -> Self {
        let repo = Self(tempfile::tempdir().unwrap());
        repo.git(&[&["init", "-q", "-b", "main"], options].concat());

        // For what commits to it without `git`.
        let config = repo.path().join(".git/config");
        let text = std::fs::read_to_string(&config).unwrap();
        let user = "[user]\n\tname = Ada\n\temail = ada@example.com\n";
        std::fs::write(config, text + user).unwrap();

        repo
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// What git prints for these arguments, without the newline at the end, whatever the
    /// user's own settings are and whatever repo the environment points it at.
    pub fn git(&self, arguments: &[&str]) -> String {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(self.path())
            .args(arguments)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");

        for variable in git::IGNORED_VARIABLES {
            command.env_remove(variable);
        }

        command.stdout(Stdio::piped()).stderr(Stdio::piped());

        let output = process::start(&mut command)
            .and_then(Child::wait_with_output)
            .unwrap();
        let error = String::from_utf8_lossy(&output.stderr);

        assert!(output.status.success(), "git {arguments:?}: {error}");

        String::from_utf8(output.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }

    /// Commits this file with this text to the branch that's checked out, and gives the commit.
    pub fn commit(&self, path: &str, text: &str) -> String {
        write(&self.path().join(path), text);
        self.git(&["add", "-f", path]);
        self.git(&["commit", "-q", "-m", "A commit"]);

        self.git(&["rev-parse", "HEAD"])
    }

    /// Where git keeps what it has for `name`, such as `main:notes.txt`.
    fn object(&self, name: &str) -> PathBuf {
        let id = self.git(&["rev-parse", name]);
        let (directory, file) = id.split_at(2);

        self.path().join(".git/objects").join(directory).join(file)
    }

    /// Loses what git has for `name`.
    pub fn lose(&self, name: &str) {
        std::fs::remove_file(self.object(name)).unwrap();
    }

    /// Puts what git has for `other` in the place of what it has for `name`.
    pub fn swap(&self, name: &str, other: &str) {
        self.lose(name);
        std::fs::copy(self.object(other), self.object(name)).unwrap();
    }

    /// Commits a log to this path of which git can only read the start.
    pub fn commit_damaged(&self, path: &str) {
        let lines: String = (0..1000).map(|i| format!("{{\"n\":{i}}}\n")).collect();
        self.commit(path, &lines);

        let object = self.object(&format!("HEAD:{path}"));
        let contents = std::fs::read(&object).unwrap();

        std::fs::remove_file(&object).unwrap();
        std::fs::write(&object, &contents[..contents.len() / 2]).unwrap();
    }
}
