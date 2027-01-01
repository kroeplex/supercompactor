//! Which of a subject's sessions are held, and why that can't be told of some. Those count as held.

use std::collections::BTreeSet;

use chrono::DateTime;
use chrono::Utc;

use crate::history::History;
use crate::id::Id;
use crate::listing;
use crate::listing::ListedMark;
use crate::log::AllLogs;
use crate::log::Log;
use crate::marks::Marks;
use crate::marks::Overview;
use crate::name::Subject;
use crate::origin;
use crate::origin::Origin;
use crate::readable;
use crate::readable::Permit;
use crate::readable::Readable;
use crate::record::Text;
use crate::scan;
use crate::status::Sources;
use crate::time::Moment;

/// One of a subject's sessions.
#[derive(Clone, Copy, Debug)]
pub struct Followed<'a> {
    pub session: &'a Id,

    /// What its transcripts say, which is nothing if none is on this computer.
    pub history: &'a History<'a>,

    /// Whether some of them can't be read, so that they could have a stop.
    pub is_unreadable: bool,
}

/// A session to judge, and what it's judged by.
#[derive(Debug)]
struct Case<'a> {
    followed: Followed<'a>,
    name: Text,

    /// The logs of all subjects, if they can be read.
    logs: Option<&'a AllLogs>,
}

impl<'a> Case<'a> {
    fn new(followed: Followed<'a>, logs: Option<&'a AllLogs>) -> Self {
        Self {
            followed,
            name: scan::name(followed.session),
            logs,
        }
    }
}

/// What a subject's log says, and its sessions' transcripts.
#[derive(Clone, Debug, Default)]
pub struct Judged {
    /// The marks on its sessions, one for each session and reason. What holds one of them in other
    /// subjects' logs is part of it, if the subject's own log has nothing that does.
    pub marks: Vec<ListedMark>,

    /// What can't be read, and which other subject a mark is of.
    pub notes: Vec<String>,

    /// When its latest record was written.
    pub last_record: Option<Moment>,

    /// When a person last cleared the current session, if nothing holds it. What's from before that
    /// stays out of view.
    pub cleared: Option<DateTime<Utc>>,
}

impl Judged {
    /// Whether `session` is held.
    pub fn is_held(&self, session: &Text) -> bool {
        self.marks
            .iter()
            .any(|mark| mark.overview.session == *session && mark.overview.is_held)
    }

    /// Adds the mark of another subject, which holds its session. If there's one for the same
    /// reason, that one holds it from then on, as a program may go by the first that it finds.
    fn add_other(&mut self, other: ListedMark) {
        let listed = self.marks.iter_mut().find(|mark| {
            mark.overview.session == other.overview.session
                && mark.overview.reason == other.overview.reason
        });

        if let Some(mark) = listed {
            mark.overview = mark.overview.clone().joined_with(&other.overview);
            mark.transcripts.extend(other.transcripts);
        } else {
            self.marks.push(other);
        }
    }

    /// Has `session` held, as it may have a mark that can't be read, or more to one.
    fn doubt(&mut self, session: &Text) {
        let mut is_marked = false;

        for mark in &mut self.marks {
            if mark.overview.session == *session {
                mark.overview = mark.overview.clone().in_doubt();
                is_marked = true;
            }
        }

        if !is_marked {
            self.marks.push(ListedMark {
                overview: Overview::unknown(session.clone()),
                transcripts: BTreeSet::new(),
            });
        }
    }
}

/// Has a session held that `stopped` holds, which is its mark as it will be once every stop is
/// recorded. `marks` are as they're recorded.
fn hold(marks: &mut Vec<ListedMark>, stopped: ListedMark) {
    let overview = &stopped.overview;

    let recorded = marks
        .iter_mut()
        .map(|mark| &mut mark.overview)
        .find(|mark| mark.session == overview.session && mark.reason == overview.reason);

    if let Some(mark) = recorded {
        *mark = mark.clone().held_by(overview);
    } else if overview.is_held {
        marks.push(ListedMark {
            overview: stopped.overview.unrecorded(),
            ..stopped
        });
    }
}

