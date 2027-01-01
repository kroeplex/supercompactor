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

/// Sets how far a step has got, if the list has it.
fn set_status(steps: &mut [Step], index: usize, status: Status) {
    if let Some(step) = steps.get_mut(index) {
        step.status = status;
    }
}

/// Completes the step in progress, if there's one, and starts the next pending one.
fn advance(steps: &mut [Step]) {
    let current = steps
        .iter()
        .position(|step| step.status == Status::InProgress);
    let after = current.map_or(0, |index| index + 1);

    let next = steps
        .iter()
        .skip(after)
        .position(|step| step.status == Status::Pending);

    if let Some(index) = current {
        set_status(steps, index, Status::Completed);
    }

    if let Some(index) = next {
        set_status(steps, after + index, Status::InProgress);
    }
}

impl PlanUpdate {
    /// The change that an `update_plan` call's input asks for.
    pub fn of(input: &Object<'_>) -> Self {
        let steps = input.get("items").map(|items| {
            items
                .items()
                .unwrap_or_default()
                .into_iter()
                .filter_map(Value::object)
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

    /// Makes this change to the task list.
    pub fn apply(&self, steps: &mut Vec<Step>) {
        if let Some(whole) = &self.steps {
            steps.clone_from(whole);
        }

        if self.advance {
            advance(steps);
        }

        for number in &self.done {
            set_status(steps, number - 1, Status::Completed);
        }

        if let Some(number) = self.start {
            set_status(steps, number - 1, Status::InProgress);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(json: &str) -> PlanUpdate {
        PlanUpdate::of(&Object::parse(json.as_bytes()).unwrap())
    }

    /// The statuses of a list of steps with these, once each change is made to it.
    fn statuses(before: &[Status], changes: &[&str]) -> Vec<Status> {
        let mut steps = before
            .iter()
            .map(|status| Step {
                text: String::new(),
                status: *status,
            })
            .collect();

        for change in changes {
            update(change).apply(&mut steps);
        }

        steps.iter().map(|step| step.status).collect()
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

    #[test]
    fn apply_advances_from_the_step_in_progress() {
        use Status::Completed;
        use Status::InProgress;
        use Status::Other;
        use Status::Pending;

        let advance = r#"{"advance": true}"#;

        assert_eq!(
            statuses(&[Pending, InProgress, Other, Pending], &[advance]),
            [Pending, Completed, Other, InProgress]
        );
        assert_eq!(statuses(&[InProgress], &[advance]), [Completed]);
        assert_eq!(
            statuses(&[Completed, Pending, Pending], &[advance]),
            [Completed, InProgress, Pending]
        );
        assert!(statuses(&[], &[advance]).is_empty());
    }

    #[test]
    fn apply_sets_steps_by_number_after_advancing() {
        use Status::Completed;
        use Status::InProgress;
        use Status::Pending;

        assert_eq!(
            statuses(
                &[InProgress, Pending, Pending],
                &[r#"{"advance": true, "done": [2, 9], "start": 3}"#]
            ),
            [Completed, Completed, InProgress]
        );
        assert_eq!(
            statuses(&[InProgress], &[r#"{"start": 2}"#, r#"{"done": [0]}"#]),
            [InProgress]
        );
    }

    #[test]
    fn apply_takes_a_whole_list_in_place_of_the_last() {
        let whole = r#"{"items": [{"content": "Ship", "status": "pending"}], "advance": true}"#;

        assert_eq!(
            statuses(&[Status::Completed, Status::InProgress], &[whole]),
            [Status::InProgress]
        );
        assert!(statuses(&[Status::InProgress], &[r#"{"items": []}"#]).is_empty());
    }
}
