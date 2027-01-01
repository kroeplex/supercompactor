//! The results of tool calls, and what they say was started.

use std::borrow::Cow;

use chrono::DateTime;
use chrono::TimeDelta;
use chrono::Utc;

use crate::json::Object;
use crate::json::Value;
use crate::line::call::Action;
use crate::line::call::Background;
use crate::line::text;
use crate::line::text::Content;

/// What a scheduled prompt's result says about it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Scheduled {
    pub id: String,

    /// Whether it runs again and again, until it expires or is deleted, and not just once.
    pub recurring: bool,

    /// How long after its result it expires, if it does.
    expires_after: Option<TimeDelta>,
}

impl Scheduled {
    /// When it expires, if it does, by when its result was written. Its last run is the first
    /// one after that.
    pub fn expires(&self, written: DateTime<Utc>) -> Option<DateTime<Utc>> {
        written.checked_add_signed(self.expires_after?)
    }
}

/// What a tool call's result says was started.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Started {
    /// The ID of a task that goes on in the background.
    pub task: Option<String>,

    /// The ID of the subagent that a message resumed in the background, unless it started a
    /// task.
    pub resumed: Option<String>,

    /// The ID of the subagent that ran, in the background or not.
    pub agent: Option<String>,

    /// The prompt that was scheduled.
    pub scheduled: Option<Scheduled>,
}

/// Each ID that follows `agentId: ` in `text`.
fn agent_ids(text: &str) -> impl Iterator<Item = &str> {
    let mut before = None;
    let mut rest = text;

    std::iter::from_fn(move || {
        let mut found = None;

        while found.is_none()
            && let Some((skipped, after)) = rest.split_once("agentId: ")
        {
            let starts_word = !skipped
                .chars()
                .next_back()
                .or(before)
                .is_some_and(text::is_word);

            found = text::leading_id(after).filter(|_| starts_word);
            rest = &after[found.map_or(0, str::len)..];
            before = found.map_or(Some(' '), |id| id.chars().next_back());
        }

        found
    })
}

/// What follows the words that say a command was moved to the background, which start with
/// its task's ID.
fn moved(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("Command ")?;

    let after_timeout = rest
        .strip_prefix("did not complete within its ")
        .and_then(|rest| rest.split_once("s timeout and "))
        .filter(|(seconds, _)| {
            !seconds.is_empty() && seconds.bytes().all(|byte| byte.is_ascii_digit())
        })
        .map(|(_, rest)| rest);

    after_timeout
        .unwrap_or(rest)
        .strip_prefix("was moved to the background (ID: ")
}

/// The ID of the subagent that a result says was launched in the background.
fn launched_agent(text: &str) -> Option<&str> {
    text.strip_prefix("Async agent launched")
        .filter(|rest| !rest.starts_with(text::is_word))
        .and_then(|rest| agent_ids(rest).next())
}

/// The ID of the background task that a result says was started.
fn task(text: &str) -> Option<&str> {
    text.strip_prefix("Command running in background with ID: ")
        .or_else(|| text.strip_prefix("Command was manually backgrounded by user with ID: "))
        .or_else(|| moved(text))
        .and_then(text::leading_id)
        .or_else(|| launched_agent(text))
}

/// The ID of the subagent that a message's result says it resumed.
fn resumed(text: &str) -> Option<&str> {
    text.split("\"resumedAgentId\"").skip(1).find_map(|rest| {
        let rest = text::trim_start(rest).strip_prefix(':')?;
        let value = text::trim_start(rest).strip_prefix('"')?;

        text::leading_id(value).filter(|id| value[id.len()..].starts_with('"'))
    })
}

/// The prompt that a result says was scheduled.
fn scheduled(text: &str) -> Option<Scheduled> {
    let rest = text.strip_prefix("Scheduled ")?;
    let recurring = rest.strip_prefix("recurring job ");
    let rest = recurring.or_else(|| rest.strip_prefix("one-shot task "))?;

    let end = rest
        .find(|character: char| !matches!(character, '0'..='9' | 'a'..='f'))
        .unwrap_or(rest.len());

    let expires_after = rest.split("Auto-expires after ").skip(1).find_map(|rest| {
        let (days, unit) = rest.split_once(' ')?;
        let is_number = days.bytes().all(|byte| byte.is_ascii_digit());

        (is_number && unit.starts_with("day")).then(|| days.parse().ok())?
    });

    (end > 0).then(|| Scheduled {
        id: rest[..end].to_owned(),
        recurring: recurring.is_some(),
        expires_after: expires_after.and_then(TimeDelta::try_days),
    })
}

