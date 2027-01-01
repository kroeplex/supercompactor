//! Changes to the task list that a session keeps through its `update_plan` tool.

use std::borrow::Cow;

use crate::json::Object;
use crate::json::Value;

/// How far a step has got.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Pending,
    InProgress,
    Completed,
    Other,
}

/// A step of the task list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Step {
    pub text: String,
    pub status: Status,
}

impl Step {
    fn of(item: &Object<'_>) -> Self {
        let status = match item.get("status").and_then(Value::text).as_deref() {
            Some("pending") => Status::Pending,
            Some("in_progress") => Status::InProgress,
            Some("completed") => Status::Completed,
            _ => Status::Other,
        };

        let text = item.get("content").and_then(Value::text);

        Self {
            text: text.map(Cow::into_owned).unwrap_or_default(),
            status,
        }
    }
}

/// A change to the task list, whose parts apply in this order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PlanUpdate {
    /// The whole list anew, if it's given.
    pub steps: Option<Vec<Step>>,

    /// Whether the step in progress is completed, and the next pending one started.
    pub advance: bool,

    /// The steps completed, by number, from 1. The list may not have them all.
    pub done: Vec<usize>,

    /// The step started, by number, from 1.
    pub start: Option<usize>,
}

/// The step that `value` numbers, if it can be one's number.
fn step_number(value: Value<'_>) -> Option<usize> {
    value
        .integer()
        .and_then(|number| usize::try_from(number).ok())
        .filter(|number| *number > 0)
}

impl PlanUpdate {
    /// The change that an `update_plan` call's input asks for.
    pub fn of(input: &Object<'_>) -> Self {
        let steps = input.get("items").map(|items| {
            items
                .items()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|item| Object::of(Some(item)))
                .map(|item| Step::of(&item))
                .collect()
        });

        let done = input
            .get("done")
            .and_then(Value::items)
            .unwrap_or_default()
            .into_iter()
            .filter_map(step_number)
            .collect();

        Self {
            steps,
            advance: input.get("advance").is_some_and(Value::is_true),
            done,
            start: input.get("start").and_then(step_number),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(json: &str) -> PlanUpdate {
        PlanUpdate::of(&Object::parse(json.as_bytes()).unwrap())
    }

    #[test]
    fn of_reads_a_whole_list() {
        let update = update(
            r#"{"items": [
                {"content": "Write the tests", "status": "completed"},
                {"content": "Run them", "status": "in_progress"},
                {"content": "Ship", "status": "pending"},
                {"status": "blocked"},
                "Rest"
            ]}"#,
        );

        let step = |text: &str, status| Step {
            text: text.to_owned(),
            status,
        };
        let expected = vec![
            step("Write the tests", Status::Completed),
            step("Run them", Status::InProgress),
            step("Ship", Status::Pending),
            step("", Status::Other),
        ];

        assert_eq!(update.steps, Some(expected));
        assert!(!update.advance);
    }

    #[test]
    fn of_tells_an_emptied_list_from_one_that_stays() {
        assert_eq!(update(r#"{"items": []}"#).steps, Some(Vec::new()));
        assert_eq!(update(r#"{"items": null}"#).steps, Some(Vec::new()));
        assert_eq!(update("{}"), PlanUpdate::default());
    }

    #[test]
    fn of_reads_steps_that_moved() {
        let update = update(r#"{"advance": true, "done": [1, 0, -2, 3.0, "4", 5], "start": 2}"#);

        assert!(update.advance);
        assert_eq!(update.done, [1, 5]);
        assert_eq!(update.start, Some(2));
    }

    #[test]
    fn of_advances_only_on_true() {
        assert!(!update(r#"{"advance": 1, "start": 0}"#).advance);
        assert_eq!(update(r#"{"advance": 1, "start": 0}"#).start, None);
    }
}
