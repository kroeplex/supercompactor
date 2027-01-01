//! What happens in a transcript, as far as what its session waits on, or its task list,
//! depends on it.

use std::collections::BTreeSet;
use std::fs::File;
use std::io;

use chrono::DateTime;
use chrono::Utc;
use serde::Deserialize;
use serde::Serialize;

use crate::index::again;
use crate::index::again::CallPlace;
use crate::line::arrival::Arrival;
use crate::line::call::Action;
use crate::line::call::Background;
use crate::line::result::ToolResult;

/// A scheduled prompt. Its text is in the call that set it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ScheduledPrompt {
    pub id: String,
    pub call: CallPlace,

    /// Whether it runs again and again, and not just once.
    pub is_recurring: bool,

    /// When it expires, if it does and that's known.
    #[serde(with = "chrono::serde::ts_microseconds_option")]
    pub expires: Option<DateTime<Utc>>,
}

impl ScheduledPrompt {
    /// Whether a run of it at this time is its last: its only one, or the first after it
    /// expires.
    pub fn is_last_at(&self, time: Option<DateTime<Utc>>) -> bool {
        let has_expired = self
            .expires
            .zip(time)
            .is_some_and(|(expires, time)| time >= expires);

        !self.is_recurring || has_expired
    }

    /// Whether `arrival` is a run of it. Its text is read again, from the transcript that
    /// scheduled it, which is `file`.
    pub fn has_run(&self, arrival: &Arrival, file: &File) -> io::Result<bool> {
        let (_, action) = again::call(file, self.call)?;

        Ok(matches!(action, Action::Schedule { prompt, .. } if arrival.is_run_of(&prompt)))
    }
}

/// Something that happened.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Event {
    /// A call, by this ID, started a subagent, so its result is the subagent's report.
    AgentCalled(String),

    /// The subagent with this ID ran, in the background or not.
    AgentRan { agent: String, call: CallPlace },

    /// A message resumed the subagent with this ID in the background, which makes it a task.
    AgentResumed { agent: String, call: CallPlace },

    /// The task with this ID goes on in the background.
    TaskStarted { task: String, call: CallPlace },

    /// The task with this ID ended, or was stopped.
    TaskEnded(String),

    /// A prompt was scheduled.
    PromptSet(ScheduledPrompt),

    /// The scheduled prompt with this ID was deleted, or its last run arrived. The run of one
    /// that an earlier transcript scheduled is only a [`PromptArrived`](Self::PromptArrived),
    /// as this transcript doesn't have its text.
    PromptEnded(String),

    /// Of the prompts scheduled by then, all but these are gone.
    PromptsKept(BTreeSet<String>),

    /// Some scheduled prompt arrived, at this time if that's known.
    PromptArrived(#[serde(with = "chrono::serde::ts_microseconds_option")] Option<DateTime<Utc>>),

    /// A change to the task list was accepted.
    PlanChanged {
        call: CallPlace,

        /// Whether it gave the whole list anew, so that none before it matters.
        is_whole: bool,
    },

    /// The session wrapped up, which leaves no step open until the task list changes again.
    WrappedUp,

    /// A call with this ID, which isn't in this transcript, got its result.
    Answered(String),
}

/// What the result of a call tells.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Awaited {
    /// Nothing that anything here depends on.
    Nothing,

    /// Whether a change to the task list was accepted.
    Plan { is_whole: bool },

    /// Under which ID a prompt was scheduled.
    Prompt,

    /// Whether this goes on in the background.
    Start(Background),
}

/// A call that still waits for its result.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct OpenCall {
    pub place: CallPlace,
    pub awaited: Awaited,
}

impl OpenCall {
    /// The call at `place`, which does `action`, if that matters here.
    pub fn of(action: Option<&Action>, place: CallPlace) -> Self {
        let awaited = match action {
            Some(Action::UpdatePlan(update)) => Awaited::Plan {
                is_whole: update.steps.is_some(),
            },
            Some(Action::Schedule { .. }) => Awaited::Prompt,
            Some(Action::Start { what, .. }) => Awaited::Start(*what),
            _ => Awaited::Nothing,
        };

        Self { place, awaited }
    }

    /// What the call's result, written at this time, says happened, in order.
    pub fn outcome(&self, result: &ToolResult<'_>, written: Option<DateTime<Utc>>) -> Vec<Event> {
        let call = self.place;

        match self.awaited {
            Awaited::Nothing => Vec::new(),
            Awaited::Plan { is_whole } => (!result.failed)
                .then_some(Event::PlanChanged { call, is_whole })
                .into_iter()
                .collect(),
            Awaited::Prompt => result
                .scheduled()
                .map(|scheduled| {
                    Event::PromptSet(ScheduledPrompt {
                        expires: written.and_then(|written| scheduled.expires(written)),
                        id: scheduled.id,
                        call,
                        is_recurring: scheduled.recurring,
                    })
                })
                .into_iter()
                .collect(),
            Awaited::Start(what) => {
                let started = result.started(what);

                [
                    started.agent.map(|agent| Event::AgentRan { agent, call }),
                    started.task.map(|task| Event::TaskStarted { task, call }),
                    started
                        .resumed
                        .map(|agent| Event::AgentResumed { agent, call }),
                ]
                .into_iter()
                .flatten()
                .collect()
            }
        }
    }
}
