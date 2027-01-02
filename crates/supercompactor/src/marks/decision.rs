//! What a person decides on a mark: that it no longer holds its session, or that it does.

use chrono::SecondsFormat;
use chrono::TimeDelta;

use crate::holding;
use crate::marks;
use crate::marks::Entry;
use crate::marks::Marks;
use crate::marks::Standing;
use crate::name::Slug;
use crate::name::Subject;
use crate::record::Evidence;
use crate::record::Extra;
use crate::record::Mark;
use crate::record::OneLine;
use crate::record::Record;
use crate::record::State;
use crate::record::Text;
use crate::record::UnreadableRecord;
use crate::time::Moment;

/// What a person can decide.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    /// The mark no longer holds its session, until there's something new.
    Clear,

    /// The mark holds its session, whatever it's for and whenever that was.
    Hold,
}

/// Which mark a person decides on.
#[derive(Clone, Debug)]
pub struct Target {
    pub subject: Subject,
    pub session: Text,

    /// What the mark is for. It can do without if the session has no other that stands.
    pub reason: Option<Slug>,

    /// The digest of it that the person has seen, if that's known.
    pub seen: Option<Text>,

    /// When the latest record was written that the person has seen of it, if that's known.
    pub since: Option<Moment>,
}

/// Who decides, where and when.
#[derive(Clone, Debug)]
pub struct Signature<'a> {
    pub by: OneLine,

    /// The branch that the decision is added to.
    pub branch: &'a str,

    pub now: Moment,
}

/// Why a decision isn't taken.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Undecided {
    #[error("{subject} has no mark on {session} that stands")]
    NoMark { subject: Subject, session: String },

    #[error("{subject} has several marks on {session}, so say which one: {reasons}")]
    Several {
        subject: Subject,
        session: String,
        reasons: String,
    },

    #[error("the mark on {session} has changed: read it again before deciding")]
    Changed { session: String },
}

/// Who may see a record of a mark.
fn audience(entry: &Entry<'_>) -> Text {
    match entry.line.map(|line| &line.record) {
        Some(Ok(record)) => record.audience.clone(),
        Some(Err(UnreadableRecord::Mark { legible, .. })) => legible.audience.clone(),
        Some(Err(_)) | None => Text::unknown(),
    }
}

/// Evidence that isn't in any transcript.
fn evidence(kind: Slug, message: &str, time: Option<&str>) -> Evidence {
    let parse = |text| Text::parse(text).unwrap_or_else(Text::unknown);

    Evidence {
        message: parse(message),
        time: time.map_or_else(Text::unknown, parse),
        transcript: Text::unknown(),
        kind,
        extra: Extra::default(),
    }
}