impl Sources {
    /// Adds the marks that the subject's own log has.
    fn list_marks(&self, judged: &mut Judged, log: &Log) {
        let (lines, unreadable) = log.legible();
        let records = lines.iter().filter_map(|line| line.record.as_ref().ok());
        judged.last_record = records.map(|record| record.time).max();

        let marks = Marks::new(log, &self.holding);

        for (mut mark, error) in listing::list_each(log, &marks, &self.sessions, None) {
            let Overview {
                session,
                is_unreadable,
                ..
            } = &mark.overview;

            if let Some(error) = error {
                judged.notes.push(error.to_string());
                mark.overview = mark.overview.in_doubt();
            } else if *is_unreadable && unreadable.is_none() {
                let note = format!("a mark on {} can't be read", session.as_str());
                judged.notes.push(note);
            }

            judged.marks.push(mark);
        }
    }

    /// Has each of `marks`, which are in `log`, hold the session also for a stop that isn't
    /// recorded there yet. That's also so if a person cleared the stop for another subject, and so
    /// `turns` prints the session: the next scan for this one records it.
    fn add_unrecorded(&self, marks: &mut Vec<ListedMark>, log: &Log, case: &Case<'_>) {
        let Followed {
            session, history, ..
        } = case.followed;
        let mut found = Marks::new(log, &self.holding);

        // What's found is only judged here. A scan records it.
        let _ = scan::scan(&mut found, session, history, None, self.now);

        for (stopped, _) in listing::list_each(log, &found, &self.sessions, Some(&case.name)) {
            hold(marks, stopped);
        }
    }

    /// Has every session held that the subject's log names, and `current`.
    fn doubt_all(judged: &mut Judged, log: &Log, current: Option<&Text>) {
        let (lines, _) = log.legible();
        let origins = Origin::of(lines);

        let marked: Vec<Text> = judged
            .marks
            .iter()
            .map(|mark| mark.overview.session.clone())
            .collect();

        let sessions: BTreeSet<&Text> = origins
            .iter()
            .filter_map(|origin| origin.session.as_ref())
            .chain(&marked)
            .chain(current)
            .collect();

        for session in sessions {
            judged.doubt(session);
        }
    }

    /// Adds to each session that's held what else is its transcript, or could be, by the subject's
    /// log. What holds it may be in none of the log's marks, or go further back than they do.
    fn add_transcripts(&self, judged: &mut Judged, log: &Log) {
        let (lines, _) = log.legible();
        let origins = Origin::of(lines);
        let marks = Marks::new(log, &self.holding);

        let held = judged.marks.iter_mut().filter(|mark| mark.overview.is_held);

        for mark in held {
            let Overview { session, holds, .. } = &mark.overview;

            // If the app's records can't be read, that's why it's held, and is in the notes.
            let (transcripts, _) =
                origin::possible(session, holds, &origins, &marks, &self.sessions);

            let known = transcripts.into_iter().filter(|id| !id.is_unknown());
            mark.transcripts.extend(known);
        }
    }

    /// Adds the marks on a session in the logs of other subjects, if they hold it.
    fn add_others(&self, judged: &mut Judged, subject: &Subject, case: &Case<'_>) {
        let name = &case.name;

        let others = case
            .logs
            .iter()
            .flat_map(|logs| logs.by_subject())
            .filter(|(other, log)| {
                *other != subject && Marks::new(log, &self.holding).is_marked(name)
            });

        for (other, log) in others {
            let recorded = Marks::new(log, &self.holding);

            let mut marks: Vec<ListedMark> =
                listing::list_each(log, &recorded, &self.sessions, Some(name))
                    .into_iter()
                    .map(|(mark, _)| mark)
                    .collect();

            self.add_unrecorded(&mut marks, log, case);

            for mark in marks.into_iter().filter(|mark| mark.overview.is_held) {
                let note = format!("{} is held by a mark of {}", name.as_str(), other.as_str());

                judged.notes.push(note);
                judged.add_other(mark);
            }
        }
    }

