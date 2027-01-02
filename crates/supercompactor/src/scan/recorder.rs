//! Keeps the mark on a session in the store as its transcripts have it, and has whoever asked for
//! it told of each new stop.

use std::sync::Arc;

use crate::history::History;
use crate::holding;
use crate::holding::Holding;
use crate::holding::Setting;
use crate::holding::Unsure;
use crate::id::Id;
use crate::log::Log;
use crate::log::UnreadableLog;
use crate::marks::Marks;
use crate::name::Subject;
use crate::notice::Listeners;
use crate::notice::NoticeError;
use crate::notice::Notices;
use crate::record::Evidence;
use crate::record::Record;
use crate::record::Text;
use crate::scan;
use crate::store;
use crate::store::Store;
use crate::store::StoreError;
use crate::time::Moment;

/// Nothing was recorded.
#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error(transparent)]
    Store(#[from] StoreError),

    /// What can't be read of the log could have the stops, or a clear.
    #[error(transparent)]
    Log(#[from] Arc<UnreadableLog>),
}

/// What went wrong beside recording, which is done all the same.
#[derive(Debug, thiserror::Error)]
pub enum Problem {
    #[error(transparent)]
    Store(#[from] store::Problem),

    #[error(transparent)]
    Notice(#[from] NoticeError),
}

/// What became of a mark that was to be recorded.
#[derive(Debug, Default)]
pub struct Recorded {
    /// The store's cursor after that, or `None` if there was nothing new.
    pub cursor: Option<String>,

    /// Why there's no telling since when marked sessions are held, if there isn't. Then every mark
    /// holds, but another machine may know nothing of that.
    pub doubt: Option<Arc<Unsure>>,

    pub problems: Vec<Problem>,
}

/// What the store lacks about a session.
#[derive(Debug)]
struct News {
    records: Vec<Record>,

    /// The messages of the stops that nobody was told of.
    stops: Vec<Text>,

    /// Why there's no telling since when marked sessions are held, if there isn't.
    doubt: Option<Arc<Unsure>>,
}

/// Records what's new of the mark on one session of a subject.
pub struct Recorder<'a> {
    store: &'a Store,
    subject: &'a Subject,
    session: &'a Id,

    /// Who the records are for.
    audience: &'a Text,

    /// Since when marked sessions are held, as it's set on this machine.
    setting: &'a Setting,

    notices: Notices<'a>,
}

impl<'a> Recorder<'a> {
    pub fn new(
        store: &'a Store,
        listeners: &'a Listeners,
        subject: &'a Subject,
        session: &'a Id,
        audience: &'a Text,
        setting: &'a Setting,
    ) -> Self {
        Self {
            store,
            subject,
            session,
            audience,
            setting,
            notices: Notices::new(store, listeners, subject, &scan::name(session)),
        }
    }

    /// The subject's log, if all of it can be read, and since when marked sessions are held.
    fn read_log(&self) -> Result<(Arc<Log>, Holding), RecordError> {
        let logs = self.store.all_logs()?;
        let holding = Holding::in_store(self.setting, &logs);

        let log = logs.log(self.subject);
        log.whole()?;

        Ok((log, holding))
    }

    /// What the store lacks by these transcripts, and by a call on the session that was stopped.
    fn find_news(
        &self,
        history: &History<'_>,
        call: Option<&Evidence>,
    ) -> Result<News, RecordError> {
        let now = Moment::now();
        let (log, holding) = self.read_log()?;
        let mut marks = Marks::new(&log, &holding);

        let switch_on = marks
            .unrecorded_switch_on()
            .map(|since| holding::to_record(self.subject, since, self.audience, now));

        let change = scan::scan(&mut marks, self.session, history, call, now);
        let mark = change
            .as_ref()
            .map(|change| change.mark.to_record(self.subject, self.audience, now));

        Ok(News {
            records: switch_on.into_iter().chain(mark).collect(),
            stops: change.map_or_else(Vec::new, |change| change.new_stops),
            doubt: holding.doubt().cloned(),
        })
    }

    /// Records what changed of the mark by the session's transcripts, which are in `history`, and by
    /// a call on it that was stopped, if one was. The same goes for since when marked sessions are
    /// held. Nobody is told of new stops yet.
    pub fn record(
        &mut self,
        history: &History<'_>,
        call: Option<&Evidence>,
    ) -> Result<Recorded, RecordError> {
        // There's rarely anything new, and it takes no lock to see that.
        let news = self.find_news(history, call)?;

        let mut recorded = Recorded {
            doubt: news.doubt,
            ..Recorded::default()
        };

        if !news.records.is_empty() {
            let store = self.store.lock()?;

            // Somebody can have recorded the same meanwhile, or have cleared the mark.
            let news = self.find_news(history, call)?;

            // Before the mark, so that the notice isn't lost if this is killed in between.
            let unkept = self.notices.prepare(&news.stops);
            recorded
                .problems
                .extend(unkept.into_iter().map(Problem::from));

            if !news.records.is_empty() {
                let appended = store.append(&news.records)?;

                recorded
                    .problems
                    .extend(appended.problems.into_iter().map(Problem::from));
                recorded.cursor = Some(appended.cursor);
            }
        }

        Ok(recorded)
    }

    /// Tells of new stops whose mark is in the store, if nobody was told. That goes for those from
    /// earlier too, and for the subject's other sessions, so it's also for after `record` failed.
    /// Gives what went wrong with that. Once `is_over` says so, it's left for the next time.
    pub fn deliver(&mut self, is_over: &dyn Fn() -> bool) -> Result<Vec<NoticeError>, RecordError> {
        Ok(if self.notices.are_due() {
            let (log, holding) = self.read_log()?;

            self.notices.deliver(&Marks::new(&log, &holding), is_over)
        } else {
            Vec::new()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::Duration;

    use crate::record::Kind;
    use crate::record::Mark;
    use crate::record::OneLine;
    use crate::record::State;
    use crate::testing;
    use crate::testing::Repo;
    use crate::testing::Session;

    /// The state of each record of a mark in the store.
    fn states(store: &Store, alpha: &Subject) -> Vec<State> {
        let log = store.logs(&[alpha.clone()].into()).unwrap().remove(alpha);

        log.unwrap_or_default()
            .whole()
            .unwrap()
            .iter()
            .filter_map(|line| match &line.record.as_ref().unwrap().kind {
                Kind::Contaminated(mark) => Some(mark.state),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn record_adds_only_what_is_new() {
        let repo = Repo::new();
        let store = Store::open(repo.path()).unwrap();
        let (alpha, session) = (
            Subject::parse("alpha").unwrap(),
            Id::parse("local_1").unwrap(),
        );
        let (audience, listeners) = (Text::unknown(), Listeners::default());
        let setting: Setting = Ok(crate::time::parse("2026-12-01T00:00:00Z"));
        let mut recorder = Recorder::new(&store, &listeners, &alpha, &session, &audience, &setting);

        let clean = Session::new(&[&[testing::prompt("m1", 2)]]);
        let stopped = Session::new(&[&[testing::prompt("m1", 2), testing::stopped_reply("m2", 2)]]);
        let call = Evidence {
            message: Text::parse("m1").unwrap(),
            time: Text::unknown(),
            transcript: Text::unknown(),
            kind: crate::name::Slug::CALL,
            extra: crate::record::Extra::default(),
        };

        // The first also says since when sessions are held.
        for (session, call, is_new, marks) in [
            (&clean, None, true, 0),
            (&clean, None, false, 0),
            (&stopped, None, true, 1),
            (&stopped, None, false, 1),
            (&stopped, Some(&call), true, 2),
            (&stopped, Some(&call), false, 2),
        ] {
            let recorded = recorder.record(&session.history(), call).unwrap();

            assert_eq!(recorded.cursor.is_some(), is_new, "{marks}");
            assert_eq!(states(&store, &alpha).len(), marks);
        }
    }

    #[test]
    fn record_goes_by_a_clear_that_came_while_it_waited() {
        let repo = Repo::new();
        let store = Store::open(repo.path()).unwrap();
        let (alpha, session) = (
            Subject::parse("alpha").unwrap(),
            Id::parse("local_1").unwrap(),
        );
        let (audience, listeners) = (Text::unknown(), Listeners::default());
        let setting: Setting = Ok(None);
        let mut recorder = Recorder::new(&store, &listeners, &alpha, &session, &audience, &setting);

        let start = [testing::prompt("m1", 2), testing::stopped_reply("m2", 2)];
        let stopped = Session::new(&[&start]);
        let undone = Session::new(&[&start, &[start[0].clone(), testing::prompt("m3", 2)]]);
        let _ = recorder.record(&stopped.history(), None).unwrap();

        // Somebody clears the mark, and has the store locked for that.
        let locked = store.lock().unwrap();
        let (log, _) = recorder.read_log().unwrap();
        let mark = match &log.whole().unwrap()[0].record.as_ref().unwrap().kind {
            Kind::Contaminated(mark) => Some(mark.clone()),
            _ => None,
        };
        let clear = Mark {
            state: State::Cleared,
            by: OneLine::new(Text::parse("Ada").unwrap()),
            ..mark.unwrap()
        };

        std::thread::scope(|scope| {
            let recorded = scope.spawn(|| recorder.record(&undone.history(), None).unwrap());

            std::thread::sleep(Duration::from_millis(300));
            locked
                .append(&[clear.to_record(&alpha, &audience, Moment::now())])
                .unwrap();

            assert!(recorded.join().unwrap().cursor.is_none());
        });

        assert_eq!(
            states(&store, &alpha),
            [State::Contaminated, State::Cleared]
        );
    }
}
