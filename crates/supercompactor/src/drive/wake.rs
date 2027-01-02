//! What `drive` does when a subject wakes: it reads what's new in the session, one window at a
//! time, has the model summarize it, and adds what comes back to the store.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use crate::clock;
use crate::drive::answer::Answer;
use crate::drive::answer::Context;
use crate::drive::answer::Usage;
use crate::drive::call;
use crate::drive::call::CallError;
use crate::drive::config::Config;
use crate::drive::config::UnusableConfig;
use crate::drive::outcome::Called;
use crate::drive::outcome::Outcome;
use crate::drive::pace::Turn;
use crate::drive::prompt;
use crate::drive::shared::Shared;
use crate::drive::state;
use crate::drive::state::LockedDirectory;
use crate::drive::state::StateDirectory;
use crate::drive::state::StateError;
use crate::drive::window;
use crate::drive::window::Window;
use crate::files::Place;
use crate::files::Unreadable;
use crate::history::History;
use crate::holding;
use crate::holding::Holding;
use crate::id::Id;
use crate::id::NotAnId;
use crate::index::Index;
use crate::index::message::MessageId;
use crate::json::Builder;
use crate::json::Json;
use crate::json::Value;
use crate::log::AllLogs;
use crate::log::UnreadableLog;
use crate::name::Slug;
use crate::readable;
use crate::readable::Readable;
use crate::readable::Untold;
use crate::record::Evidence;
use crate::record::Extra;
use crate::record::Record;
use crate::record::Text;
use crate::scan;
use crate::scan::recorder::RecordError;
use crate::scan::recorder::Recorder;
use crate::session::SessionError;
use crate::snapshot::Snapshot;
use crate::store::Appended;
use crate::store::StoreError;
use crate::time::Moment;
use crate::turns::message;
use crate::view::HeldSessions;
use crate::view::View;