/// What a clear of the mark with these records lists: all that they do, and each of them that
/// holds the session whatever it lists. One of those has the time that its hold goes by, if that's
/// known.
fn clear(entries: &[Entry<'_>]) -> Vec<Evidence> {
    let standing = Standing::of(entries);

    let records = standing.holding.iter().filter_map(|entry| {
        let digest = entry.holding.as_ref()?;
        let first = standing
            .news(entry)
            .iter()
            .filter_map(|stop| stop.time)
            .min();

        let time = first
            .or(entry.is_readable.then_some(entry.time))
            .map(|time| time.to_rfc3339_opts(SecondsFormat::AutoSi, true));

        Some(evidence(Slug::MARK, digest.as_str(), time.as_deref()))
    });

    marks::listed(entries).into_iter().chain(records).collect()
}

/// What a hold on the mark with these records lists: all that they do, and itself by this name.
fn hold(entries: &[Entry<'_>], name: &str, now: Moment) -> Vec<Evidence> {
    let hold = evidence(Slug::HOLD, name, Some(&now.to_string()));

    marks::listed(entries).into_iter().chain([hold]).collect()
}

/// When to say that a decision was written, so that it comes after `latest` even if this machine's
/// clock is behind. The Python goes by the time alone, and by the branches' names if that's the
/// same. And no two holds on a branch can have the same name.
fn written_after(latest: &Entry<'_>, now: Moment) -> Moment {
    Moment::new(latest.time + TimeDelta::seconds(1))
        .filter(|_| now.time() <= latest.time)
        .unwrap_or(now)
}

impl<'a> Marks<'a> {
    /// The records of the one mark that `target` can mean, and the latest of them.
    fn find(&self, target: &Target) -> Result<(&[Entry<'a>], &Entry<'a>), Undecided> {
        let Target {
            subject,
            session,
            reason,
            seen,
            since,
        } = target;

        let standing: Vec<(&[Entry<'a>], &Entry<'a>)> = self
            .of(session)
            .filter_map(|entries| Some((entries, entries.last()?)))
            .filter(|(_, latest)| {
                reason
                    .as_ref()
                    .is_none_or(|reason| *reason == latest.mark.reason)
            })
            .filter(|(entries, _)| !Standing::of(entries).is_cleared())
            .collect();

        let (entries, latest) = match standing.as_slice() {
            [] => Err(Undecided::NoMark {
                subject: subject.clone(),
                session: session.as_str().to_owned(),
            }),

            [one] => Ok(*one),

            several => {
                let reasons: Vec<&str> = several
                    .iter()
                    .map(|(_, latest)| latest.mark.reason.as_str())
                    .collect();

                Err(Undecided::Several {
                    subject: subject.clone(),
                    session: session.as_str().to_owned(),
                    reasons: reasons.join(", "),
                })
            }
        }?;

        let is_as_seen = seen
            .as_ref()
            .is_none_or(|seen| seen.as_str() == marks::digest_all(entries))
            && (since.is_none() || *since == Moment::new(latest.time));

        if is_as_seen {
            Ok((entries, latest))
        } else {
            Err(Undecided::Changed {
                session: session.as_str().to_owned(),
            })
        }
    }

    /// The records to add for this decision. The log has to be one that can be read in full. A
    /// clear covers all that's known of the mark, and a hold keeps it.
    pub fn decide(
        &self,
        target: &Target,
        decision: Decision,
        signature: Signature<'_>,
    ) -> Result<Vec<Record>, Undecided> {
        let Signature { by, branch, now } = signature;
        let (entries, latest) = self.find(target)?;
        let written = written_after(latest, now);

        let (state, evidence) = match decision {
            Decision::Clear => (State::Cleared, clear(entries)),
            Decision::Hold => {
                let name = marks::name_hold(written, &by, branch);

                (marks::state(entries), hold(entries, &name, now))
            }
        };

        let mark = Mark {
            session: latest.mark.session.clone(),
            reason: latest.mark.reason.clone(),
            state,
            evidence,
            by: Some(by),
            lists_all: decision == Decision::Clear,
        };

        let subject = &target.subject;
        let audience = audience(latest);

        let switch_on = self
            .unrecorded_switch_on()
            .map(|set| holding::to_record(subject, set, &audience, now));

        Ok(switch_on
            .into_iter()
            .chain([mark.to_record(subject, &audience, written)])
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::slice;
    use std::sync::LazyLock;

    use chrono::DateTime;

    use crate::holding::Holding;
    use crate::log::Log;
    use crate::log::OfBranch;
    use crate::marks::Hold;
    use crate::marks::Verdict;
    use crate::record::Kind;
    use crate::testing;

    /// That marked sessions are held from noon on.
    static NOON: LazyLock<Holding> =
        LazyLock::new(|| testing::holding(DateTime::from_timestamp(1_796_126_400, 0)));

    /// That they never are, as far as anything but the log says.
    static NEVER: Holding = Holding::NEVER;

    fn text(text: &str) -> Text {
        Text::parse(text).unwrap()
    }

    /// This time of the day, as a log has it.
    fn at(time: &str) -> String {
        format!("2026-12-01T{time}:00Z")
    }

    fn moment(time: &str) -> Moment {
        Moment::parse(&at(time)).unwrap()
    }

    /// The JSON of a stopped reply at this time.
    fn stop(message: &str, time: &str) -> String {
        format!(r#"{{"message":"{message}","time":"{time}","transcript":"t-1"}}"#)
    }

    /// The JSON of a mark's record that lists these stops, with the rest of its fields.
    fn mark(time: &str, stops: &str, more: &str) -> String {
        format!(
            concat!(
                r#"{{"time":"{}","subject":"alpha","type":"contaminated","topic":"stopped""#,
                r#","title":"Stopped","text":"A reply.","audience":"family","session":"local_1""#,
                r#","reason":"refusal","state":"contaminated","evidence":[{}]{}}}"#
            ),
            time, stops, more,
        )
    }

    /// What each branch has of a log.
    type Branches<'a> = Vec<&'a [String]>;

    /// The marks in a log that has these lines on each branch.
    fn marks_on(branches: &[&[String]], holding: &'static Holding) -> Marks<'static> {
        let of_branches = branches
            .iter()
            .enumerate()
            .map(|(i, lines)| OfBranch {
                name: format!("branch {i}").into(),
                contents: Ok(lines.join("\n").into_bytes()),
            })
            .collect();

        // The marks borrow the log, and a test can do without getting its memory back.
        Marks::new(Box::leak(Box::new(Log::new(of_branches))), holding)
    }

    fn target() -> Target {
        Target {
            subject: Subject::parse("alpha").unwrap(),
            session: text("local_1"),
            reason: None,
            seen: None,
            since: None,
        }
    }

    /// Ada's, on this branch and at this time.
    fn sign<'a>(branch: &'a str, time: &str) -> Signature<'a> {
        Signature {
            by: OneLine::new(text("Ada")).unwrap(),
            branch,
            now: moment(time),
        }
    }

    fn decide_on(
        marks: &Marks<'_>,
        target: &Target,
        decision: Decision,
        time: &str,
    ) -> Result<Vec<Record>, Undecided> {
        marks.decide(target, decision, sign("laptop", time))
    }

    /// What's decided at `time` on the mark that's on these branches, as lines of a log.
    fn decide(branches: &[&[String]], decision: Decision, time: &str) -> Vec<String> {
        decide_on(&marks_on(branches, &NEVER), &target(), decision, time)
            .unwrap()
            .iter()
            .map(|record| record.to_json().as_str().to_owned())
            .collect()
    }

    fn is_held(branches: &[&[String]]) -> bool {
        let marks = marks_on(branches, &NOON);

        matches!(marks.judge(&text("local_1")), Verdict::Held { .. })
    }

    fn holds(branches: &[&[String]]) -> Vec<Hold> {
        marks_on(branches, &NOON).holds(&text("local_1"))
    }

    /// Logs of a mark that holds its session if that began at noon, each by what does it.
    fn held() -> Vec<(&'static str, Vec<String>)> {
        let old = stop("m-1", &at("09:00"));
        let new = stop("m-2", &at("13:00"));
        let by = r#","by":"Ada""#;
        let broken = r#","by":7"#;

        vec![
            ("a stop", vec![mark(&at("13:30"), &new, "")]),
            (
                "two machines' stops",
                vec![
                    mark(&at("13:30"), &new, ""),
                    mark(&at("13:40"), &stop("m-3", &at("13:10")), ""),
                ],
            ),
            (
                "a stop without a time",
                vec![mark(&at("13:30"), &stop("m-4", "?"), "")],
            ),
            (
                "a person, without listing itself",
                vec![mark(&at("13:30"), &old, by)],
            ),
            (
                "a person, after a scan",
                vec![mark(&at("09:30"), &old, ""), mark(&at("13:30"), &old, by)],
            ),
            ("a person, for no stop", vec![mark(&at("13:30"), "", by)]),
            (
                "a record that can't be read",
                vec![mark(&at("13:30"), &old, broken)],
            ),
            (
                "a record that can't be read, without a stop",
                vec![mark(&at("13:30"), "", broken)],
            ),
            (
                "a record that can't be read, nor its time",
                vec![mark("?", &old, broken)],
            ),
            (
                "a record that can't be read, nor its time, without a stop",
                vec![mark("?", "", broken)],
            ),
            (
                "a record that can't be read, nor its time, after one that can",
                vec![mark(&at("09:30"), &old, ""), mark("?", "", broken)],
            ),
            ("a hold", {
                let mut log = vec![mark(&at("09:30"), &old, "")];
                log.extend(decide(&[&log], Decision::Hold, "13:30"));

                log
            }),
        ]
    }

    /// The same log, which has the mark after any record on another branch. A clock was ahead, and
    /// set back before the mark was made.
    fn after_all(log: &[String]) -> Vec<String> {
        let other = mark(&at("23:00"), "", "").replace("local_1", "local_2");

        [&[other], log].concat()
    }

    /// Each way that the branches can have a mark's records and what ends it: on one branch or on
    /// two, in either order.
    fn arrange<'a>(
        log: &'a [String],
        late: &'a [String],
        cleared: &'a [String],
        both: &'a [String],
    ) -> [Branches<'a>; 3] {
        [vec![both], vec![log, cleared], vec![late, cleared]]
    }

    #[test]
    fn decide_to_clear_ends_whatever_holds() {
        for (name, log) in held() {
            let late = after_all(&log);

            assert!(is_held(&[&log]), "{name}");

            for time in ["11:00", "15:00"] {
                let cleared = decide(&[&log], Decision::Clear, time);
                let both = [&log[..], &cleared].concat();

                for branches in arrange(&log, &late, &cleared, &both) {
                    assert!(!is_held(&branches), "{name}");
                }
            }
        }
    }

    /// What was recorded during a hold stays out of view, so clearing it mustn't change when that
    /// was.
    #[test]
    fn decide_to_clear_keeps_when_it_held() {
        for (name, log) in held() {
            let late = after_all(&log);
            let before = holds(&[&log]);

            // When it was last recorded, if that can be read.
            let recorded =
                (!log[log.len() - 1].starts_with(r#"{"time":"?""#)).then(|| moment("13:30").time());

            for time in ["11:00", "15:00"] {
                let cleared = decide(&[&log], Decision::Clear, time);
                let both = [&log[..], &cleared].concat();

                // The clear alone says it too, as the branch with the rest can be missing.
                let alone: Branches<'_> = vec![&cleared];

                for branches in arrange(&log, &late, &cleared, &both)
                    .into_iter()
                    .chain([alone])
                {
                    let after = holds(&branches);

                    assert_eq!(after.len(), 1, "{name}");
                    assert_eq!(after[0].start, before[0].start, "{name}");
                    assert!(after[0].end.is_some() && after[0].end >= recorded, "{name}");
                }
            }
        }
    }

    /// A clear can be from a machine that has yet to hear of what another one recorded, even if
    /// that seems to be from before.
    #[test]
    fn decide_to_clear_leaves_what_it_has_not_seen() {
        let log = [mark(&at("13:30"), &stop("m-1", &at("13:00")), "")];
        let cleared = decide(&[&log], Decision::Clear, "15:00");

        let both = [&log, &cleared[..]].concat();
        let is_held_by = |more: &[String]| is_held(&[&both, more]);

        assert!(!is_held_by(&[]));
        assert!(is_held_by(&decide(&[&log], Decision::Hold, "14:00")));

        let old = stop("m-1", &at("13:00"));

        for unseen in [
            mark(&at("14:00"), &stop("m-2", &at("13:10")), ""),
            mark(&at("14:00"), &old, r#","by":"Bo""#),
            mark(&at("14:00"), &old, r#","by":7"#),
            mark("?", "", r#","by":7"#),
        ] {
            assert!(is_held_by(slice::from_ref(&unseen)), "{unseen}");

            // It was added to the same branch while the person was deciding.
            let between = [&log[..], &[unseen], &cleared].concat();

            assert!(is_held(&[&between]), "{between:?}");
        }
    }

    /// The Python's clears can't list a record, so those go by what came later: on the same
    /// branch, or by its time.
    #[test]
    fn decide_to_clear_covers_a_record_it_cant_list_in_an_earlier_version() {
        let old = stop("m-1", &at("13:00"));
        let held = [mark(&at("14:00"), &old, r#","by":"Bo""#)];

        let clear = |time: &str| {
            let clear = mark(&at(time), &old, r#","by":"Ada""#);

            [clear.replace(r#""contaminated","e"#, r#""cleared","e"#)]
        };

        assert!(!is_held(&[&held, &clear("15:00")]));
        assert!(is_held(&[&held, &clear("13:50")]));
        assert!(!is_held(&[&[&held[..], &clear("13:50")].concat()]));
    }

    /// The record after it can be from a version that carries on all that the clear lists.
    #[test]
    fn decide_to_clear_covers_it_for_good() {
        for (name, mut log) in held() {
            log.insert(0, mark(&at("09:30"), &stop("m-1", &at("09:00")), ""));
            log.extend(decide(&[&log], Decision::Clear, "15:00"));
            let before = holds(&[&log]);

            let later = log[log.len() - 1]
                .replace(r#""cleared""#, r#""contaminated""#)
                .replace(r#","by":"Ada""#, "")
                .replacen(&at("15:00"), &at("16:00"), 1);
            log.push(later);

            assert!(!is_held(&[&log]), "{name}");
            assert_eq!(holds(&[&log]), before, "{name}");
        }
    }

    #[test]
    fn decide_to_hold_adds_itself_to_what_the_mark_lists() {
        let mut log = vec![mark(&at("09:30"), &stop("m-1", &at("09:00")), "")];

        // The second one is in the same second.
        for holds in 1..=2 {
            log.extend(decide(&[&log], Decision::Hold, "13:30"));

            let record = Record::read_stored(log[log.len() - 1].as_bytes()).unwrap();
            let Kind::Contaminated(mark) = record.kind else {
                panic!("a hold is a record of a mark");
            };

            let listed: Vec<(&str, &str)> = mark
                .evidence
                .iter()
                .map(|item| (item.kind.as_str(), item.time.as_str()))
                .collect();

            let count = |kind: &str, time: &str| {
                let is_it = |item: &&(&str, &str)| **item == (kind, &at(time));

                listed.iter().filter(is_it).count()
            };

            assert_eq!(listed.len(), 1 + holds);
            assert_eq!(count("reply", "09:00"), 1);
            assert_eq!(count("hold", "13:30"), holds);
        }
    }

    /// Each is on a machine that has yet to hear of the other. If the mark is from a clock that's
    /// ahead of both, they're written in the same second whenever they were.
    #[test]
    fn decide_to_hold_is_told_from_one_on_another_machine() {
        let log = [mark(&at("13:30"), &stop("m-1", &at("09:00")), "")];
        let marks = marks_on(&[&log], &NEVER);

        let hold = |branch: &str, time: &str| {
            let held = marks.decide(&target(), Decision::Hold, sign(branch, time));

            [&log[..], &[held.unwrap()[0].to_json().as_str().to_owned()]].concat()
        };

        for (first, second) in [("10:30", "10:40"), ("14:00", "14:00")] {
            let (laptop, studio) = (hold("laptop", first), hold("studio", second));
            let cleared = [&laptop[..], &decide(&[&laptop], Decision::Clear, "15:00")].concat();

            assert!(!is_held(&[&cleared]), "{first}");
            assert!(is_held(&[&cleared, &studio]), "{first}");
        }
    }

    /// An earlier version's hold lists the holds from before, but not itself. Here it's from the same
    /// second as another one, by somebody with a similar name.
    #[test]
    fn decide_to_clear_tells_a_hold_from_another_persons() {
        let log = mark(&at("09:30"), &stop("m-1", &at("09:00")), "");
        let hold = decide(&[slice::from_ref(&log)], Decision::Hold, "13:30").remove(0);

        let lists_other = hold.replace("Ada on laptop", "Ada on call on laptop");
        let other = lists_other.replace(r#""by":"Ada""#, r#""by":"Ada on call""#);
        let seen = [log, other];
        let cleared = [&seen[..], &decide(&[&seen], Decision::Clear, "14:00")].concat();

        assert!(!is_held(&[&cleared]));
        assert!(is_held(&[&cleared, &[lists_other]]));
    }

    /// The Python goes by the latest record, so a decision has to be that even if the clock of the
    /// machine with the mark is ahead. What's hidden still starts by when the person decided.
    #[test]
    fn decide_writes_a_record_that_comes_after_the_mark() {
        let log = [mark(&at("13:30"), &stop("m-1", &at("13:00")), "")];

        for (now, written, start) in [
            ("10:30", "2026-12-01T13:30:01Z", "09:30"),
            ("13:30", "2026-12-01T13:30:01Z", "12:00"),
            ("13:31", "2026-12-01T13:31:00Z", "12:00"),
        ] {
            for decision in [Decision::Clear, Decision::Hold] {
                let decided = decide(&[&log], decision, now);
                let record = Record::read_stored(decided[0].as_bytes()).unwrap();

                assert_eq!(record.time.to_string(), written);
            }

            let held = [&log[..], &decide(&[&log], Decision::Hold, now)].concat();

            assert!(held[1].contains(&format!(r#""message":"{written} Ada on laptop""#)));
            assert_eq!(holds(&[&held])[0].start, moment(start).time());
        }
    }

    /// An earlier version's clear lists what the latest record does, and its hold lists no hold of
    /// its own.
    #[test]
    fn decide_to_hold_works_with_an_earlier_versions_records() {
        let mut log = vec![mark(&at("09:30"), &stop("m-1", &at("09:00")), "")];
        log.extend(decide(&[&log], Decision::Hold, "13:30"));

        // The clock of the machine that cleared it is behind.
        let clear = log[1]
            .replace(r#""contaminated","e"#, r#""cleared","e"#)
            .replacen(&at("13:30"), &at("13:20"), 1);
        let hold = log[1].replacen(&at("13:30"), &at("14:00"), 1);

        assert!(!is_held(&[&log, slice::from_ref(&clear)]));

        log.push(hold);

        assert!(is_held(&[&log, slice::from_ref(&clear)]));
    }

    /// That goes for a stop from before marked sessions were held, for a scan that comes after it,
    /// and for a clear that misses it.
    #[test]
    fn decide_to_hold_lasts_until_a_clear_lists_it() {
        let old = stop("m-1", &at("09:00"));
        let mut log = vec![mark(&at("09:30"), &old, "")];

        assert!(!is_held(&[&log]));

        // Even one that was decided before then.
        let early = decide(&[&log], Decision::Hold, "11:00");

        assert!(is_held(&[&log, &early]));

        log.extend(decide(&[&log], Decision::Hold, "13:30"));

        assert!(is_held(&[&log]));
        assert_eq!(holds(&[&log])[0].start, moment("08:00").time());
        assert!(is_held(&[&[log[1].replace(r#","by":"Ada""#, "")]]));

        let missing =
            mark(&at("14:00"), &old, "").replace(r#""contaminated","e"#, r#""cleared","e"#);
        log.push(missing);

        assert!(is_held(&[&log]));

        // In the same second as the first one.
        log.extend(decide(&[&log], Decision::Hold, "13:30"));
        log.extend(decide(&[&log], Decision::Clear, "15:00"));

        assert!(!is_held(&[&log]));
    }

    #[test]
    fn decide_says_who_did_it_and_keeps_the_rest() {
        let stopped = mark(&at("09:30"), &stop("m-1", &at("09:00")), "");
        let clean = stopped.replace(r#""contaminated","e"#, r#""looks_clean","e"#);
        let leak = stopped.replace("refusal", "leak");
        let broken = mark("?", "", r#","by":7"#);

        for (log, decision, state, reason) in [
            (&stopped, Decision::Clear, State::Cleared, "refusal"),
            (&stopped, Decision::Hold, State::Contaminated, "refusal"),
            (&clean, Decision::Hold, State::LooksClean, "refusal"),
            (&leak, Decision::Clear, State::Cleared, "leak"),
            (&broken, Decision::Hold, State::Contaminated, "refusal"),
        ] {
            let decided = decide(&[slice::from_ref(log)], decision, "13:30");
            let record = Record::read_stored(decided[0].as_bytes()).unwrap();

            assert_eq!(decided.len(), 1);
            assert_eq!(record.time, moment("13:30"));
            assert_eq!(record.audience, text("family"));

            let Kind::Contaminated(mark) = record.kind else {
                panic!("{log}");
            };

            assert_eq!(mark.session, text("local_1"));
            assert_eq!(mark.reason.as_str(), reason);
            assert_eq!(mark.state, state);
            assert_eq!(mark.by.unwrap().as_str(), "Ada");
        }
    }

    #[test]
    fn decide_saves_the_switch_on_if_the_log_lacks_it() {
        let marks = marks_on(&[&[mark(&at("13:30"), "", "")]], &NOON);
        let records = decide_on(&marks, &target(), Decision::Clear, "14:00").unwrap();

        let kinds: Vec<&str> = records
            .iter()
            .map(|record| record.kind.record_type().name())
            .collect();

        assert_eq!(kinds, ["holding", "contaminated"]);
        assert_eq!(
            records[0].kind,
            Kind::Holding {
                enforce_from: moment("12:00")
            }
        );
        assert_eq!(records[0].audience, text("family"));
    }

    #[test]
    fn decide_needs_one_mark_that_is_as_it_was_seen() {
        let stopped = mark(&at("13:30"), "", "");
        let both = [stopped.clone(), stopped.replace("refusal", "leak")];
        let one = slice::from_ref(&stopped);
        let cleared = [one, &decide(&[one], Decision::Clear, "14:00")].concat();

        let refusal = |log: &[String], reason: Option<&str>, since: Option<&str>| {
            let target = Target {
                reason: reason.and_then(Slug::parse),
                since: since.map(moment),
                ..target()
            };

            decide_on(&marks_on(&[log], &NEVER), &target, Decision::Clear, "15:00")
                .err()
                .map(|error| error.to_string())
        };

        let nothing = Some("alpha has no mark on local_1 that stands".to_owned());

        assert_eq!(refusal(&[], None, None), nothing);
        assert_eq!(refusal(&cleared, None, None), nothing);
        assert_eq!(refusal(one, Some("leak"), None), nothing);

        assert_eq!(
            refusal(&both, None, None).as_deref(),
            Some("alpha has several marks on local_1, so say which one: leak, refusal")
        );
        assert_eq!(refusal(&both, Some("leak"), None), None);

        assert_eq!(refusal(one, None, Some("13:30")), None);
        assert_eq!(
            refusal(one, None, Some("13:29")).as_deref(),
            Some("the mark on local_1 has changed: read it again before deciding")
        );
        assert!(refusal(one, None, Some("13:31")).is_some());
    }

    /// Another machine can have recorded something earlier that turns up only now, which leaves the
    /// time of the latest record as it was.
    #[test]
    fn decide_needs_the_records_that_the_person_has_seen() {
        let seen = [mark(&at("13:30"), &stop("m-1", &at("13:00")), "")];
        let marks = marks_on(&[&seen], &NOON);
        let digest = marks.overviews().remove(0).digest;

        let is_decided = |branches: &[&[String]]| {
            let target = Target {
                seen: Text::parse(&digest),
                since: Some(moment("13:30")),
                ..target()
            };
            let marks = marks_on(branches, &NOON);

            [Decision::Clear, Decision::Hold]
                .map(|decision| decide_on(&marks, &target, decision, "15:00").is_ok())
        };

        let unseen = [mark(&at("13:20"), &stop("m-2", &at("13:10")), "")];
        let other = [seen[0].replace("local_1", "local_2")];

        assert_eq!(is_decided(&[&seen]), [true, true]);
        assert_eq!(is_decided(&[&seen, &unseen]), [false, false]);

        // Neither another session's mark nor the same record on another branch is news.
        assert_eq!(is_decided(&[&other, &seen, &seen]), [true, true]);
    }
}
