//! The record that a mark makes. It has nothing of what was said in the session.

use crate::name::Slug;
use crate::name::Subject;
use crate::record::Evidence;
use crate::record::Kind;
use crate::record::Mark;
use crate::record::Record;
use crate::record::State;
use crate::record::Text;
use crate::time::Moment;

impl Mark {
    /// What a mark for this reason is called, for a person.
    pub fn label(reason: &Slug) -> &str {
        if *reason == Slug::REFUSAL {
            "Stopped by the model's safeguards"
        } else {
            reason.as_str()
        }
    }

    /// What the mark is for, as a title.
    pub fn title(&self) -> Text {
        Text::parse(Self::label(&self.reason)).unwrap_or_else(Text::unknown)
    }

    /// What's known of why the session is marked, for whoever has to decide about it.
    fn text(&self) -> &'static str {
        let is_line = |stop: &Evidence| stop.kind == Slug::LINE;
        let is_only_lines = !self.evidence.is_empty() && self.evidence.iter().all(is_line);

        match self.state {
            State::Cleared => "A person cleared the mark.",

            _ if self.reason != Slug::REFUSAL => {
                "This session is marked for what the title says, until a person clears it."
            }

            _ if is_only_lines => {
                "A line of this session's transcripts can't be read, or has no ID. It could be a \
                 reply that the model's safeguards stopped, so it counts as one until a person \
                 clears it."
            }

            State::Contaminated => {
                "A reply or a summary call on this session was stopped by the model's safeguards."
            }

            State::LooksClean => {
                "A reply on this session was stopped by the model's safeguards, and the session \
                 has since been rewound to before it. It stays marked until a person clears it."
            }
        }
    }

    /// The record that the mark is so from `now` on.
    pub fn to_record(&self, subject: &Subject, audience: &Text, now: Moment) -> Record {
        Record::new(
            subject,
            Kind::Contaminated(self.clone()),
            Slug::of_marks(self.session.as_str(), &self.reason),
            self.title(),
            Text::parse(self.text()).unwrap_or_else(Text::unknown),
            audience,
            now,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::record::Extra;
    use crate::record::OneLine;

    fn text(text: &str) -> Text {
        Text::parse(text).unwrap()
    }

    #[test]
    fn to_record_gives_one_that_can_be_read_back() {
        let now = Moment::parse("2026-12-03T00:00:00Z").unwrap();
        let subject = Subject::parse("alpha").unwrap();
        let stop = Evidence {
            message: text("m1"),
            time: text("2026-12-02T12:00:00Z"),
            transcript: text("t1"),
            kind: Slug::REPLY,
            extra: Extra::default(),
        };

        let line = Evidence {
            message: text("t1:104"),
            kind: Slug::LINE,
            ..stop.clone()
        };
        let ada = OneLine::new(text("Ada"));

        for (state, evidence, by, said) in [
            (State::Contaminated, vec![&stop, &line], None, "was stopped"),
            (State::Contaminated, vec![&line], None, "can't be read"),
            (State::LooksClean, vec![&stop], ada.clone(), "rewound"),
            (State::Cleared, vec![&line], ada, "cleared"),
        ] {
            let mark = Mark {
                session: text("local_1"),
                reason: Slug::REFUSAL,
                state,
                evidence: evidence.into_iter().cloned().collect(),
                by,
                lists_all: state == State::Cleared,
            };
            let record = mark.to_record(&subject, &text("team"), now);
            let read = Record::read_stored(record.to_json().as_str().as_bytes()).unwrap();

            assert_eq!(read, record);
            assert_eq!(read.time, now);
            assert_eq!(read.subject, subject);
            assert_eq!(read.audience, text("team"));
            assert_eq!(read.topic.as_str(), "contaminated_refusal_local_1");
            assert_eq!(read.title.as_str(), "Stopped by the model's safeguards");
            assert!(read.text.as_str().contains(said), "{said}");
            assert_eq!(read.kind, Kind::Contaminated(mark));
        }
    }

    #[test]
    fn to_record_says_nothing_of_safeguards_for_another_reason() {
        let mark = Mark {
            session: text("local_1"),
            reason: Slug::parse("leak").unwrap(),
            state: State::Contaminated,
            evidence: Vec::new(),
            by: None,
            lists_all: false,
        };
        let subject = Subject::parse("alpha").unwrap();
        let record = mark.to_record(&subject, &text("team"), Moment::EPOCH);

        assert_eq!(record.title.as_str(), "leak");
        assert_eq!(record.topic.as_str(), "contaminated_leak_local_1");
        assert!(!record.text.as_str().contains("safeguards"));
    }
}
