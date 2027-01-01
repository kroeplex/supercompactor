//! What `drive` does when a subject wakes: it reads what's new in the session, one window at a
//! time, has the model summarize it, and adds what comes back to the store.

use std::error::Error;
use std::time::Duration;

use crate::claude::CallError;
use crate::clock;
use crate::files::Unreadable;
use crate::history::History;
use crate::holding;
use crate::holding::Setting;
use crate::id::Id;
use crate::id::NotAnId;
use crate::index::Index;
use crate::index::message::MessageId;
use crate::json::Builder;
use crate::json::Json;
use crate::json::Value;
use crate::log::Log;
use crate::marks::Marks;
use crate::name::Slug;
use crate::notice::Notice;
use crate::notice::Unkept;
use crate::readable;
use crate::readable::Logs;
use crate::readable::Readable;
use crate::readable::Untold;
use crate::record::Evidence;
use crate::record::Extra;
use crate::record::Kind;
use crate::record::Record;
use crate::record::Text;
use crate::scan;
use crate::session::SessionError;
use crate::snapshot::Snapshot;
use crate::snapshot::Topic;
use crate::store::Appended;
use crate::store::StoreError;
use crate::time::Moment;
use crate::turns::message;
use crate::view::UnreadableView;
use crate::view::View;

use super::answer::Answer;
use super::answer::Context;
use super::answer::Usage;
use super::call;
use super::config::Config;
use super::config::InvalidConfig;
use super::driver::Shared;
use super::pace::Turn;
use super::prompt;
use super::state;
use super::state::StateDirectory;
use super::state::StateError;
use super::window;
use super::window::Window;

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

    #[error("{} can't be used", state::CONFIG)]
    Config(#[from] InvalidConfig),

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

    /// What's missing of the subject's log could be a mark.
    #[error("{0}")]
    Log(String),

    #[error(transparent)]
    View(#[from] UnreadableView),

    #[error(transparent)]
    Untold(#[from] Untold),

    /// Since when sessions are held can't be told, and that's all that holds this one.
    #[error("there's no telling whether the session is held: {0}")]
    Setting(String),

    #[error(transparent)]
    Notice(#[from] Unkept),

    /// The account or the service failed.
    #[error("{0}")]
    Passing(String),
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

/// What came of a model call.
enum Summary {
    Records(Vec<Record>),

    /// What it returned isn't valid, so that the window is passed over.
    Skipped,

    Halted,
}

/// What's asked of a model call, and what it's asked about.
struct Asked<'a> {
    config: &'a Config,
    session: &'a Id,
    log: &'a Log,
    setting: &'a Setting,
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

/// A subject that's driven.
#[derive(Clone, Copy)]
pub struct Driven<'a> {
    pub shared: &'a Shared<'a>,
    pub state: &'a StateDirectory,

    /// Whether it isn't to be driven any longer.
    pub is_over: &'a (dyn Fn() -> bool + Sync),
}

impl Driven<'_> {
    /// The subject's session.
    pub fn session(&self) -> Result<Id, WakeError> {
        let session = self
            .state
            .read(state::SESSION)?
            .ok_or(WakeError::NoSession)?;

        Ok(Id::parse(&session)?)
    }

    /// The last message that was read.
    pub fn cursor(&self) -> Result<Option<MessageId>, StateError> {
        let cursor = self.state.read(state::CURSOR)?;

        Ok(cursor.as_deref().map(MessageId::of))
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
        self.state.check()?;

        if !records.is_empty() {
            let Appended { problems, .. } = self.shared.options.store.append(records)?;

            for problem in problems {
                log::warn!("{}: {}", self.state.subject(), describe(&problem));
            }
        }

        Ok(())
    }

    /// Goes on after the window that a call was on.
    fn skip_window(&self) -> Result<(), StateError> {
        if let Some(end) = self.state.read(state::CALLING)? {
            self.state.write(state::CURSOR, &end)?;
        }

        self.state.remove(state::CALLING)
    }

    /// Leaves the subject to a person, for a reason that has nothing of a window's text. Once
    /// they remove the file that says so, it goes on after the window.
    fn halt(&self, reason: &str) {
        let subject = self.state.subject();
        let path = self.state.path(state::STOPPED);

        let halted = self
            .state
            .write(state::STOPPED, &format!("{} {reason}", Moment::now()))
            .and_then(|()| self.skip_window())
            .and_then(|()| self.state.remove(state::ERROR));

        log::error!(
            "{subject}: stopped: {reason}; remove {} to go on after that",
            path.display()
        );

        if let Err(error) = halted {
            log::error!(
                "{subject}: can't note that it's stopped: {}",
                describe(&error)
            );
            self.shared.keep_halted(subject);
        }
    }

    /// Records the mark of a call that the model's safeguards stopped, and tells of it.
    fn mark_stopped_call(&self, asked: &Asked<'_>, history: &History<'_>) -> Result<(), WakeError> {
        let (subject, options) = (self.state.subject(), self.shared.options);
        let (session, now) = (scan::name(asked.session), Moment::now());
        let audience = asked.config.main_audience();

        let mut marks = Marks::new(asked.log, asked.setting);
        let switch_on = marks
            .unrecorded_switch_on()
            .map(|since| holding::to_record(subject, since, audience, now));

        let mut found = scan::find(history);
        found.push(stopped_call(asked.window, now));

        let mark = marks
            .update(&session, &found, true, now)
            .map(|change| change.mark.to_record(subject, audience, now));
        let records: Vec<Record> = switch_on.into_iter().chain(mark).collect();

        let notice = Notice::new(&options.store, &options.listeners, subject, &session);
        notice.prepare()?;
        self.append(&records)?;

        // The mark is in the store now, so this isn't tried again for what goes wrong with that.
        if let Err(error) = self.deliver(&notice, &marks) {
            log::error!("{subject}: {}", describe(&error));
        }

        Ok(())
    }

    /// Tells of a new stop, if that's due.
    fn deliver(&self, notice: &Notice<'_>, marks: &Marks<'_>) -> Result<(), WakeError> {
        for problem in notice.deliver(marks)? {
            log::error!("{}: {problem}", self.state.subject());
        }

        Ok(())
    }

    /// The topics that the model is told of: nothing that was read while the session was held,
    /// and no mark.
    fn prompt(&self, asked: &Asked<'_>) -> Result<String, WakeError> {
        let (subject, options) = (self.state.subject(), self.shared.options);
        let view = View::new(subject.clone(), asked.log, asked.setting, &options.records)?;

        let topics: Vec<Topic<'_>> = Snapshot::new(&view, None)
            .map_or_else(Vec::new, |snapshot| snapshot.topics)
            .into_iter()
            .filter(|topic| !matches!(topic.latest.kind, Kind::Contaminated(_)))
            .collect();

        Ok(prompt::prompt(
            subject,
            &asked.config.audiences,
            &topics,
            asked.window,
        ))
    }

    /// Has the model summarize a window. Only a call that failed for a reason that passes is
    /// made again. In any other, a stop could be hiding.
    fn summarize(&self, asked: &Asked<'_>, history: &History<'_>) -> Result<Summary, WakeError> {
        let (subject, shared, window) = (self.state.subject(), self.shared, asked.window);
        let prompt = self.prompt(asked)?;
        let end = window.turns.cursor.as_ref().map(ToString::to_string);
        let place = window.after.as_ref().map_or_else(
            || "the window after no cursor".to_owned(),
            |after| format!("the window after {after}"),
        );

        self.state
            .write(state::CALLING, end.as_deref().unwrap_or_default())?;

        let started = clock::now();
        let called = call::call(
            &shared.options.call,
            prompt,
            shared.options.call_timeout,
            || shared.shutdown.is_over(),
        );
        let took = clock::now().saturating_sub(started);

        let answer = match called {
            Ok(answer) => answer,

            Err(CallError::Passing(message)) => {
                self.state.remove(state::CALLING)?;
                shared.calls.pause();

                return Err(WakeError::Passing(message));
            }

            Err(CallError::Stopped) => {
                // The mark comes first, since nothing else says that the session is held.
                while let Err(error) = self.mark_stopped_call(asked, history) {
                    log::error!(
                        "{subject}: can't mark the session for a stopped call: {}",
                        describe(&error)
                    );

                    if (self.is_over)() {
                        break;
                    }

                    shared.shutdown.sleep(shared.options.retry_delay);
                }

                self.halt(&format!(
                    "the model's safeguards stopped the call on {place}"
                ));

                return Ok(Summary::Halted);
            }

            Err(error) => {
                self.halt(&format!("the call on {place} failed: {}", describe(&error)));

                return Ok(Summary::Halted);
            }
        };

        shared.calls.resume();

        let note = note(window, &answer, took, Moment::now());
        log::info!("{subject}: called the model: {note}");
        self.state.add_line(state::USAGE, &note.to_string())?;

        let records = answer.records(&Context {
            subject,
            audiences: &asked.config.audiences,
            session: asked.session,
            window,
            now: Moment::now(),
        });

        match records {
            Ok(records) => {
                self.state.remove(state::CALLING)?;

                Ok(Summary::Records(records))
            }

            Err(error) => {
                log::error!("{subject}: skipped {place}: {error}");
                self.note_error(&error)?;
                self.skip_window()?;

                Ok(Summary::Skipped)
            }
        }
    }

    /// Writes down what went wrong, for `status` and people to see.
    pub fn note_error(&self, error: &dyn Error) -> Result<(), StateError> {
        let note = format!("{} {}", Moment::now(), describe(error));

        self.state.write(state::ERROR, &note)
    }

    /// The end of a window whose records are in the store, but whose cursor wasn't saved, as
    /// after a crash.
    fn find_resumed(&self, cursor: Option<&MessageId>) -> Result<Option<String>, WakeError> {
        let latest = self.shared.options.store.latest_own(self.state.subject())?;

        let cursor = cursor.map(ToString::to_string);
        let is_cursor = |text: Option<&Text>| text.map(Text::as_str) == cursor.as_deref();

        Ok(latest
            .and_then(|record| record.source)
            .filter(|source| is_cursor(source.after.as_ref()) && !is_cursor(source.end.as_ref()))
            .and_then(|source| source.end)
            .map(|end| end.as_str().to_owned()))
    }

    /// The logs that tell whether a session is held: the subject's, and any other in which it's
    /// named.
    fn is_about(&self, session: &Id) -> impl Fn(&crate::name::Subject, &[u8]) -> bool {
        let name = regex::bytes::Regex::new(&regex::escape(session.as_str()));
        let own = self.state.subject().clone();

        move |subject, log| *subject == own || name.as_ref().map_or(true, |name| name.is_match(log))
    }

    /// Handles the next window of the session. Without a `turn`, no call is made.
    fn handle_window(&self, turn: Option<Turn<'_>>) -> Result<Step, WakeError> {
        let (state, subject, options) = (self.state, self.state.subject(), self.shared.options);
        state.check()?;

        if state.has(state::CALLING) {
            self.halt("a call was cut off before it finished");

            return Ok(Step::Woken(Woken::Halted));
        }

        let config = Config::parse(&state.read(state::CONFIG)?.unwrap_or_default())?;
        let cursor = self.cursor()?;

        if let Some(end) = self.find_resumed(cursor.as_ref())? {
            log::info!("{subject}: goes on after a window that's in the store already");
            state.write(state::CURSOR, &end)?;

            return Ok(Step::More);
        }

        let session = self.session()?;
        let indexes = self.read_indexes(&session)?;
        let history = History::of(&indexes);

        // Read after the transcripts, so that it has every clear of a stop that's in them.
        let setting = holding::setting(&options.environment);
        let subjects = options.store.subjects()?;
        let logs = options
            .store
            .logs_with(&subjects, self.is_about(&session))?;
        let no_log = Log::default();
        let log = logs.get(subject).unwrap_or(&no_log);

        if let (_, Some(error)) = log.legible() {
            Err(WakeError::Log(error.to_string()))?;
        }

        let (now, name) = (Moment::now(), scan::name(&session));
        let audience = config.main_audience();
        let mut marks = Marks::new(log, &setting);

        let switch_on = marks
            .unrecorded_switch_on()
            .map(|since| holding::to_record(subject, since, audience, now));
        let change = scan::scan(&mut marks, &session, &history, now);

        let judging = Logs::of(&session, &logs, Some(subject));
        let judge = |setting| readable::readable(Some(&judging), setting, &session, &history);

        let mut doubt = None;
        let mut is_backfill = false;
        let mut summaries = Vec::new();

        let end = match judge(&setting)? {
            Readable::Nothing(_) => {
                // If only the setting holds it, and that can't be read, nothing may be passed
                // over.
                if let Err(error) = &setting
                    && let Readable::Free(_) = judge(&Ok(None))?
                {
                    doubt = Some(WakeError::Setting(describe(error)));
                }

                history.all().last().map(|last| last.id.clone())
            }

            Readable::Free(permit) => {
                let window = window::next(permit, cursor.as_ref(), options.max_chars)?;

                if window.is_recent
                    && let Some(first) = window.turns.stamps.first()
                    && !state.has(state::START)
                {
                    state.write(state::START, &first.time)?;
                }

                if !window.turns.texts.is_empty() {
                    if turn.is_none() {
                        return Ok(Step::NeedsTurn);
                    }

                    let asked = Asked {
                        config: &config,
                        session: &session,
                        log,
                        setting: &setting,
                        window: &window,
                    };

                    summaries = match self.summarize(&asked, &history)? {
                        Summary::Records(records) => records,
                        Summary::Skipped => return Ok(Step::More),
                        Summary::Halted => return Ok(Step::Woken(Woken::Halted)),
                    };
                }

                is_backfill = window.is_backfill();
                window.turns.cursor
            }
        };

        // Others can call while this is stored.
        drop(turn);

        let notice = Notice::new(&options.store, &options.listeners, subject, &name);

        if change.as_ref().is_some_and(|change| change.has_new_stop) {
            notice.prepare()?;
        }

        let mark = change.map(|change| change.mark.to_record(subject, audience, now));
        let records: Vec<Record> = switch_on.into_iter().chain(mark).chain(summaries).collect();
        self.append(&records)?;

        if let Some(end) = end.as_ref().filter(|_| doubt.is_none())
            && Some(end) != cursor.as_ref()
        {
            state.write(state::CURSOR, &end.to_string())?;
        }

        self.deliver(&notice, &marks)?;

        if let Some(doubt) = doubt {
            Err(doubt)?;
        }

        // A turn can have ended during the call.
        let is_more = is_backfill || self.has_unread_turn(&self.session()?)?;

        Ok(if is_more {
            Step::More
        } else {
            Step::Woken(Woken::Done(Seen {
                stops: history.stops().stops.len(),
            }))
        })
    }

    /// Whether a turn has ended since the last message that was read.
    pub fn has_unread_turn(&self, session: &Id) -> Result<bool, WakeError> {
        let indexes = self.read_indexes(session)?;
        let times = History::of(&indexes).times(self.cursor()?.as_ref());

        Ok(times.oldest_unread.is_some())
    }

    /// Reads and summarizes what's new, until there's nothing more.
    pub fn wake(&self) -> Result<Woken, WakeError> {
        let mut turn = None;

        loop {
            if (self.is_over)() {
                return Ok(Woken::Ended);
            }

            match self.handle_window(turn.take())? {
                Step::More => {}
                Step::NeedsTurn => turn = self.shared.calls.wait_for_turn(self.is_over),
                Step::Woken(woken) => return Ok(woken),
            }
        }
    }
}