/// An error and what caused it, on one line.
pub fn describe(error: &dyn Error) -> String {
    let mut whole = error.to_string();
    let mut cause = error.source();

    while let Some(error) = cause {
        whole.push_str(&format!(": {error}"));
        cause = error.source();
    }

    whole.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What kept a subject's wake from getting done. It's tried again later.
#[derive(Debug, thiserror::Error)]
pub enum WakeError {
    #[error(transparent)]
    State(#[from] StateError),

    #[error(transparent)]
    Config(#[from] UnusableConfig),

    #[error("there's no session: {} is missing", state::SESSION)]
    NoSession,

    #[error(transparent)]
    NotAnId(#[from] NotAnId),

    #[error(transparent)]
    Session(#[from] SessionError),

    /// A transcript can't be read.
    #[error(transparent)]
    Unreadable(#[from] Unreadable),

    #[error(transparent)]
    Store(#[from] StoreError),

    /// What's missing of a subject's log could be a mark.
    #[error(transparent)]
    Log(#[from] Arc<UnreadableLog>),

    #[error(transparent)]
    Record(#[from] RecordError),

    #[error(transparent)]
    Untold(#[from] Untold),

    /// Since when sessions are held can't be told, and that may be all that holds this one.
    #[error("there's no telling whether the session is held: {0}")]
    Holding(String),

    /// A model call failed for a reason that passes, or never started, so that it can be made
    /// again.
    #[error(transparent)]
    Call(CallError),
}

/// What a wake took in of a session, to tell later what's new.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Seen {
    /// How many stops there were.
    pub stops: usize,
}

/// How a wake ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Woken {
    /// Everything is read.
    Done(Seen),

    /// A call failed that can't be made again, so the subject is left to a person.
    Halted,

    /// The subject isn't to be driven any longer.
    Ended,
}

/// How a window was handled.
enum Step {
    /// There's more to read.
    More,

    /// A call has to be made, for which it isn't this subject's turn yet.
    NeedsTurn,

    Woken(Woken),
}

/// What's asked of a model call, and what it's asked about.
struct Asked<'a> {
    config: &'a Config,
    session: &'a Id,
    logs: &'a AllLogs,
    holding: &'a Holding,
    window: &'a Window,
}

/// How many tokens a call took, as JSON.
fn usage(usage: &Usage) -> Json {
    let count = |count: Option<i64>| count.map_or_else(Json::null, Json::integer);

    let mut json = Builder::default();
    json.add("input", &count(usage.input));
    json.add("cache_read", &count(usage.cache_read));
    json.add("cache_write", &count(usage.cache_write));
    json.add("output", &count(usage.output));

    json.finish()
}

/// What's noted of a call that took this long.
fn note(window: &Window, answer: &Answer, took: Duration, now: Moment) -> Json {
    let kind = if window.is_backfill() {
        "backfill"
    } else {
        "live"
    };
    let seconds = format!("{:.1}", took.as_secs_f64());
    let seconds = Value::parse(seconds.as_bytes()).map_or_else(Json::null, Value::to_source);

    let mut json = Builder::default();
    json.text("time", &now.to_string());
    json.text("window", kind);
    json.add("chars", &Json::number(message::size(&window.turns.texts)));
    json.add("records", &Json::number(answer.len()));
    json.add("seconds", &seconds);
    json.add(
        "usage",
        &answer.usage.as_ref().map_or_else(Json::null, usage),
    );

    json.finish()
}

/// A stopped call as a mark lists it. It's known by the first message that it was given.
fn stopped_call(window: &Window, now: Moment) -> Evidence {
    let first = window.turns.stamps.first();
    let text = |text: Option<String>| {
        text.and_then(|text| Text::parse(&text))
            .unwrap_or_else(Text::unknown)
    };

    let message = first
        .map(|stamp| &stamp.message)
        .or(window.after.as_ref())
        .map_or_else(|| "start".to_owned(), ToString::to_string);

    Evidence {
        message: text(Some(message)),
        time: text(Some(now.to_string())),
        transcript: text(first.map(|stamp| stamp.transcript.clone())),
        kind: Slug::CALL,
        extra: Extra::default(),
    }
}

/// Whom a mark is for by these settings. One that doesn't say is better than none.
fn audience(config: &Result<Config, WakeError>) -> Text {
    config
        .as_ref()
        .map_or_else(|_| Text::unknown(), |config| config.main_audience().clone())
}

/// The session of the subject with this state directory.
pub fn session(state: &StateDirectory) -> Result<Id, WakeError> {
    let session = state.read(state::SESSION)?.ok_or(WakeError::NoSession)?;

    Ok(Id::parse(&session)?)
}

/// A subject that's driven.
#[derive(Clone, Copy)]
pub struct Driven<'a> {
    pub shared: &'a Shared<'a>,

    /// Its state directory, which nobody else can drive meanwhile.
    pub locked: &'a LockedDirectory,

    /// Whether it isn't to be driven any longer.
    pub is_over: &'a (dyn Fn() -> bool + Sync),
}

impl Driven<'_> {
    pub fn state(&self) -> &StateDirectory {
        self.locked.directory()
    }

    /// The subject's session.
    pub fn session(&self) -> Result<Id, WakeError> {
        session(self.state())
    }

    /// The subject's settings.
    fn config(&self) -> Result<Config, WakeError> {
        Ok(Config::read(self.state())?)
    }

    /// The last message that was read.
    pub fn cursor(&self) -> Result<Option<MessageId>, StateError> {
        let cursor = self.state().read(state::CURSOR)?;

        Ok(cursor.as_deref().map(MessageId::of))
    }

    /// Where the next window is in the session.
    fn place(&self) -> Result<String, StateError> {
        Ok(self.state().read(state::CURSOR)?.map_or_else(
            || "the window after no cursor".to_owned(),
            |after| format!("the window after {after}"),
        ))
    }

    /// The indexes of a session's transcripts, up to date, the oldest first.
    pub fn read_indexes(&self, session: &Id) -> Result<Vec<Index>, WakeError> {
        let options = self.shared.options;
        let session = options.records.find(session)?;
        let listing = options.projects.list()?;

        let indexes: Result<Vec<Index>, Unreadable> = session
            .transcripts(&listing)?
            .iter()
            .map(|transcript| options.cache.open(transcript))
            .collect();

        Ok(indexes?)
    }

    /// Adds records to the store. What goes wrong beside that is only logged.
    fn append(&self, records: &[Record]) -> Result<(), WakeError> {
        // Nothing is written for a subject that was removed.
        self.locked.check()?;

        if !records.is_empty() {
            let Appended { problems, .. } = self.shared.options.store.append(records)?;

            for problem in problems {
                log::warn!("{}: {}", self.state().subject(), describe(&problem));
            }
        }

        Ok(())
    }

    /// Takes in that everything up to `end` of this session is read or passed over, for this reason.
    /// If the subject is another session by now, the cursor is for that one, and stays as it is.
    pub fn move_cursor(&self, session: &Id, end: &str, reason: &str) -> Result<(), WakeError> {
        let cursor = self.state().read(state::CURSOR)?;

        if cursor.as_deref() != Some(end) && self.session()? == *session {
            let mut json = Builder::default();
            json.text("time", &Moment::now().to_string());
            json.add(
                "from",
                &cursor.as_deref().map_or_else(Json::null, Json::text),
            );
            json.text("to", end);
            json.text("reason", reason);

            // First, so that no move is missing from it.
            self.note(state::MOVES, &json.finish());
            self.locked.write(state::CURSOR, end)?;
        }

        Ok(())
    }

    /// Adds a line to a file that's only for people to read. If that fails, it's only logged.
    fn note(&self, name: &str, line: &Json) {
        if let Err(error) = self.locked.add_line(name, line.as_str()) {
            log::error!("{}: {}", self.state().subject(), describe(&error));
        }
    }

    /// Goes on after the window of this session that a call was on, for this reason.
    fn leave_window(&self, session: Option<&Id>, reason: &str) -> Result<(), WakeError> {
        if let Some(session) = session
            && let Some(end) = self.state().read(state::CALLING)?
        {
            self.move_cursor(session, &end, reason)?;
        }

        Ok(self.locked.remove(state::CALLING)?)
    }

    /// Leaves the subject to a person after a call on this session, for a reason that has nothing of a
    /// window's text. Once they remove the file that says so, it goes on after the window, or where it
    /// is if the call was on no session that's known.
    fn halt(&self, session: Option<&Id>, reason: &str) {
        let subject = self.state().subject();

        // A person can have paused the subject meanwhile, and that has to be known once
        // it's resumed.
        let earlier = self.state().stop().ok().flatten().unwrap_or_default();
        let earlier: Vec<&str> = earlier.split_whitespace().collect();
        let before = if earlier.is_empty() {
            String::new()
        } else {
            format!("; before that: {}", earlier.join(" "))
        };
        let stop = format!("{} {reason}{before}", Moment::now());

        let halted = self
            .locked
            .write(state::STOPPED, &stop)
            .map_err(WakeError::from)
            .and_then(|()| self.leave_window(session, reason))
            .and_then(|()| Ok(self.clear_error()?));

        log::error!(
            "{subject}: stopped: {reason}; {}",
            self.state().how_to_resume(&stop)
        );

        if let Err(error) = halted {
            // It's stopped again the next time that it's looked at, as it still says that a call is
            // being made.
            log::error!(
                "{subject}: can't note that it's stopped: {}",
                describe(&error)
            );
        }
    }

    /// Brings the session's mark in the store up to date with its transcripts and with a call on it
    /// that was stopped, if one was. Tells of new stops, unless there's a `turn` to make a call: that
    /// can take a while, and what was read may not be so any more then. If there's anything new, it
    /// gives the turn back first, and returns `None`.
    fn update_mark<'a>(
        &self,
        audience: &Text,
        session: &Id,
        history: &History<'_>,
        call: Option<&Evidence>,
        turn: Option<Turn<'a>>,
    ) -> Result<Option<Turn<'a>>, WakeError> {
        let (subject, shared) = (self.state().subject(), self.shared);
        let setting = holding::setting(&shared.options.environment);
        let mut recorder = Recorder::new(
            &shared.options.store,
            &shared.options.listeners,
            subject,
            session,
            audience,
            &setting,
        );

        let recorded = recorder.record(history, call);
        let is_new = recorded
            .as_ref()
            .is_ok_and(|recorded| recorded.cursor.is_some());
        let turn = turn.filter(|_| !is_new);

        // What was due before is told of whatever came of that.
        if turn.is_none() {
            match recorder.deliver(&|| shared.shutdown.is_over()) {
                Ok(problems) => {
                    for problem in problems {
                        log::error!("{subject}: {}", describe(&problem));
                    }
                }
                Err(error) => log::error!("{subject}: {}", describe(&error)),
            }
        }

        let recorded = recorded?;
        let doubt = recorded.doubt.map(|doubt| describe(&doubt));
        shared.note_doubt(subject, doubt.as_deref());

        for problem in recorded.problems {
            log::error!("{subject}: {}", describe(&problem));
        }

        Ok(turn)
    }

    /// Marks a session for a call on it that was stopped. That counts even if its transcripts can't be
    /// read, and if the subject was removed, as the session is still there.
    fn mark_stopped(
        &self,
        audience: &Text,
        session: &Id,
        stop: &Evidence,
    ) -> Result<(), WakeError> {
        let indexes = self.read_indexes(session).unwrap_or_default();
        self.update_mark(audience, session, &History::of(&indexes), Some(stop), None)?;

        Ok(())
    }

    /// What the model is told. Nothing of the subject's records is in it that was read from a
    /// session while that was held, or that could have been.
    fn prompt(&self, asked: &Asked<'_>) -> Result<String, WakeError> {
        let (subject, options) = (self.state().subject(), self.shared.options);
        let held = HeldSessions::of(asked.logs, asked.holding, &options.records)?;
        let view = View::new(subject.clone(), &asked.logs.log(subject), &held)?;
        let doubt = view.doubt.as_ref().map(ToString::to_string);

        self.shared.note_lack(subject, doubt.as_deref());

        let topics = Snapshot::new(&view, None).map_or_else(Vec::new, |snapshot| snapshot.topics);

        Ok(prompt::prompt(
            subject,
            &asked.config.audiences,
            &topics,
            asked.window,
        ))
    }

    /// What's kept of what came of a call, until the next step carries it out.
    fn note_outcome(&self, asked: &Asked<'_>, called: Called) -> Json {
        let outcome = Outcome {
            session: asked.session.clone(),
            audience: asked.config.main_audience().clone(),
            is_backfill: asked.window.is_backfill(),
            called,
        };

        outcome.to_json(self.state().subject())
    }

    /// Waits before it's tried again to keep or mark what came of a call, which is
    /// nowhere else yet. Only the end of the whole program is a reason not to, and not
    /// that a person paused the subject or took it out.
    fn wait_to_retry(&self, problems: &[&dyn Error]) {
        for problem in problems {
            log::error!("{}: {}", self.state().subject(), describe(*problem));
        }

        self.shared.shutdown.sleep(self.shared.options.retry_delay);
    }

    /// Keeps what the model said.
    fn keep_answer(&self, asked: &Asked<'_>, called: Called) -> Result<(), StateError> {
        let outcome = self.note_outcome(asked, called);

        loop {
            match self.locked.write(state::OUTCOME, outcome.as_str()) {
                Err(error @ StateError::Io { .. }) if !self.shared.shutdown.is_asked() => {
                    self.wait_to_retry(&[&error]);
                }
                kept => break kept,
            }
        }
    }

    /// Keeps that the call was stopped, or else marks the session at once. It fails
    /// unless it was kept, so that nothing goes on as if it had been.
    fn keep_stop(&self, asked: &Asked<'_>, stop: &Evidence) -> Result<(), WakeError> {
        let outcome = self.note_outcome(asked, Called::Stopped(Box::new(stop.clone())));
        let audience = asked.config.main_audience();

        loop {
            let Err(unkept) = self.locked.write(state::OUTCOME, outcome.as_str()) else {
                break Ok(());
            };

            match self.mark_stopped(audience, asked.session, stop) {
                Err(unmarked) if !self.shared.shutdown.is_asked() => {
                    self.wait_to_retry(&[&unkept, &unmarked]);
                }
                marked => break marked.and(Err(unkept.into())),
            }
        }
    }

    /// Takes in what the model said of a window, after a call that took this long.
    fn take_in(
        &self,
        asked: &Asked<'_>,
        answer: &Answer,
        took: Duration,
    ) -> Result<(), StateError> {
        let (subject, window) = (self.state().subject(), asked.window);
        let note = note(window, answer, took, Moment::now());

        log::info!("{subject}: called the model: {note}");
        self.note(state::USAGE, &note);

        let records = answer.records(&Context {
            subject,
            audiences: &asked.config.audiences,
            session: asked.session,
            window,
            now: Moment::now(),
        });

        let called = match records {
            Ok(records) => Called::Answered(records),

            Err(error) => {
                log::error!("{subject}: skipped {}: {error}", self.place()?);

                Called::Invalid
            }
        };

        self.keep_answer(asked, called)
    }

    /// Has the model summarize a window. Only a call that failed for a reason that passes
    /// is made again. In any other, a stop could be hiding. The turn ends with the call,
    /// as what came of it can take long to keep.
    fn summarize(&self, asked: &Asked<'_>, turn: Turn<'_>) -> Result<Step, WakeError> {
        let shared = self.shared;
        let prompt = self.prompt(asked)?;
        let end = asked.window.turns.cursor.as_ref().map(ToString::to_string);

        self.locked
            .write(state::CALLING, end.as_deref().unwrap_or_default())?;

        let started = clock::now();
        let called = call::call(
            &shared.options.call,
            prompt,
            shared.options.call_timeout,
            || shared.shutdown.is_over(),
        );
        let took = clock::now().saturating_sub(started);

        Ok(match called {
            Ok(answer) => {
                shared.calls.resume();
                drop(turn);
                self.take_in(asked, &answer, took)?;

                Step::More
            }

            Err(CallError::Stopped) => {
                drop(turn);

                // At once, as nothing else says so until the mark is in the store.
                log::error!(
                    "{}: the model's safeguards stopped a call on {}",
                    self.state().subject(),
                    asked.session
                );

                self.keep_stop(asked, &stopped_call(asked.window, Moment::now()))?;

                Step::More
            }

            Err(error @ (CallError::Passing(_) | CallError::Unstarted { .. })) => {
                self.locked.remove(state::CALLING)?;

                // All subjects use the account, but one may have lost its program to a deploy.
                if matches!(error, CallError::Passing(_)) {
                    shared.calls.pause();
                }

                Err(WakeError::Call(error))?
            }

            Err(error) => {
                let reason = format!("the call on {} failed: {}", self.place()?, describe(&error));
                self.halt(Some(asked.session), &reason);

                Step::Woken(Woken::Halted)
            }
        })
    }

    /// Takes in what came of writing or removing a time that only `status` goes by. If that failed,
    /// it's only logged.
    fn go_on_after(&self, done: Result<(), StateError>) {
        if let Err(error) = done {
            log::warn!("{}: {}", self.state().subject(), describe(&error));
        }
    }

    /// Writes down what went wrong, for `status` and people to see.
    pub fn note_error(&self, error: &dyn Error) -> Result<(), StateError> {
        let now = Moment::now().to_string();

        // First, so that there's no error without it. What's there from an earlier row goes.
        let noted = self.state().has(state::ERROR).and_then(|is_failing| {
            if is_failing {
                Ok(())
            } else {
                self.locked.write(state::FAILING_SINCE, &now)
            }
        });
        self.go_on_after(noted);

        self.locked
            .write(state::ERROR, &format!("{now} {}", describe(error)))
    }

    /// Takes in that nothing is wrong any more.
    pub fn clear_error(&self) -> Result<(), StateError> {
        self.locked.remove(state::ERROR)?;
        self.go_on_after(self.locked.remove(state::FAILING_SINCE));

        Ok(())
    }

    /// The end of a window whose records are in the store, but whose cursor wasn't saved, as after a
    /// crash of an earlier version.
    fn find_resumed(&self, session: &Id) -> Result<Option<String>, WakeError> {
        let latest = self
            .shared
            .options
            .store
            .latest_of_window(self.state().subject())?;

        let cursor = self.state().read(state::CURSOR)?;
        let is_cursor = |text: Option<&Text>| text.map(Text::as_str) == cursor.as_deref();
        let name = scan::name(session);

        Ok(latest
            .and_then(|record| record.source)
            .filter(|source| {
                source
                    .session
                    .as_ref()
                    .is_none_or(|session| *session == name)
            })
            .filter(|source| is_cursor(source.after.as_ref()) && !is_cursor(source.end.as_ref()))
            .and_then(|source| source.end)
            .map(|end| end.as_str().to_owned()))
    }

    /// Whether a turn has ended since the last message that was read.
    fn has_unread_turn(&self, session: &Id) -> Result<bool, WakeError> {
        let indexes = self.read_indexes(session)?;
        let times = History::of(&indexes).times(self.cursor()?.as_ref());

        Ok(times.oldest_unread.is_some())
    }

    /// What follows once all that was to be read of this session is, by its history then.
    fn finish(&self, session: &Id, history: &History<'_>) -> Result<Step, WakeError> {
        // The subject can have moved to another session meanwhile, or a turn can have ended.
        Ok(
            if self.session()? != *session || self.has_unread_turn(session)? {
                Step::More
            } else {
                Step::Woken(Woken::Done(Seen {
                    stops: history.stops().stops.len(),
                }))
            },
        )
    }

    /// Takes in that there's nothing to read up to `end`, for this reason, and tells what follows.
    fn pass_over(
        &self,
        session: &Id,
        history: &History<'_>,
        end: Option<&MessageId>,
        reason: &str,
    ) -> Result<Step, WakeError> {
        if let Some(end) = end {
            self.move_cursor(session, &end.to_string(), reason)?;
        }

        self.finish(session, history)
    }

    /// Has the model summarize a window that may be read, if there's anything in it. Without a `turn`,
    /// no call is made.
    fn handle_window(
        &self,
        asked: &Asked<'_>,
        history: &History<'_>,
        turn: Option<Turn<'_>>,
    ) -> Result<Step, WakeError> {
        let turns = &asked.window.turns;
        let last = history.all().last().map(|last| last.id.clone());

        Ok(if !turns.texts.is_empty() {
            match turn {
                Some(turn) => self.summarize(asked, turn)?,
                None => Step::NeedsTurn,
            }
        } else if turns.more {
            if let Some(end) = &turns.cursor {
                self.move_cursor(asked.session, &end.to_string(), "nothing to read")?;
            }

            Step::More
        } else if turns.cursor == asked.window.after {
            // What's left is from before a person cleared the session, and is never read.
            self.pass_over(asked.session, history, last.as_ref(), "from before a clear")?
        } else {
            self.pass_over(
                asked.session,
                history,
                turns.cursor.as_ref(),
                "nothing to read",
            )?
        })
    }

    /// Reads what follows the cursor, if the session may be read.
    fn read_after(
        &self,
        cursor: Option<&MessageId>,
        config: &Config,
        session: &Id,
        history: &History<'_>,
        turn: Option<Turn<'_>>,
    ) -> Result<Step, WakeError> {
        let (state, options) = (self.state(), self.shared.options);

        // Read after the transcripts, so that they have every clear of a stop that's in them.
        let logs = options.store.all_logs()?;
        let holding = Holding::in_store(&holding::setting(&options.environment), &logs);
        logs.log(state.subject()).whole()?;

        Ok(
            match readable::readable(Some(&logs), &holding, session, history)? {
                Readable::Nothing(_) => {
                    // It may be held only as there's no telling since when sessions are. Nothing may be
                    // passed over then.
                    if let Some(doubt) = holding.doubt() {
                        Err(WakeError::Holding(describe(doubt)))?;
                    }

                    let end = history.all().last().map(|last| last.id.clone());

                    self.pass_over(session, history, end.as_ref(), "a hold")?
                }

                Readable::Free(permit) => {
                    let window = window::next(permit, cursor, options.max_chars)?;

                    if window.is_recent
                        && let Some(first) = window.turns.stamps.first()
                        && !state.has(state::START)?
                    {
                        self.locked.write(state::START, &first.time)?;
                    }

                    let asked = Asked {
                        config,
                        session,
                        logs: &logs,
                        holding: &holding,
                        window: &window,
                    };

                    self.handle_window(&asked, history, turn)?
                }
            },
        )
    }

    /// Brings the session's mark up to date, and goes on reading it.
    fn read_on(&self, turn: Option<Turn<'_>>) -> Result<Step, WakeError> {
        // Nothing is written for a subject that was removed.
        self.locked.check()?;

        // The cursor comes first, as another session gets its own only after it's there.
        let (config, cursor) = (self.config(), self.cursor()?);
        let session = self.session()?;
        let indexes = self.read_indexes(&session)?;
        let history = History::of(&indexes);

        // Before anything else, as a call can take long, or stop the subject.
        let had_turn = turn.is_some();
        let turn = self.update_mark(&audience(&config), &session, &history, None, turn)?;
        let config = config?;

        Ok(if had_turn && turn.is_none() {
            // What was read is too old by now to make a call by it.
            Step::More
        } else {
            self.read_after(cursor.as_ref(), &config, &session, &history, turn)?
        })
    }

    /// What came of the last call, if that has yet to be carried out. If it can't be read, it could
    /// have been a stop.
    fn outcome(&self) -> Result<Option<Outcome>, WakeError> {
        let unknown = || {
            let text = |text: &str| Text::parse(text).unwrap_or_else(Text::unknown);

            // A stop is known by its message, and where the window ends tells it from others.
            let end = self.state().read(state::CALLING).ok().flatten();

            let stop = Evidence {
                message: text(&end.unwrap_or_default()),
                time: text(&Moment::now().to_string()),
                transcript: Text::unknown(),
                kind: Slug::CALL,
                extra: Extra::default(),
            };

            Ok::<_, WakeError>(Outcome {
                session: self.session()?,
                audience: audience(&self.config()),
                is_backfill: false,
                called: Called::Stopped(Box::new(stop)),
            })
        };

        // As bytes, since it can be cut off anywhere.
        Place::new(&self.state().path(state::OUTCOME))
            .read()?
            .map(|json: Vec<u8>| Outcome::parse(&json).map_or_else(unknown, Ok))
            .transpose()
    }

    /// Whether the store has the records of a window already, of which these are all.
    fn is_stored(&self, records: &[Record]) -> Result<bool, WakeError> {
        let store = &self.shared.options.store;
        let latest = store.latest_of_window(self.state().subject())?;
        let source = |record: &Record| {
            let source = record.source.as_ref()?;

            Some((
                source.session.clone(),
                source.after.clone(),
                source.end.clone(),
            ))
        };

        Ok(latest.is_some_and(|latest| {
            records
                .first()
                .is_some_and(|record| source(record) == source(&latest))
        }))
    }

    /// Marks the session for a call that the model's safeguards stopped, and leaves the subject to a
    /// person.
    fn carry_out_stop(&self, outcome: &Outcome, stop: &Evidence) -> Result<Step, WakeError> {
        let Outcome {
            session, audience, ..
        } = outcome;

        self.mark_stopped(audience, session, stop)?;

        let place = self.place()?;
        self.locked.remove(state::OUTCOME)?;
        self.halt(
            Some(session),
            &format!("the model's safeguards stopped the call on {place}"),
        );

        Ok(Step::Woken(Woken::Halted))
    }

    /// Stores the records of an answer, unless they're there already, and goes on after the window.
    fn carry_out_answer(
        &self,
        outcome: &Outcome,
        records: &[Record],
        reason: &str,
    ) -> Result<Step, WakeError> {
        let Outcome {
            session, audience, ..
        } = outcome;

        let indexes = match self.read_indexes(session) {
            // It can have been deleted since, and this would be tried for good then.
            Err(WakeError::Session(SessionError::NoRecord { .. })) => Vec::new(),
            indexes => indexes?,
        };
        let history = History::of(&indexes);

        // Nothing is written for a subject that was removed.
        self.locked.check()?;

        // The session can have been stopped during the call, and then the mark has to be there
        // before the records are.
        self.update_mark(audience, session, &history, None, None)?;

        if !self.is_stored(records)? {
            self.append(records)?;
        }

        self.leave_window(Some(session), reason)?;
        self.locked.remove(state::OUTCOME)?;

        // Already now, as the next failure isn't in a row with an earlier one.
        self.clear_error()?;

        if outcome.is_backfill {
            Ok(Step::More)
        } else {
            self.finish(session, &history)
        }
    }

    /// Carries out what came of a call. Until that's done, it's done again after a crash, or if the
    /// store can't be added to.
    fn carry_out(&self, outcome: &Outcome) -> Result<Step, WakeError> {
        match &outcome.called {
            Called::Answered(records) => self.carry_out_answer(outcome, records, "a call"),
            Called::Invalid => self.carry_out_answer(outcome, &[], "an answer that isn't valid"),
            Called::Stopped(stop) => self.carry_out_stop(outcome, stop),
        }
    }

    /// Whether a call that was cut off was on another session than this one, as the subject can have
    /// moved since. If there's no telling, it counts as this one's, so that no call is made twice.
    fn is_cut_off_elsewhere(&self, session: &Id) -> Result<bool, WakeError> {
        let end = self.state().read(state::CALLING)?;
        let end = end.as_deref().map(MessageId::of);

        // Also what a rewind has undone.
        let has = |index: &Index| {
            let mut messages = index.contents().messages.iter();

            messages.any(|message| message.id == end)
        };

        Ok(end.is_some()
            && self
                .read_indexes(session)
                .is_ok_and(|indexes| !indexes.iter().any(has)))
    }

    /// Does what's next for the subject. Without a `turn`, no call is made.
    fn step(&self, turn: Option<Turn<'_>>) -> Result<Step, WakeError> {
        self.locked.check()?;

        let state = self.state();

        // First of all, and by nothing that isn't needed for it, as it could be a stop.
        Ok(if let Some(outcome) = self.outcome()? {
            drop(turn);

            self.carry_out(&outcome)?
        } else if state.has(state::STOPPED)? {
            // A person has stopped the subject meanwhile.
            Step::Woken(Woken::Halted)
        } else if state.has(state::CALLING)? {
            let session = self.session()?;
            let is_elsewhere = self.is_cut_off_elsewhere(&session)?;
            self.halt(
                (!is_elsewhere).then_some(&session),
                "a call was cut off before it finished",
            );

            Step::Woken(Woken::Halted)
        } else if let Some(end) = self.find_resumed(&self.session()?)? {
            log::info!(
                "{}: goes on after a window that's in the store already",
                state.subject()
            );
            self.move_cursor(&self.session()?, &end, "records that were in the store")?;

            Step::More
        } else if state.has(state::CONFIG)? {
            self.read_on(turn)?
        } else {
            // The subject was taken out, and was only driven for what came of a call.
            Step::Woken(Woken::Ended)
        })
    }

    /// Carries out what came of a call that was still running as this was asked to end. If that fails,
    /// it's done the next time that the subject is driven.
    fn carry_out_last(&self) {
        let carried_out = self
            .outcome()
            .and_then(|outcome| outcome.map(|outcome| self.carry_out(&outcome)).transpose());

        if let Err(error) = carried_out {
            log::error!("{}: {}", self.state().subject(), describe(&error));
        }
    }

    /// Reads and summarizes what's new, until there's nothing more.
    pub fn wake(&self) -> Result<Woken, WakeError> {
        let mut turn = None;

        loop {
            if (self.is_over)() {
                self.carry_out_last();

                break Ok(Woken::Ended);
            }

            match self.step(turn.take())? {
                Step::More => {}
                Step::NeedsTurn => {
                    // The next step sees that it's paused.
                    let is_over =
                        || (self.is_over)() || self.state().is_stopped().unwrap_or_default();

                    turn = self.shared.calls.wait_for_turn(is_over);
                }
                Step::Woken(woken) => break Ok(woken),
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    use crate::command_line::CommandLine;
    use crate::drive::testing;
    use crate::drive::testing::World;
    use crate::notice::Listeners;
    use crate::testing::last_reply;
    use crate::testing::prompt;
    use crate::testing::stopped_reply;

    /// Answers a call with no records.
    const NOTHING: &str = r#"echo '{"records": []}'"#;

    /// Two turns, the second of which is new.
    fn turns() -> Vec<String> {
        vec![
            prompt("m1", 1),
            last_reply("m2", 1),
            prompt("m3", 2),
            last_reply("m4", 2),
        ]
    }

    /// The same, and then `more`.
    fn turns_and(more: &[String]) -> Vec<String> {
        [&turns(), more].concat()
    }

    /// Answers a call with a record on what was said up to noon on the second, with these fields
    /// beside the usual ones.
    fn answer(more: &str) -> String {
        format!(
            concat!(
                r#"echo '{{"records": [{{"type": "summary", "topic": "notes", "title": "Notes""#,
                r#", "text": "All is well.", "audience": "team", "last": "2026-12-02T12:00:00Z""#,
                r#"{}}}], "usage": {{"input": 7}}}}'"#
            ),
            more
        )
    }

    /// A world where all but the last turn has been read.
    fn world(lines: &[String], answer: &str) -> World {
        let world = World::new(lines, answer);
        world.write(state::CURSOR, "m2");

        world
    }

    fn is_done(woken: &Result<Woken, WakeError>) -> bool {
        matches!(woken, Ok(Woken::Done(_)))
    }

    #[test]
    fn wake_stores_what_the_model_says_of_whats_new() {
        let world = world(&turns(), &answer(""));

        assert!(is_done(&world.wake()));

        let stored = world.stored();
        let source = stored[0].source.as_ref().unwrap();
        let text = |text: &Option<Text>| text.as_ref().map(|text| text.as_str().to_owned());

        assert_eq!(world.prompts().len(), 1);
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].text.as_str(), "All is well.");
        assert_eq!(text(&source.after).as_deref(), Some("m2"));
        assert_eq!(text(&source.end).as_deref(), Some("m4"));
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m4"));
        assert!(!world.has(state::CALLING));

        let usage = world.read(state::USAGE).unwrap();

        assert!(usage.contains(r#""input":7"#), "{usage}");

        // There's nothing new then.
        assert!(is_done(&world.wake()));
        assert_eq!(world.prompts().len(), 1);
    }

    #[test]
    fn wake_goes_through_all_of_it_a_window_at_a_time() {
        let mut world = world(&turns_and(&[prompt("m5", 3), last_reply("m6", 3)]), NOTHING);
        world.options.max_chars = 40;

        assert!(is_done(&world.wake()));

        let usage = world.read(state::USAGE).unwrap();

        assert_eq!(world.prompts().len(), 2, "{usage}");
        assert_eq!(usage.lines().count(), 2, "{usage}");
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m6"));
    }

    #[test]
    fn wake_starts_with_the_recent_past() {
        let world = World::new(&turns(), NOTHING);

        assert!(is_done(&world.wake()));
        assert_eq!(world.prompts().len(), 1);
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m4"));
        assert_eq!(
            world.read(state::START).as_deref(),
            Some("2026-12-01T12:00:00Z")
        );
    }

    #[test]
    fn wake_goes_on_with_what_was_said_during_the_call() {
        let world = world(&turns(), &format!("sleep 0.3; {NOTHING}"));
        let more = turns_and(&[prompt("m5", 3), last_reply("m6", 3)]);
        let woken = world.wake_while(|| world.write_session("t1", &more));

        assert!(is_done(&woken));
        assert_eq!(world.prompts().len(), 2);
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m6"));
    }

    #[test]
    fn wake_sends_nothing_of_a_held_session() {
        let mut world = world(&turns_and(&[stopped_reply("m5", 3)]), NOTHING);
        world.options.environment.variable = testing::held;

        for _ in 0..2 {
            assert!(is_done(&world.wake()));
        }

        assert_eq!(world.prompts(), [""; 0]);
        assert_eq!(world.marked(), [["reply"]]);
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m5"));
    }

    #[test]
    fn wake_marks_a_stop_also_if_no_session_is_held() {
        let world = world(&turns_and(&[stopped_reply("m5", 3)]), NOTHING);

        assert!(is_done(&world.wake()));
        assert_eq!(world.prompts().len(), 1);
        assert_eq!(world.marked(), [["reply"]]);
    }

    #[test]
    fn wake_marks_a_stop_before_it_makes_a_call() {
        let world = world(&turns_and(&[stopped_reply("m5", 3)]), "exit 1");

        assert!(matches!(world.wake(), Ok(Woken::Halted)));
        assert_eq!(world.prompts().len(), 1);
        assert_eq!(world.marked(), [["reply"]]);
    }

    #[test]
    fn wake_tells_of_an_earlier_stop_though_nothing_can_be_recorded() {
        let mut world = world(&turns_and(&[stopped_reply("m5", 3)]), NOTHING);
        let told = world.path("told");
        let tell = |command: &str| {
            let command = CommandLine::parse(command).unwrap();

            Listeners::new(Some(command), None)
        };

        world.options.listeners = tell("false");

        assert!(is_done(&world.wake()));

        world.options.listeners = tell(&format!("sh -c 'cat > {}'", told.display()));
        world.write_session(
            "t1",
            &turns_and(&[stopped_reply("m5", 3), stopped_reply("m6", 3)]),
        );
        crate::testing::write(&world.options.store.directory().join("HEAD.lock"), "");

        assert!(matches!(world.wake(), Err(WakeError::Record(_))));
        assert!(told.exists());
        assert_eq!(world.marked(), [["reply"]]);
    }

    #[test]
    fn wake_ends_between_windows_if_a_person_stops_the_subject() {
        let mut world = world(
            &turns_and(&[prompt("m5", 3), last_reply("m6", 3)]),
            &format!("sleep 0.3; {NOTHING}"),
        );
        world.options.max_chars = 40;

        let woken = world.wake_while(|| world.write(state::STOPPED, "by a person"));

        assert!(matches!(woken, Ok(Woken::Halted)));
        assert_eq!(world.prompts().len(), 1);
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m3"));
        assert_eq!(world.read(state::STOPPED).as_deref(), Some("by a person"));
    }

    #[test]
    fn wake_sends_nothing_if_another_subjects_log_could_hold_the_session() {
        let world = world(&turns(), NOTHING);

        // A mark that was cut off before it says on which session it is.
        world.commit_log("beta", r#"{"type":"contaminated","subject":"beta","#);

        assert!(matches!(world.wake(), Err(WakeError::Untold(_))));
        assert_eq!(world.prompts(), [""; 0]);
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m2"));
    }

    #[test]
    fn wake_passes_over_nothing_while_it_cant_tell_whats_held() {
        let mut world = world(&turns_and(&[stopped_reply("m5", 3)]), NOTHING);
        world.options.environment.variable = testing::unclear;

        assert!(world.wake().is_err());
        assert_eq!(world.prompts(), [""; 0]);
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m2"));
    }

    #[test]
    fn wake_never_makes_a_failed_call_again() {
        for (failure, reason) in [
            ("echo Secret; exit 1", "failed: the call exited 1"),
            ("echo Secret", "failed: the call printed no answer"),
            (
                "echo Secret; exit 77",
                "the model's safeguards stopped the call",
            ),
        ] {
            let world = world(&turns(), failure);

            assert!(matches!(world.wake(), Ok(Woken::Halted)), "{failure}");

            let stopped = world.read(state::STOPPED);

            assert!(world.is_stopped_for(reason), "{stopped:?}");
            assert!(!world.is_stopped_for("Secret"), "{stopped:?}");
            assert!(!world.has(state::CALLING));

            // Once a person lets it go on, it goes on after that.
            world.remove(state::STOPPED);

            assert!(is_done(&world.wake()), "{failure}");
            assert_eq!(world.prompts().len(), 1, "{failure}");
            assert_eq!(world.read(state::CURSOR).as_deref(), Some("m4"));
        }
    }

    #[test]
    fn wake_holds_the_session_of_a_stopped_call() {
        let mut world = world(&turns(), "exit 77");
        world.options.environment.variable = testing::held;

        assert!(matches!(world.wake(), Ok(Woken::Halted)));
        assert_eq!(world.marked(), [["call"]]);

        world.remove(state::STOPPED);
        world.write_session("t1", &turns_and(&[prompt("m5", 3), last_reply("m6", 3)]));

        assert!(is_done(&world.wake()));
        assert_eq!(world.prompts().len(), 1);
    }

    /// Keeps anything from being added to the world's store, for as long as it's there.
    struct Full(std::path::PathBuf);

    impl Full {
        fn new(world: &World) -> Self {
            let lock = world.options.store.directory().join("HEAD.lock");
            crate::testing::write(&lock, "");

            Self(lock)
        }
    }

    impl Drop for Full {
        fn drop(&mut self) {
            std::fs::remove_file(&self.0).unwrap();
        }
    }

    #[test]
    fn wake_marks_a_stopped_call_once_it_can() {
        let world = world(&turns(), "exit 77");
        let full = Full::new(&world);

        for _ in 0..2 {
            assert!(matches!(world.wake(), Err(WakeError::Record(_))));
            assert!(!world.has(state::STOPPED));
        }

        // Nor is it lost if `drive` ends meanwhile.
        world.shutdown.ask();

        assert!(matches!(world.wake(), Ok(Woken::Ended)));
        drop(full);
        assert!(matches!(world.wake(), Ok(Woken::Ended)));

        assert!(world.is_stopped_for("safeguards stopped the call on the window after m2"));
        assert_eq!(world.marked(), [["call"]]);
        assert_eq!(world.prompts().len(), 1);
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m4"));
        assert!(!world.has(state::OUTCOME) && !world.has(state::CALLING));
    }

    /// Breaks the settings, or removes them.
    const SPOILS: [fn(&World); 2] = [
        |world| world.write(state::CONFIG, "audience: none"),
        |world| world.remove(state::CONFIG),
    ];

    #[test]
    fn wake_marks_a_stopped_call_though_the_settings_are_gone() {
        for spoil in SPOILS {
            let world = world(&turns(), "sleep 0.5; exit 77");

            let woken = world.wake_while(|| spoil(&world));

            assert!(matches!(woken, Ok(Woken::Halted)), "{woken:?}");
            assert_eq!(world.marked(), [["call"]]);
            assert_eq!(world.stored()[0].audience.as_str(), "team");
        }
    }

    #[test]
    fn wake_stores_an_answer_though_the_settings_are_gone() {
        for spoil in SPOILS {
            let world = world(&turns(), &format!("sleep 0.5; {}", answer("")));

            let _ = world.wake_while(|| spoil(&world));

            assert_eq!(world.stored().len(), 1);
            assert_eq!(world.read(state::CURSOR).as_deref(), Some("m4"));
        }
    }

    #[test]
    fn wake_marks_a_stopped_call_though_it_cant_be_kept() {
        // The directory is removed, or another one is in the place of the file while it ends.
        let spoils: [fn(&World); 2] = [
            |world| std::fs::rename(world.options.states.join("alpha"), world.path("old")).unwrap(),
            |world| {
                std::fs::create_dir(world.state().path(state::OUTCOME)).unwrap();
                world.shutdown.ask();
            },
        ];

        for spoil in spoils {
            let world = world(&turns(), "sleep 0.5; exit 77");

            let woken = world.wake_while(|| spoil(&world));

            assert!(matches!(woken, Err(WakeError::State(_))), "{woken:?}");
            assert_eq!(world.marked(), [["call"]]);
        }
    }

    #[test]
    fn step_marks_a_stop_at_once_while_only_the_directory_cant_be_written_to() {
        for is_paused in [false, true] {
            let world = world(&turns(), "sleep 0.5; exit 77");

            // Another directory is in the place of the file, for good.
            let woken = world.wake_while(|| {
                std::fs::create_dir(world.state().path(state::OUTCOME)).unwrap();

                if is_paused {
                    world.state().pause(None).unwrap();
                }
            });

            assert!(matches!(woken, Err(WakeError::State(_))), "{woken:?}");
            assert_eq!(world.marked(), [["call"]]);

            // So that the window isn't sent again.
            assert!(world.has(state::CALLING));
        }
    }

    #[test]
    fn step_gives_its_turn_back_while_what_came_of_the_call_cant_be_kept() {
        for call in ["exit 77".to_owned(), answer("")] {
            let world = world(&turns(), &format!("sleep 0.5; {call}"));
            let full = Full::new(&world);
            let outcome = world.state().path(state::OUTCOME);

            world.with(|driven| {
                let calls = &driven.shared.calls;
                let turn = calls.wait_for_turn(|| false);

                std::thread::scope(|scope| {
                    let stepped = scope.spawn(|| driven.step(turn));

                    while world.prompts().is_empty() {
                        std::thread::sleep(Duration::from_millis(5));
                    }

                    std::fs::create_dir(&outcome).unwrap();

                    // It's tried again until the program ends.
                    let started = clock::now();
                    let is_over = || clock::now() - started > Duration::from_secs(20);
                    let has_turn = calls.wait_for_turn(is_over).is_some();
                    world.shutdown.ask();

                    assert!(has_turn && stepped.join().is_ok());
                });
            });

            drop(full);
        }
    }

    #[test]
    fn wake_marks_a_stopped_call_though_the_cursor_cant_be_read() {
        let world = world(&turns(), "sleep 0.5; exit 77");
        let cursor = world.state().path(state::CURSOR);

        let woken = world.wake_while(|| std::fs::write(&cursor, b"\xff\xfe").unwrap());

        assert!(matches!(woken, Err(WakeError::State(_))), "{woken:?}");
        assert_eq!(world.marked(), [["call"]]);

        world.write(state::CURSOR, "m2");

        assert!(matches!(world.wake(), Ok(Woken::Halted)));
        assert_eq!(world.marked(), [["call"]]);
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m4"));
    }

    #[test]
    fn wake_marks_the_session_if_it_cant_tell_what_came_of_a_call() {
        let cut_off: [&[u8]; 4] = [
            b"",
            b"\n",
            br#"{"session":"local_1","rec"#,
            b"{\"session\":\"\xc3",
        ];

        for json in cut_off {
            for is_spoilt in [false, true] {
                let before = Moment::now().to_string();
                let world = world(&turns(), NOTHING);
                world.write(state::CALLING, "m4");
                std::fs::write(world.state().path(state::OUTCOME), json).unwrap();

                if is_spoilt {
                    world.remove(state::CONFIG);
                    crate::testing::write(
                        &world.path("states/driver.yaml"),
                        "audience: {everybody: All}",
                    );
                }

                assert!(matches!(world.wake(), Ok(Woken::Halted)), "{json:?}");
                assert_eq!(world.marked(), [["call"]], "{json:?}");
                assert_eq!(world.prompts(), [""; 0]);

                // So that it's told from others, and holds nothing from long before.
                let stop = match &world.stored()[0].kind {
                    crate::record::Kind::Contaminated(mark) => mark.evidence[0].clone(),
                    other => panic!("{other:?}"),
                };

                assert_eq!(stop.message.as_str(), "m4");
                assert!(crate::time::parse(stop.time.as_str()).is_some());

                // Whoever the records of all subjects are for, this one doesn't say so.
                let audience = if is_spoilt { "unknown" } else { "team" };

                assert_eq!(world.stored()[0].audience.as_str(), audience);
                assert!(*stop.time.as_str() >= *before);
            }
        }
    }

    /// Has the subject be the session `local_2`, whose turns have `n1` to `n4`.
    fn move_on(world: &World) {
        let lines = [
            prompt("n1", 1),
            last_reply("n2", 1),
            prompt("n3", 2),
            last_reply("n4", 2),
        ];

        crate::testing::write(
            &world.path("projects/p/t2.jsonl"),
            &(lines.join("\n") + "\n"),
        );
        crate::testing::write(
            &world.path("records/a/b/local_2.json"),
            r#"{"sessionId": "local_2", "cliSessionId": "t2"}"#,
        );
        world.write(state::SESSION, "local_2");
    }

    #[test]
    fn wake_goes_on_in_another_session_that_its_moved_to_during_a_call() {
        let answer = format!("sleep 0.5; {}", answer(""));

        // Without a cursor of its own, all of it is new. And with one, only what follows.
        for (cursor, turns_read) in [(None, 2), (Some("n2"), 1)] {
            let world = world(&turns(), &answer);

            let woken = world.wake_while(|| {
                move_on(&world);

                if let Some(cursor) = cursor {
                    world.write(state::CURSOR, cursor);
                }
            });

            assert!(is_done(&woken), "{woken:?}");
            assert_eq!(world.read(state::CURSOR).as_deref(), Some("n4"));
            assert_eq!(world.stored().len(), 2);

            // The last session's window is no reason to move it.
            assert_eq!(world.read(state::MOVES).unwrap().lines().count(), 1);

            let prompts = world.prompts();

            assert_eq!(prompts.len(), 2);
            assert_eq!(prompts[1].matches("Ship it.").count(), turns_read);
        }
    }

    #[test]
    fn wake_marks_a_stopped_call_though_the_sessions_record_is_gone() {
        let world = world(&turns(), "sleep 0.5; exit 77");
        let record = world.path("records/a/b/local_1.json");

        let woken = world.wake_while(|| std::fs::remove_file(&record).unwrap());

        assert!(matches!(woken, Ok(Woken::Halted)), "{woken:?}");
        assert_eq!(world.marked(), [["call"]]);
    }

    #[test]
    fn wake_reads_all_there_is_of_a_long_turn_that_goes_on() {
        let mut world = world(&turns_and(&[prompt("m5", 3), prompt("m6", 3)]), NOTHING);
        world.options.max_chars = 40;

        assert!(is_done(&world.wake()));
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m6"));
        assert_eq!(world.prompts().len(), 3);
    }

    #[test]
    fn wake_stores_no_answer_while_it_cant_look_for_a_stop() {
        let world = world(&turns(), &format!("sleep 0.5; {}", answer("")));
        let record = world.path("records/a/b/local_1.json");
        let good = std::fs::read_to_string(&record).unwrap();

        let woken = world.wake_while(|| {
            crate::testing::write(&record, "{");
        });

        assert!(matches!(woken, Err(WakeError::Session(_))), "{woken:?}");
        assert_eq!(world.stored().len(), 0);

        crate::testing::write(&record, &good);

        assert!(is_done(&world.wake()));
        assert_eq!((world.stored().len(), world.prompts().len()), (1, 1));
    }

    #[test]
    fn wake_stores_an_answer_though_the_sessions_record_is_gone() {
        let world = world(&turns(), &format!("sleep 0.5; {}", answer("")));

        let woken = world.wake_while(|| {
            move_on(&world);
            std::fs::remove_file(world.path("records/a/b/local_1.json")).unwrap();
        });

        assert!(is_done(&woken), "{woken:?}");
        assert_eq!((world.stored().len(), world.prompts().len()), (2, 2));
        assert!(!world.has(state::OUTCOME));
    }

    #[test]
    fn wake_stores_an_answer_once_it_can_and_only_once() {
        let world = world(&turns(), &answer(""));
        let full = Full::new(&world);

        for _ in 0..2 {
            assert!(matches!(world.wake(), Err(WakeError::Store(_))));
        }

        drop(full);
        let outcome = world.read(state::OUTCOME).unwrap();

        assert!(is_done(&world.wake()));
        assert_eq!(world.stored().len(), 1);

        // It died somewhere before it had cleared up.
        for (cursor, calling) in [("m2", Some("m4")), ("m4", Some("m4")), ("m4", None)] {
            world.write(state::CURSOR, cursor);
            world.write(state::OUTCOME, &outcome);

            if let Some(calling) = calling {
                world.write(state::CALLING, calling);
            }

            assert!(is_done(&world.wake()), "{cursor} {calling:?}");
            assert_eq!(world.stored().len(), 1, "{cursor} {calling:?}");
            assert_eq!(world.read(state::CURSOR).as_deref(), Some("m4"));
            assert!(!world.has(state::OUTCOME) && !world.has(state::CALLING));
        }

        assert_eq!(world.prompts().len(), 1);
    }

    #[test]
    fn wake_stores_an_answer_though_what_it_took_cant_be_noted() {
        let world = world(&turns(), &answer(""));
        std::fs::create_dir(world.state().path(state::USAGE)).unwrap();
        std::fs::create_dir(world.state().path(state::MOVES)).unwrap();

        assert!(is_done(&world.wake()));
        assert_eq!(world.stored().len(), 1);
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m4"));
    }

    #[test]
    fn wake_marks_a_stop_during_the_call_before_it_stores_the_answer() {
        let world = world(&turns(), &format!("sleep 0.5; {}", answer("")));

        let woken = world.wake_while(|| {
            world.write_session("t1", &turns_and(&[stopped_reply("m5", 3)]));
        });

        assert!(is_done(&woken));

        let kinds: Vec<bool> = world
            .stored()
            .iter()
            .map(|record| matches!(record.kind, crate::record::Kind::Contaminated(_)))
            .collect();

        assert_eq!(kinds, [true, false]);
    }

    #[test]
    fn wake_makes_no_call_by_what_it_read_before_it_told_of_a_stop() {
        let mut world = world(&turns(), NOTHING);
        world.options.environment.variable = testing::held;

        // While it's told of an earlier stop, which holds nothing, a reply is stopped.
        let later = [turns_after_old_stop(), vec![stopped_reply("m5", 3)]].concat();
        crate::testing::write(&world.path("later"), &(later.join("\n") + "\n"));
        let script = format!(
            "sleep 0.2; cp {} {}",
            world.path("later").display(),
            world.path("projects/p/t1.jsonl").display()
        );

        world.write_session("t1", &turns_after_old_stop());
        tell(&mut world, &script);

        assert!(is_done(&world.wake()));
        assert_eq!(world.prompts(), [""; 0]);
        assert_eq!(world.marked().last().unwrap().len(), 2);
    }

    #[test]
    fn wake_marks_a_stopped_reply_though_the_settings_are_broken() {
        let world = world(&turns_and(&[stopped_reply("m5", 3)]), NOTHING);
        world.write(state::CONFIG, "audience: shared");
        crate::testing::write(&world.path("states/driver.yaml"), "audiences: {team: All}");

        assert!(matches!(world.wake(), Err(WakeError::Config(_))));
        assert_eq!(world.marked().len(), 1);
        assert_eq!(world.stored()[0].audience.as_str(), "unknown");
        assert_eq!(world.prompts(), [""; 0]);
    }

    /// The turns, after a reply that was stopped before any session is held for that.
    fn turns_after_old_stop() -> Vec<String> {
        let old = stopped_reply("m0", 1).replace("2026-12-01", "2026-11-01");

        [&[old], &turns()[..]].concat()
    }

    /// Has this shell script told of each stop. How often it was told is the lines of `told`.
    fn tell(world: &mut World, script: &str) {
        let arguments = vec![
            "-c".to_owned(),
            format!("echo >> {}; {script}", world.path("told").display()),
        ];

        world.options.listeners = Listeners::new(
            Some(CommandLine {
                program: "sh".to_owned(),
                arguments,
            }),
            None,
        );
    }

    fn count_told(world: &World) -> usize {
        std::fs::read_to_string(world.path("told")).map_or(0, |told| told.lines().count())
    }

    #[test]
    fn note_error_keeps_when_the_first_in_a_row_was() {
        let world = world(&turns(), NOTHING);
        let since = || world.read(state::FAILING_SINCE);
        world.write(state::FAILING_SINCE, "from an earlier row");

        world.with(|driven| {
            driven.note_error(&WakeError::NoSession).unwrap();
            let first = since().unwrap();

            assert!(world.read(state::ERROR).unwrap().starts_with(&first));

            std::thread::sleep(Duration::from_secs(1));
            driven.note_error(&WakeError::NoSession).unwrap();

            assert_eq!(since().unwrap(), first);
            assert!(!world.read(state::ERROR).unwrap().starts_with(&first));

            driven.clear_error().unwrap();

            assert!(!world.has(state::ERROR) && since().is_none());
        });
    }

    #[test]
    fn note_error_goes_on_if_the_time_cant_be_written_or_removed() {
        let world = world(&turns(), NOTHING);
        std::fs::create_dir(world.state().path(state::FAILING_SINCE)).unwrap();

        world.with(|driven| {
            driven.note_error(&WakeError::NoSession).unwrap();

            assert!(world.has(state::ERROR));

            driven.clear_error().unwrap();

            assert!(!world.has(state::ERROR));
        });
    }

    #[test]
    fn step_gives_its_turn_back_to_tell_of_a_stop() {
        let mut world = world(&turns(), NOTHING);
        world.options.environment.variable = testing::held;
        tell(&mut world, "true");

        world.with(|driven| {
            assert!(matches!(driven.step(None), Ok(Step::NeedsTurn)));

            // This comes while it waits for its turn.
            world.write_session("t1", &turns_after_old_stop());
            let turn = driven.shared.calls.wait_for_turn(|| false);

            assert!(matches!(driven.step(turn), Ok(Step::More)));
        });

        assert_eq!((count_told(&world), world.prompts().len()), (1, 0));
    }

    #[test]
    fn step_tells_nobody_while_it_has_its_turn() {
        let mut world = world(&turns_after_old_stop(), NOTHING);
        world.options.environment.variable = testing::held;
        tell(&mut world, "false");

        world.with(|driven| {
            assert!(matches!(driven.step(None), Ok(Step::NeedsTurn)));
            assert_eq!(count_told(&world), 1);

            // The command failed, so it's still to be told.
            let turn = driven.shared.calls.wait_for_turn(|| false);

            assert!(driven.step(turn).is_ok());
            assert_eq!((count_told(&world), world.prompts().len()), (1, 1));
        });
    }

    #[test]
    fn wake_says_if_theres_no_telling_since_when_sessions_are_held() {
        let mut world = world(&turns(), NOTHING);
        world.options.environment.variable = testing::unclear;

        world.with(|driven| {
            assert!(is_done(&driven.wake()));
            assert!(driven.shared.in_doubt.get("alpha").is_some());
        });

        world.options.environment.variable = testing::held;

        world.with(|driven| {
            assert!(is_done(&driven.wake()));
            assert_eq!(driven.shared.in_doubt.get("alpha"), None);
        });
    }

    /// The app's record could say that it's from a transcript of the other session.
    #[test]
    fn wake_says_if_the_model_isnt_told_of_what_could_be_from_a_hold() {
        let mut world = world(&turns(), NOTHING);
        world.options.environment.variable = testing::held;
        let broken = world.path("records/a/b/local_7.json");
        std::fs::write(&broken, "{").unwrap();

        world.commit_log(
            "alpha",
            r#"{"time":"2026-12-01T13:00:00Z","subject":"alpha","type":"summary","topic":"notes","title":"Notes","text":"Took notes.","audience":"team","source":{"transcript":"t5"}}"#,
        );
        world.commit_log(
            "beta",
            r#"{"time":"2026-12-01T12:01:00Z","subject":"beta","type":"contaminated","topic":"stopped","title":"Stopped","text":"A reply.","audience":"team","session":"local_7","reason":"refusal","state":"contaminated","evidence":[{"message":"m1","time":"2026-12-01T12:00:00Z","transcript":"t7"}]}"#,
        );

        world.with(|driven| {
            assert!(is_done(&driven.wake()));
            assert!(driven.shared.lacking.get("alpha").is_some());
        });
        assert!(!world.prompts()[0].contains("Took notes."));

        std::fs::write(&broken, r#"{"sessionId": "local_7", "cliSessionId": "t7"}"#).unwrap();
        world.write_session("t1", &turns_and(&[prompt("m5", 3), last_reply("m6", 3)]));

        world.with(|driven| {
            assert!(is_done(&driven.wake()));
            assert_eq!(driven.shared.lacking.get("alpha"), None);
        });
        assert!(world.prompts()[1].contains("Took notes."));
    }

    #[test]
    fn wake_passes_over_what_is_from_before_a_clear() {
        let mut world = world(&turns(), NOTHING);
        world.options.environment.variable = testing::held;

        let mark = |state: &str, day: u32, more: &str| {
            format!(
                concat!(
                    r#"{{"time":"2026-12-{:02}T00:00:00Z","subject":"alpha","type":"contaminated""#,
                    r#","topic":"stopped","title":"Stopped","text":"A call.","audience":"team""#,
                    r#","session":"local_1","reason":"refusal","state":"{}"{},"evidence":["#,
                    r#"{{"message":"m3","time":"2026-12-02T12:00:00Z","transcript":"t1","kind":"call"}}]}}"#
                ),
                day, state, more
            )
        };
        let cleared = [
            mark("contaminated", 3, ""),
            mark("cleared", 4, r#","by":"Ada""#),
        ];
        world.commit_log("alpha", &cleared.join("\n"));

        let woken = world.wake().unwrap();

        assert_eq!(world.prompts(), [""; 0]);
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m4"));
        assert!(matches!(woken, Woken::Done(_)));
    }

    #[test]
    fn move_cursor_says_each_time_from_where_and_why() {
        let mut world = world(&turns_and(&[prompt("m5", 3), last_reply("m6", 3)]), NOTHING);
        world.options.max_chars = 40;

        assert!(is_done(&world.wake()));

        let moves = world.read(state::MOVES).unwrap();
        let moves: Vec<&str> = moves
            .lines()
            .map(|line| line.split_once(r#"Z","#).unwrap().1)
            .collect();

        // The replies say nothing that would be printed.
        assert_eq!(
            moves,
            [
                r#""from":"m2","to":"m3","reason":"a call"}"#,
                r#""from":"m3","to":"m4","reason":"nothing to read"}"#,
                r#""from":"m4","to":"m5","reason":"a call"}"#,
                r#""from":"m5","to":"m6","reason":"nothing to read"}"#,
            ]
        );
    }

    #[test]
    fn wake_never_makes_a_call_again_that_was_cut_off() {
        // The last message that the call was given, or nothing if it died while it wrote that.
        for end in ["m4", ""] {
            let world = world(&turns(), NOTHING);
            world.write(state::CALLING, end);

            assert!(matches!(world.wake(), Ok(Woken::Halted)), "{end:?}");
            assert!(world.has(state::STOPPED));
            assert!(!world.has(state::CALLING));
            assert_eq!(world.prompts(), [""; 0]);
        }
    }

    #[test]
    fn wake_goes_on_after_a_call_that_was_cut_off_only_in_its_session() {
        // Another session has a cursor of its own by now.
        for (is_moved, cursor, next) in [(false, "m2", "m4"), (true, "n2", "n2")] {
            let world = world(&turns(), NOTHING);
            world.write(state::CALLING, "m4");

            if is_moved {
                move_on(&world);
                world.write(state::CURSOR, cursor);
            }

            assert!(matches!(world.wake(), Ok(Woken::Halted)));
            assert!(world.has(state::STOPPED) && !world.has(state::CALLING));
            assert_eq!(world.read(state::CURSOR).as_deref(), Some(next));
        }

        // If there's no telling, it's taken for this one's.
        let world = world(&turns(), NOTHING);
        world.write(state::CALLING, "m4");
        crate::testing::write(&world.path("records/a/b/local_1.json"), "{");

        assert!(matches!(world.wake(), Ok(Woken::Halted)));
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m4"));
    }

    #[test]
    fn step_gives_up_on_a_stop_only_once_the_program_ends() {
        // When the call ends, neither the store can be added to, nor what came of it
        // kept. The subject was paused or taken out meanwhile, so it isn't to be driven
        // any longer.
        for is_removed in [false, true] {
            let world = world(&turns(), "sleep 0.5; exit 77");
            let full = Full::new(&world);
            let directory = world.options.states.join("alpha");
            let outcome = world.state().path(state::OUTCOME);
            let is_over = || true;

            world.with(|driven| {
                let dropped = Driven {
                    is_over: &is_over,
                    ..*driven
                };
                let turn = driven.shared.calls.wait_for_turn(|| false);

                std::thread::scope(|scope| {
                    scope.spawn(|| {
                        while world.prompts().is_empty() {
                            std::thread::sleep(Duration::from_millis(5));
                        }

                        if is_removed {
                            std::fs::rename(&directory, world.path("old")).unwrap();
                        } else {
                            std::fs::create_dir(&outcome).unwrap();
                        }

                        std::thread::sleep(Duration::from_secs(2));

                        // It's kept before it can be marked.
                        if !is_removed {
                            std::fs::remove_dir(&outcome).unwrap();

                            while !outcome.exists() {
                                std::thread::sleep(Duration::from_millis(5));
                            }
                        }

                        drop(full);
                    });

                    let _ = dropped.step(turn);
                });

                // It was kept, and is carried out now, or it was marked at once.
                let _ = dropped.step(None);
            });

            assert_eq!(world.marked(), [["call"]], "{is_removed}");

            // So that a person hears why it's stopped.
            assert_eq!(
                world.is_stopped_for("safeguards stopped the call"),
                !is_removed
            );
        }
    }

    #[test]
    fn wake_ends_once_the_subject_is_paused_while_it_waits_for_its_turn() {
        let world = world(&turns(), NOTHING);

        world.with(|driven| {
            let turn = driven.shared.calls.wait_for_turn(|| false);

            std::thread::scope(|scope| {
                let woken = scope.spawn(|| driven.wake());

                std::thread::sleep(Duration::from_secs(1));
                world.state().pause(None).unwrap();

                assert!(matches!(woken.join().unwrap(), Ok(Woken::Halted)));
            });

            drop(turn);
        });

        assert_eq!(world.prompts(), [""; 0]);
    }

    #[test]
    fn wake_keeps_why_the_subject_was_paused_if_the_call_fails() {
        let world = world(&turns(), "sleep 0.5; exit 1");

        let woken = world.wake_while(|| {
            world.state().pause(Some("A move")).unwrap();
        });

        assert!(matches!(woken, Ok(Woken::Halted)), "{woken:?}");
        assert!(world.is_stopped_for("failed"));
        assert!(world.is_stopped_for("; before that: 2"));
        assert!(world.is_stopped_for("Z paused: A move"));
        assert!(!matches!(
            world.state().resume(false).unwrap(),
            state::Resumed::Resumed(_)
        ));
    }

    #[test]
    fn wake_ends_for_a_subject_without_settings() {
        let world = world(&turns(), NOTHING);
        world.remove(state::CONFIG);

        assert!(matches!(world.wake(), Ok(Woken::Ended)));
        assert_eq!(world.prompts(), [""; 0]);
    }

    #[test]
    fn wake_makes_a_call_again_that_failed_for_a_reason_that_passes() {
        let mut world = world(&turns(), "echo Busy >&2; exit 75");

        for (program, calls) in [("sh", 1), ("/no/such/program", 1), ("sh", 2)] {
            world.options.call.program = program.to_owned();

            assert!(matches!(world.wake(), Err(WakeError::Call(_))), "{program}");
            assert_eq!(world.prompts().len(), calls, "{program}");
            assert_eq!(world.read(state::CURSOR).as_deref(), Some("m2"));
            assert!(!world.has(state::CALLING));
            assert!(!world.has(state::STOPPED));
        }

        assert_eq!(world.prompts()[0], world.prompts()[1]);
    }

    #[test]
    fn wake_goes_on_after_an_answer_that_isnt_valid() {
        let world = world(&turns(), &answer(r#", "surprise": 1"#));

        assert!(is_done(&world.wake()));
        assert_eq!(world.prompts().len(), 1);
        assert_eq!(world.stored().len(), 0);
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m4"));
        assert!(!world.has(state::CALLING));
        assert!(!world.has(state::STOPPED));
    }

    #[test]
    fn wake_makes_no_call_for_what_is_in_the_store_already() {
        let world = world(&turns(), &answer(""));

        assert!(is_done(&world.wake()));

        // As if it had died before it wrote down how far it came.
        world.write(state::CURSOR, "m2");

        assert!(is_done(&world.wake()));
        assert_eq!(world.prompts().len(), 1);
        assert_eq!(world.stored().len(), 1);
        assert_eq!(world.read(state::CURSOR).as_deref(), Some("m4"));
    }

    #[test]
    fn wake_stores_nothing_for_a_subject_that_was_removed_during_the_call() {
        let world = world(&turns(), &format!("sleep 0.3; {}", answer("")));
        let state = world.options.states.join("alpha");
        let woken = world.wake_while(|| std::fs::rename(&state, world.path("removed")).unwrap());

        assert!(matches!(woken, Err(WakeError::State(StateError::Gone(_)))));
        assert!(!state.exists());
        assert_eq!(world.stored().len(), 0);
    }

    #[test]
    fn wake_makes_no_call_once_its_asked_to_end() {
        let world = world(&turns(), NOTHING);
        world.shutdown.ask();

        assert!(matches!(world.wake(), Ok(Woken::Ended)));
        assert_eq!(world.prompts(), [""; 0]);
    }
}