/// A tool call's result.
#[derive(Clone, Debug)]
pub struct ToolResult<'a> {
    /// The ID of the call.
    pub call: Cow<'a, str>,

    /// Whether the result says that the call failed.
    pub failed: bool,

    content: Option<Value<'a>>,
}

impl<'a> ToolResult<'a> {
    /// The result that a `tool_result` block holds.
    pub fn of(block: &Object<'a>) -> Self {
        let call = block.get("tool_use_id").and_then(Value::text);

        Self {
            call: call.unwrap_or_default(),
            failed: block.get("is_error").is_some_and(Value::is_true),
            content: block.get("content"),
        }
    }

    /// The result's text.
    pub fn text(&self) -> Cow<'a, str> {
        Content::of(self.content).flatten()
    }

    /// What the result says was started, if it's the result of a call that does `action`. Any
    /// tool's output can hold the same words, such as a file that was read.
    pub fn started(&self, action: &Action) -> Started {
        let text = self.text();
        let text = text::trim(&text);
        let mut started = Started::default();

        match action {
            Action::Start { what, .. } => {
                started.task = task(text).map(str::to_owned);

                if *what == Background::Agent {
                    started.agent = agent_ids(text).last().map(str::to_owned);
                }

                if *what == Background::Message && started.task.is_none() {
                    started.resumed = resumed(text).map(str::to_owned);
                }
            }
            Action::Schedule { .. } => started.scheduled = scheduled(text),
            Action::UpdatePlan(_) | Action::WrapUp | Action::Unschedule(_) | Action::Stop(_) => {}
        }

        started
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::line::plan::PlanUpdate;

    /// What a result with this text, given as JSON, says was started by a call that does
    /// `action`.
    fn started(text: &str, action: &Action) -> Started {
        let block = format!(r#"{{"content": "{text}"}}"#);

        ToolResult::of(&Object::parse(block.as_bytes()).unwrap()).started(action)
    }

    /// The action of a call that starts `what`.
    fn start(what: Background) -> Action {
        Action::Start {
            what,
            detail: String::new(),
        }
    }

    #[test]
    fn of_reads_a_result() {
        let block = br#"{"type": "tool_result", "tool_use_id": "toolu_01", "is_error": true, "content": [{"type": "text", "text": "No such file"}]}"#;
        let result = ToolResult::of(&Object::parse(block).unwrap());

        assert_eq!(result.call, "toolu_01");
        assert!(result.failed);
        assert_eq!(result.text(), "No such file");
    }

    #[test]
    fn started_reads_the_text_without_white_space_around_it() {
        let text = r"\n Command running in background with ID: b7fe. Output: /srv/out";

        assert_eq!(
            started(text, &start(Background::Command)).task.as_deref(),
            Some("b7fe")
        );
    }

    #[test]
    fn started_gives_only_what_the_call_can_start() {
        let schedule = Action::Schedule {
            prompt: String::new(),
            detail: String::new(),
        };

        // As a file can, this holds the words for everything but a launched task.
        let text = r#"Scheduled one-shot task ff01. agentId: a1b2, \"resumedAgentId\": \"c3d4\""#;

        let agent = Started {
            agent: Some("a1b2".to_owned()),
            ..Started::default()
        };

        let message = Started {
            resumed: Some("c3d4".to_owned()),
            ..Started::default()
        };

        assert_eq!(started(text, &start(Background::Agent)), agent);
        assert_eq!(started(text, &start(Background::Message)), message);
        assert_eq!(started(text, &schedule).scheduled.unwrap().id, "ff01");

        for action in [
            start(Background::Command),
            Action::WrapUp,
            Action::Stop("b7fe".to_owned()),
            Action::Unschedule("ff01".to_owned()),
            Action::UpdatePlan(PlanUpdate::default()),
        ] {
            assert_eq!(started(text, &action), Started::default(), "{action:?}");
        }
    }

    #[test]
    fn started_takes_a_launched_task_before_a_resumed_one() {
        let text = r#"Async agent launched. agentId: a1b2, \"resumedAgentId\": \"c3d4\""#;
        let started = started(text, &start(Background::Message));

        assert_eq!(started.task.as_deref(), Some("a1b2"));
        assert_eq!(started.resumed, None);
    }

    #[test]
    fn started_names_a_subagent_in_the_background_too() {
        let text = "Async agent launched. agentId: a1b2";
        let started = started(text, &start(Background::Agent));

        assert_eq!(started.task.as_deref(), Some("a1b2"));
        assert_eq!(started.agent.as_deref(), Some("a1b2"));
    }

    #[test]
    fn started_names_a_subagent_by_its_last_id() {
        // The subagent's report comes first, and can quote another's ID.
        let text = r"It was agentId: a1b2 that failed.\nagentId: c3d4 (for a later message)";

        assert_eq!(
            started(text, &start(Background::Agent)).agent.as_deref(),
            Some("c3d4")
        );
    }

    #[test]
    fn task_finds_a_command_in_the_background() {
        let cases = [
            "Command running in background with ID: b7-fe. Output is in a file",
            "Command was manually backgrounded by user with ID: b7-fe",
            "Command was moved to the background (ID: b7-fe).",
            "Command did not complete within its 120s timeout and was moved to the background (ID: b7-fe)",
        ];

        for text in cases {
            assert_eq!(task(text), Some("b7-fe"), "{text}");
        }
    }

    #[test]
    fn task_finds_a_subagent_by_its_first_id() {
        assert_eq!(
            task("Async agent launched successfully.\nagentId: a1b2 (internal)\nagentId: c3d4"),
            Some("a1b2")
        );
    }

    #[test]
    fn task_needs_the_words_at_the_start_and_an_id() {
        let cases = [
            "It said: Command running in background with ID: b7fe",
            "Command running in background with ID: ",
            "Command did not complete within its two-minute timeout and was moved to the background (ID: b7fe)",
            "Command did not complete within its s timeout and was moved to the background (ID: b7fe)",
            "Async agent launched without an ID",
            "Async agent launchedagentId: a1b2",
            "Async agents launched: agentId: a1b2",
        ];

        for text in cases {
            assert_eq!(task(text), None, "{text}");
        }
    }

    #[test]
    fn agent_ids_need_the_word_by_itself() {
        let ids = |text| agent_ids(text).collect::<Vec<&str>>();

        assert_eq!(
            ids("agentId: a1, (agentId: b-2) subagentId: c3 agentId: , agentId: d4"),
            ["a1", "b-2", "d4"]
        );
        assert_eq!(ids("agentId: agentId: a1"), ["agentId"]);
        assert!(ids("agentId:a1").is_empty());
    }

    #[test]
    fn resumed_finds_the_first_whole_id() {
        assert_eq!(
            resumed(r#"{"success": true, "resumedAgentId" : "a1b2"}"#),
            Some("a1b2")
        );
        assert_eq!(
            resumed(r#""resumedAgentId": null, "resumedAgentId":"c3""#),
            Some("c3")
        );
        assert_eq!(resumed(r#""resumedAgentId": "a1 b2""#), None);
        assert_eq!(resumed(r#"resumedAgentId: "a1b2""#), None);
    }

    #[test]
    fn scheduled_reads_a_recurring_prompt_and_when_it_expires() {
        assert_eq!(
            scheduled(
                "Scheduled recurring job 0a1b (every 4 minutes).\nAuto-expires after 3 days."
            ),
            Some(Scheduled {
                id: "0a1b".to_owned(),
                recurring: true,
                expires_after: Some(TimeDelta::days(3)),
            })
        );
    }

    #[test]
    fn scheduled_reads_a_prompt_that_runs_once() {
        assert_eq!(
            scheduled("Scheduled one-shot task ff01 (at 09:00)"),
            Some(Scheduled {
                id: "ff01".to_owned(),
                recurring: false,
                expires_after: None,
            })
        );
    }

    #[test]
    fn scheduled_passes_over_what_isnt_a_number_of_days() {
        let text =
            "Scheduled recurring job 0a1b. Auto-expires after 2 hours. Auto-expires after 1 day";

        assert_eq!(
            scheduled(text).unwrap().expires_after,
            Some(TimeDelta::days(1))
        );
        assert_eq!(scheduled("Scheduled recurring job xyz"), None);
        assert_eq!(scheduled("Scheduled job 0a1b"), None);
    }

    #[test]
    fn expires_counts_from_the_result() {
        let written = DateTime::from_timestamp(1_796_126_400, 0).unwrap();
        let text = "Scheduled recurring job 0a1b. Auto-expires after 3 days";

        assert_eq!(
            scheduled(text).unwrap().expires(written),
            Some(written + TimeDelta::days(3))
        );
        assert_eq!(
            scheduled("Scheduled recurring job 0a1b")
                .unwrap()
                .expires(written),
            None
        );
    }

    #[test]
    fn expires_never_comes_after_more_days_than_time_holds() {
        let written = DateTime::from_timestamp(1_796_126_400, 0).unwrap();

        for days in ["99999999999", "99999999999999999999"] {
            let text = format!("Scheduled recurring job 0a1b. Auto-expires after {days} days");

            assert_eq!(scheduled(&text).unwrap().expires(written), None, "{days}");
        }
    }
}
