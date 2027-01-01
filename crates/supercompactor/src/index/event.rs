//! What happens in a transcript, as far as what its session waits on, or its task list,
//! depends on it.

use std::collections::BTreeSet;
use std::fs::File;
use std::io;

use chrono::DateTime;
use chrono::Utc;

use crate::index::again;
use crate::index::again::CallPlace;
use crate::index::bytes::Input;
use crate::index::bytes::Stored;
use crate::line::arrival::Arrival;
use crate::line::call::Action;
use crate::line::call::Background;
use crate::line::result::ToolResult;

/// A scheduled prompt. Its text is in the call that set it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScheduledPrompt {
    pub id: String,
    pub call: CallPlace,

    /// Whether it runs again and again, and not just once.
    pub is_recurring: bool,

    /// When it expires, if it does and that's known.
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

impl Stored for ScheduledPrompt {
    fn store(&self, output: &mut Vec<u8>) {
        self.id.store(output);
        self.call.store(output);
        self.is_recurring.store(output);
        self.expires.store(output);
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        Some(Self {
            id: Stored::load(input)?,
            call: Stored::load(input)?,
            is_recurring: Stored::load(input)?,
            expires: Stored::load(input)?,
        })
    }
}

/// Something that happened.
#[derive(Clone, Debug, Eq, PartialEq)]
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
    PromptArrived(Option<DateTime<Utc>>),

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

impl Stored for Event {
    fn store(&self, output: &mut Vec<u8>) {
        match self {
            Self::AgentCalled(call) => {
                0_u8.store(output);
                call.store(output);
            }
            Self::AgentRan { agent, call } => {
                1_u8.store(output);
                agent.store(output);
                call.store(output);
            }
            Self::AgentResumed { agent, call } => {
                2_u8.store(output);
                agent.store(output);
                call.store(output);
            }
            Self::TaskStarted { task, call } => {
                3_u8.store(output);
                task.store(output);
                call.store(output);
            }
            Self::TaskEnded(task) => {
                4_u8.store(output);
                task.store(output);
            }
            Self::PromptSet(prompt) => {
                5_u8.store(output);
                prompt.store(output);
            }
            Self::PromptEnded(prompt) => {
                6_u8.store(output);
                prompt.store(output);
            }
            Self::PromptsKept(prompts) => {
                7_u8.store(output);
                prompts.store(output);
            }
            Self::PromptArrived(time) => {
                8_u8.store(output);
                time.store(output);
            }
            Self::PlanChanged { call, is_whole } => {
                9_u8.store(output);
                call.store(output);
                is_whole.store(output);
            }
            Self::WrappedUp => 10_u8.store(output),
            Self::Answered(call) => {
                11_u8.store(output);
                call.store(output);
            }
        }
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        let event = match u8::load(input)? {
            0 => Self::AgentCalled(Stored::load(input)?),
            1 => Self::AgentRan {
                agent: Stored::load(input)?,
                call: Stored::load(input)?,
            },
            2 => Self::AgentResumed {
                agent: Stored::load(input)?,
                call: Stored::load(input)?,
            },
            3 => Self::TaskStarted {
                task: Stored::load(input)?,
                call: Stored::load(input)?,
            },
            4 => Self::TaskEnded(Stored::load(input)?),
            5 => Self::PromptSet(Stored::load(input)?),
            6 => Self::PromptEnded(Stored::load(input)?),
            7 => Self::PromptsKept(Stored::load(input)?),
            8 => Self::PromptArrived(Stored::load(input)?),
            9 => Self::PlanChanged {
                call: Stored::load(input)?,
                is_whole: Stored::load(input)?,
            },
            10 => Self::WrappedUp,
            11 => Self::Answered(Stored::load(input)?),
            _ => None?,
        };

        Some(event)
    }
}

/// What the result of a call tells.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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

impl Stored for Awaited {
    fn store(&self, output: &mut Vec<u8>) {
        let number: u8 = match self {
            Self::Nothing => 0,
            Self::Plan { is_whole: false } => 1,
            Self::Plan { is_whole: true } => 2,
            Self::Prompt => 3,
            Self::Start(Background::Command) => 4,
            Self::Start(Background::Agent) => 5,
            Self::Start(Background::Message) => 6,
        };

        number.store(output);
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        let awaited = match u8::load(input)? {
            0 => Self::Nothing,
            1 => Self::Plan { is_whole: false },
            2 => Self::Plan { is_whole: true },
            3 => Self::Prompt,
            4 => Self::Start(Background::Command),
            5 => Self::Start(Background::Agent),
            6 => Self::Start(Background::Message),
            _ => None?,
        };

        Some(awaited)
    }
}

/// A call that still waits for its result.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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

impl Stored for OpenCall {
    fn store(&self, output: &mut Vec<u8>) {
        self.place.store(output);
        self.awaited.store(output);
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        Some(Self {
            place: Stored::load(input)?,
            awaited: Stored::load(input)?,
        })
    }
}
