//! A prompt's arrival, for what it brings to an end: the background tasks that a notification
//! names, or a scheduled prompt.

use crate::line::text;

/// A prompt's text, as it arrived.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Arrival {
    /// Without white space around it.
    pub text: String,

    /// Whether it came on a schedule.
    pub scheduled: bool,
}

impl Arrival {
    /// The IDs of the background tasks that it says have ended.
    pub fn ended_tasks(&self) -> Vec<&str> {
        let is_id = |id: &&str| !id.is_empty() && !id.contains(text::is_space);

        self.text
            .split("<task-id>")
            .skip(1)
            .filter(|_| self.text.starts_with("<task-notification>"))
            .filter_map(|rest| rest.split_once('<'))
            .filter(|(_, after)| after.starts_with("/task-id>"))
            .map(|(id, _)| id)
            .filter(is_id)
            .collect()
    }

    /// The slash command that it is, as it was typed or scheduled, such as `/loop 4m tick`.
    pub fn command(&self) -> Option<String> {
        let (_, rest) = self.text.split_once("<command-name>")?;
        let (name, rest) = rest.split_once("</command-name>")?;
        let (_, rest) = rest.split_once("<command-args>")?;
        let (arguments, _) = rest.split_once("</command-args>")?;

        let command = format!("{} {}", text::trim(name), text::trim(arguments));

        Some(text::trim(&command).to_owned())
    }

    /// Whether it's a run of the scheduled prompt whose text, without white space around it,
    /// is `prompt`. One can arrive as a slash command, or joined with others due at once.
    pub fn is_run_of(&self, prompt: &str) -> bool {
        self.scheduled
            && !prompt.is_empty()
            && (self.text.contains(prompt) || self.command().as_deref() == Some(prompt))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arrival(text: &str, scheduled: bool) -> Arrival {
        Arrival {
            text: text.to_owned(),
            scheduled,
        }
    }

    #[test]
    fn ended_tasks_lists_each_that_a_notification_names() {
        let notification = arrival(
            "<task-notification>\n<task-id>b7fe</task-id>\n<status>completed</status>\n</task-notification>\n\
             <task-notification><task-id>a1-b2</task-id></task-notification>",
            false,
        );

        assert_eq!(notification.ended_tasks(), ["b7fe", "a1-b2"]);
    }

    #[test]
    fn ended_tasks_needs_a_notification_and_whole_ids() {
        let quoted = arrival("It said <task-id>b7fe</task-id>", false);
        let broken = arrival(
            "<task-notification><task-id></task-id><task-id>a b</task-id><task-id>c3</status>",
            false,
        );
        let nested = arrival("<task-notification><task-id><task-id>b7fe</task-id>", false);

        assert!(quoted.ended_tasks().is_empty());
        assert!(broken.ended_tasks().is_empty());
        assert_eq!(nested.ended_tasks(), ["b7fe"]);
    }

    #[test]
    fn command_restates_a_slash_command() {
        let text = "<command-message>loop</command-message>\n<command-name>/loop</command-name>\n<command-args> 4m tick </command-args>";

        assert_eq!(arrival(text, true).command().unwrap(), "/loop 4m tick");
        assert_eq!(
            arrival(
                "<command-name>/clear</command-name><command-args></command-args>",
                false
            )
            .command()
            .unwrap(),
            "/clear"
        );
        assert_eq!(arrival("/loop 4m tick", true).command(), None);
        assert_eq!(
            arrival("<command-name>/clear</command-name>", false).command(),
            None
        );
    }

    #[test]
    fn is_run_of_takes_a_prompt_alone_joined_or_as_a_command() {
        let command = "<command-name>/loop</command-name><command-args>4m tick</command-args>";

        assert!(arrival("check the build", true).is_run_of("check the build"));
        assert!(arrival("water the plants\ncheck the build", true).is_run_of("check the build"));
        assert!(arrival(command, true).is_run_of("/loop 4m tick"));
        assert!(!arrival("check the tests", true).is_run_of("check the build"));
    }

    #[test]
    fn is_run_of_needs_a_schedule_and_a_prompt() {
        assert!(!arrival("check the build", false).is_run_of("check the build"));
        assert!(!arrival("check the build", true).is_run_of(""));
    }
}