    /// Has a session held if nothing may be read of it, whoever says so. Returns when a person
    /// last cleared it, if it isn't held.
    fn judge_session(
        &self,
        judged: &mut Judged,
        subject: &Subject,
        case: &Case<'_>,
    ) -> Option<DateTime<Utc>> {
        let Followed {
            session,
            history,
            is_unreadable,
        } = case.followed;
        let readable = readable::readable(case.logs, &self.holding, session, history);

        match &readable {
            _ if judged.is_held(&case.name) => {}
            Ok(Readable::Free(_)) => {}
            Ok(Readable::Nothing(_)) => self.add_others(judged, subject, case),
            Err(error) => judged.notes.push(error.to_string()),
        }

        let permit = match readable {
            Ok(Readable::Free(permit)) => Some(permit),
            _ => None,
        };

        if is_unreadable || (permit.is_none() && !judged.is_held(&case.name)) {
            judged.doubt(&case.name);
        }

        permit.and_then(Permit::cleared)
    }

    /// Judges the sessions with a mark of the subject that nothing holds so far.
    fn judge_marked(
        &self,
        judged: &mut Judged,
        logs: Option<&AllLogs>,
        subject: &Subject,
        log: &Log,
        current: Option<&Id>,
    ) {
        // The app never made one with a name that isn't an ID.
        let free: BTreeSet<Id> = judged
            .marks
            .iter()
            .filter(|mark| !judged.is_held(&mark.overview.session))
            .filter_map(|mark| Id::parse(mark.overview.session.as_str()).ok())
            .filter(|session| Some(session) != current)
            .collect();

        for session in &free {
            let traced = self.trace(session);
            let history = traced.history();

            let followed = Followed {
                session,
                history: &history,
                is_unreadable: traced.doubt().is_some(),
            };
            let case = Case::new(followed, logs);

            judged.notes.extend(traced.doubt().map(str::to_owned));
            self.add_unrecorded(&mut judged.marks, log, &case);
            self.judge_session(judged, subject, &case);
        }
    }

    /// Which of `subject`'s sessions are held: those with a mark, and `current`, unless
    /// `is_known` is false, as there's no telling which one that is. Each is judged as it is before
    /// something is read of it, by its transcripts and by other subjects' marks too.
    pub(super) fn judge(
        &self,
        subject: &Subject,
        current: Option<Followed<'_>>,
        is_known: bool,
    ) -> Judged {
        let nothing = Log::default();
        let logs = self.logs.as_ref().ok();
        let log = logs.and_then(|logs| logs.get(subject)).unwrap_or(&nothing);
        let current = current.map(|followed| Case::new(followed, logs));

        let mut judged = Judged::default();
        self.list_marks(&mut judged, log);

        if let Some(case) = &current {
            self.add_unrecorded(&mut judged.marks, log, case);
        }

        let (_, unreadable) = log.legible();
        let why = self
            .logs
            .as_ref()
            .err()
            .map(ToString::to_string)
            .or_else(|| unreadable.map(ToString::to_string));

        let is_doubtful = why.is_some() || !is_known;
        let note = why.map(|why| format!("records can't be read: {why}"));
        judged.notes.extend(note);

        if is_doubtful {
            let current = current.as_ref().map(|case| &case.name);
            Self::doubt_all(&mut judged, log, current);
        }

        if let Some(case) = &current {
            judged.cleared = self.judge_session(&mut judged, subject, case);
        }

        let current = current.map(|case| case.followed.session);
        self.judge_marked(&mut judged, logs, subject, log, current);
        self.add_transcripts(&mut judged, log);

        judged
    }
}
