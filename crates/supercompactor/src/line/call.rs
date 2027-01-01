//! The tool calls that a reply makes, and what they do to what the session waits on and to
//! its task list.

use std::borrow::Cow;

use serde::Deserialize;
use serde::Serialize;

use crate::json::Object;
use crate::json::Value;
use crate::line::plan::PlanUpdate;
use crate::line::text;

/// What a call can start in the background.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Background {
    /// A shell command.
    Command,

    /// A subagent.
    Agent,

    /// A subagent that had ended, which a message resumes.
    Message,
}

/// What a tool call does, if it bears on what the session waits on or on its task list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    /// Changes the task list, unless its result says that it failed.
    UpdatePlan(PlanUpdate),

    /// Leaves no step open at the turn's end, until the task list changes again.
    WrapUp,

    /// Schedules `prompt`. The result says under which ID.
    Schedule {
        prompt: String,

        /// What it's for, or else when it runs, on one line.
        detail: String,
    },

    /// Deletes the scheduled prompt with this ID.
    Unschedule(String),

    /// Stops the background task with this ID.
    Stop(String),

    /// Starts what can go on in the background. The result says whether it does.
    Start {
        what: Background,

        /// The command, or what the subagent or the message is for, on one line.
        detail: String,
    },
}

/// A tool call.
#[derive(Clone, Debug)]
pub struct ToolCall<'a> {
    /// The call's ID, which its result names.
    pub id: Cow<'a, str>,

    /// The tool's name.
    pub name: Cow<'a, str>,

    input: Option<Value<'a>>,
}

impl<'a> ToolCall<'a> {
    /// The call that a `tool_use` block holds.
    pub fn of(block: &Object<'a>) -> Self {
        let text = |key| block.get(key).and_then(Value::text).unwrap_or_default();

        Self {
            id: text("id"),
            name: text("name"),
            input: block.get("input"),
        }
    }

    /// The call's input, as JSON.
    pub fn input(&self) -> String {
        self.input.map_or("null".to_owned(), Value::to_json)
    }

    /// What the call does, if it bears on what the session waits on or on its task list.
    pub fn action(&self) -> Option<Action> {
        let input = self.input.and_then(Value::object).unwrap_or_default();
        let text = |key: &str| {
            let text = input.get(key).and_then(Value::text);

            text.map(Cow::into_owned).unwrap_or_default()
        };

        let detail = || {
            let first = ["description", "cron", "summary"]
                .into_iter()
                .map(text)
                .find(|text| !text.is_empty());

            text::one_line(&first.unwrap_or_default())
        };

        match &*self.name {
            "mcp__ccd_turn__update_plan" => Some(Action::UpdatePlan(PlanUpdate::of(&input))),
            "mcp__ccd_turn__wrap_up" => Some(Action::WrapUp),
            "CronCreate" => Some(Action::Schedule {
                prompt: text::trim(&text("prompt")).to_owned(),
                detail: detail(),
            }),
            "CronDelete" => Some(Action::Unschedule(text("id"))),
            "TaskStop" => Some(Action::Stop(text("task_id"))),
            "Bash" => Some(Action::Start {
                what: Background::Command,
                detail: text::one_line(&text("command")),
            }),
            "Agent" | "Task" => Some(Action::Start {
                what: Background::Agent,
                detail: detail(),
            }),
            "SendMessage" => Some(Action::Start {
                what: Background::Message,
                detail: detail(),
            }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a call of this tool with this input does.
    fn action(name: &str, input: &str) -> Option<Action> {
        let json = format!(r#"{{"type": "tool_use", "name": "{name}", "input": {input}}}"#);

        ToolCall::of(&Object::parse(json.as_bytes()).unwrap()).action()
    }

    fn start(what: Background, detail: &str) -> Option<Action> {
        Some(Action::Start {
            what,
            detail: detail.to_owned(),
        })
    }

    #[test]
    fn of_reads_a_call() {
        let block = br#"{"type": "tool_use", "id": "toolu_01", "name": "Read", "input": {"file_path":"/srv/a.txt","limit":1e3}}"#;
        let call = ToolCall::of(&Object::parse(block).unwrap());

        assert_eq!(call.id, "toolu_01");
        assert_eq!(call.name, "Read");
        assert_eq!(
            call.input(),
            r#"{"file_path": "/srv/a.txt", "limit": 1000.0}"#
        );
        assert_eq!(call.action(), None);
    }

    #[test]
    fn of_takes_missing_fields_as_empty() {
        let call = ToolCall::of(&Object::default());

        assert_eq!(call.id, "");
        assert_eq!(call.name, "");
        assert_eq!(call.input(), "null");
        assert_eq!(call.action(), None);
    }

    #[test]
    fn action_starts_a_command_by_what_it_runs() {
        assert_eq!(
            action(
                "Bash",
                r#"{"command": "make\n  test", "description": "Run the tests"}"#
            ),
            start(Background::Command, "make test")
        );
        assert_eq!(action("Bash", "{}"), start(Background::Command, ""));
    }

    #[test]
    fn action_starts_a_subagent_or_a_message_by_what_its_for() {
        assert_eq!(
            action("Agent", r#"{"description": "Review the change"}"#),
            start(Background::Agent, "Review the change")
        );
        assert_eq!(
            action("Task", r#"{"description": "", "summary": "Review"}"#),
            start(Background::Agent, "Review")
        );
        assert_eq!(
            action(
                "SendMessage",
                r#"{"to": "a1b2", "summary": "Ask for a second look"}"#
            ),
            start(Background::Message, "Ask for a second look")
        );
    }

    #[test]
    fn action_schedules_a_prompt_and_deletes_one() {
        assert_eq!(
            action(
                "CronCreate",
                r#"{"cron": "*/4 * * * *", "prompt": " check the build\n"}"#
            ),
            Some(Action::Schedule {
                prompt: "check the build".to_owned(),
                detail: "*/4 * * * *".to_owned(),
            })
        );
        assert_eq!(
            action(
                "CronCreate",
                r#"{"cron": "*/4 * * * *", "prompt": "check", "description": "Watch the build"}"#
            ),
            Some(Action::Schedule {
                prompt: "check".to_owned(),
                detail: "Watch the build".to_owned(),
            })
        );
        assert_eq!(
            action("CronDelete", r#"{"id": "0a1b"}"#),
            Some(Action::Unschedule("0a1b".to_owned()))
        );
    }

    #[test]
    fn action_stops_a_task() {
        assert_eq!(
            action("TaskStop", r#"{"task_id": "b7fe"}"#),
            Some(Action::Stop("b7fe".to_owned()))
        );
    }

    #[test]
    fn action_changes_the_task_list_or_wraps_it_up() {
        assert_eq!(
            action("mcp__ccd_turn__update_plan", r#"{"advance": true}"#),
            Some(Action::UpdatePlan(PlanUpdate {
                advance: true,
                ..PlanUpdate::default()
            }))
        );
        assert_eq!(action("mcp__ccd_turn__wrap_up", "{}"), Some(Action::WrapUp));
    }
}
