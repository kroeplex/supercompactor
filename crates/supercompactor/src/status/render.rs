//! How subjects stand, as JSON for a program and as a table for a person.

use chrono::DateTime;
use chrono::Utc;

use crate::history::work::Awaited;
use crate::json::Builder;
use crate::json::Json;
use crate::line::text;
use crate::listing::Names;
use crate::record::State;
use crate::status::Condition;
use crate::status::Status;
use crate::time::Moment;

/// The columns of the table.
const COLUMNS: [&str; 9] = [
    "subject",
    "state",
    "since",
    "driven",
    "watching",
    "last turn end",
    "cursor at",
    "oldest unread",
    "last record",
];

/// How many characters are shown of each thing that a session waits on.
const DETAIL: usize = 200;

impl Condition {
    fn name(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Failing => "failing",
            Self::Behind => "behind",
            Self::Unknown => "unknown",
            Self::Ok => "ok",
        }
    }
}

fn describe(awaited: &Awaited) -> String {
    let detail = text::cut(&awaited.detail.text.blank(), DETAIL);

    format!("{}: {detail}", awaited.tool)
}

fn optional(text: Option<&str>) -> Json {
    text.map_or_else(Json::null, Json::text)
}

/// This time to the second, as the store's records have theirs.
fn render_time(time: Option<DateTime<Utc>>) -> Json {
    let time = time.and_then(Moment::new).map(|time| time.to_string());

    optional(time.as_deref())
}

impl Status {
    /// When its session's last turn ended, when the last message that was read was written, and
    /// when the oldest turn ended that wasn't read.
    fn read_times(&self) -> [Option<DateTime<Utc>>; 3] {
        self.times.as_ref().map_or([None; 3], |times| {
            [times.last_turn_end, times.message, times.oldest_unread]
        })
    }

    /// The JSON of the subject's status. `flags`, `note`, `summarizer`, `context` and `roll` are
    /// only there for programs that know earlier versions.
    pub fn to_json(&self) -> Json {
        let driving = self.driving.as_ref();
        let note = self.notes.join("; ");
        let step = self.work.step.as_ref().map(|step| step.text.blank());
        let waits_on = self.work.waits_on.iter();

        let times = self.read_times().map(render_time);

        let marks = self
            .marks
            .iter()
            .map(|mark| mark.to_json(Some(&self.subject), Names::Current));

        let joined = self.joined_marks();
        let flags = joined.iter().map(|mark| {
            let mut json = Builder::default();
            mark.add_to(&mut json, Names::Early);
            json.add("unreadable", &Json::boolean(mark.overview.is_unreadable));

            json.finish()
        });

        let mut json = Builder::default();
        json.text("subject", self.subject.as_str());
        json.text("state", self.condition.name());
        json.add("since", &render_time(self.since));
        json.add(
            "watching",
            &driving.map_or_else(Json::null, |driving| Json::boolean(driving.is_running)),
        );
        json.add(
            "session",
            &optional(driving.and_then(|driving| driving.session.as_deref())),
        );
        json.add("held", &self.is_held.map_or_else(Json::null, Json::boolean));
        json.add(
            "summarizer",
            &optional(driving.and_then(|driving| driving.summarizer.as_deref())),
        );

        for (name, time) in ["last_turn_end", "cursor_at", "oldest_unread"]
            .iter()
            .zip(&times)
        {
            json.add(name, time);
        }

        json.add(
            "last_record",
            &optional(self.last_record.map(|time| time.to_string()).as_deref()),
        );
        json.add("context", &Json::null());
        json.add("roll", &Json::boolean(false));
        json.add(
            "note",
            &optional(Some(note.as_str()).filter(|note| !note.is_empty())),
        );
        json.add(
            "notes",
            &Json::array(self.notes.iter().map(|note| Json::text(note))),
        );
        json.add(
            "driven",
            &Json::boolean(driving.is_some_and(|driving| driving.is_driven)),
        );
        json.add(
            "error",
            &optional(driving.and_then(|driving| driving.error.as_deref())),
        );
        json.add("open_step", &optional(step.as_deref()));
        json.add(
            "waits_on",
            &Json::array(waits_on.map(|awaited| Json::text(&describe(awaited)))),
        );
        json.add("marks", &Json::array(marks));
        json.add("flags", &Json::array(flags));

        json.finish()
    }

    /// The subject's line of the table.
    fn to_row(&self) -> [String; COLUMNS.len()] {
        let driving = self.driving.as_ref();
        let answer = |is_so| if is_so { "yes" } else { "no" };
        let [last_turn_end, cursor_at, oldest_unread] = self.read_times();
        let last_record = self.last_record.map(Moment::time);

        let time = |time: Option<DateTime<Utc>>| {
            time.map_or_else(
                || "-".to_owned(),
                |time| time.format("%m-%d %H:%MZ").to_string(),
            )
        };

        [
            self.subject.as_str().to_owned(),
            self.condition.name().to_owned(),
            time(self.since),
            answer(driving.is_some_and(|driving| driving.is_driven)).to_owned(),
            driving
                .map_or("?", |driving| answer(driving.is_running))
                .to_owned(),
            time(last_turn_end),
            time(cursor_at),
            time(oldest_unread),
            time(last_record),
        ]
    }

    /// What a person has to know besides the subject's line, each on a line of its own.
    fn describe(&self) -> Vec<String> {
        let joined = self.joined_marks();
        let standing = joined
            .iter()
            .filter(|mark| mark.overview.state != State::Cleared);

        let marks = standing.map(|mark| {
            format!(
                "marked ({}): session {}, {}",
                mark.describe(Names::Current),
                mark.overview.session.as_str(),
                mark.describe_evidence()
            )
        });

        let error = self
            .driving
            .as_ref()
            .and_then(|driving| driving.error.clone());
        let notes = Some(self.notes.join("; ")).filter(|notes| !notes.is_empty());

        let step = self.work.step.as_ref().map(|step| {
            let waits: Vec<String> = self.work.waits_on.iter().map(describe).collect();

            let waits = if waits.is_empty() {
                "nothing".to_owned()
            } else {
                waits.join("; ")
            };

            format!(
                "left in progress: {} (waiting on: {waits})",
                step.text.blank()
            )
        });

        marks
            .chain(error)
            .chain(notes)
            .chain(step)
            .map(|note| format!("{}: {note}", self.subject.as_str()))
            .collect()
    }
}

/// A table with a line for each subject, and below it, what else there is to know.
pub fn to_table(statuses: &[Status]) -> String {
    let header = COLUMNS.map(str::to_owned);

    let rows: Vec<[String; COLUMNS.len()]> = [header]
        .into_iter()
        .chain(statuses.iter().map(Status::to_row))
        .collect();

    let widths: Vec<usize> = (0..COLUMNS.len())
        .map(|column| {
            rows.iter()
                .map(|row| row[column].chars().count())
                .max()
                .unwrap_or_default()
        })
        .collect();

    let lines = rows.iter().map(|row| {
        let cells: Vec<String> = row
            .iter()
            .zip(&widths)
            .map(|(cell, width)| format!("{cell:width$}"))
            .collect();

        cells.join("  ").trim_end().to_owned()
    });

    let notes: Vec<String> = statuses.iter().flat_map(Status::describe).collect();
    let gap = (!notes.is_empty()).then(String::new);

    lines
        .chain(gap)
        .chain(notes)
        .map(|line| line + "\n")
        .collect()
}
