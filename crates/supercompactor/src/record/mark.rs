//! The record that a mark makes. It has nothing of what was said in the session.

use crate::name::Slug;
use crate::name::Subject;
use crate::record::Kind;
use crate::record::Mark;
use crate::record::Record;
use crate::record::State;
use crate::record::Text;
use crate::time::Moment;

impl Mark {
    /// What the mark is for, as a title.
    pub fn title(&self) -> Text {
        let title = if self.reason == Slug::REFUSAL {
            "Stopped by the model's safeguards"
        } else {
            self.reason.as_str()
        };

        Text::parse(title).unwrap_or_else(Text::unknown)
    }

    /// The record that the mark is so from `now` on.
    pub fn to_record(&self, subject: &Subject, audience: &Text, now: Moment) -> Record {
        let text = match self.state {
            State::Contaminated => {
                "A reply or a summary call on this session was stopped by the model's safeguards."
            }
            State::LooksClean => {
                "A reply on this session was stopped by the model's safeguards, and the session \
                 has since been rewound to before it. It stays marked until a person clears it."
            }
            State::Cleared => "A person cleared the mark.",
        };

        Record {
            topic: Slug::of_marks(self.session.as_str(), &self.reason),
            title: self.title(),
            text: Text::parse(text).unwrap_or_else(Text::unknown),
            ..Record::new(subject, Kind::Contaminated(self.clone()), audience, now)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::record::Evidence;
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

        for (state, by, said) in [
            (State::Contaminated, None, "was stopped"),
            (State::LooksClean, OneLine::new(text("Ada")), "rewound"),
            (State::Cleared, OneLine::new(text("Ada")), "cleared"),
        ] {
            let mark = Mark {
                session: text("local_1"),
                reason: Slug::REFUSAL,
                state,
                evidence: vec![stop.clone()],
                by,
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
}
