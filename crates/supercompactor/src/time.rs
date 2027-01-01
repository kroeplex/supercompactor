//! Times as Python's `datetime.fromisoformat` reads them: most of ISO 8601, such as
//! `2026-12-01T12:00:00.123Z`, `20261201T1200+0530` and `2026-W49-2`.

use std::fmt;

use chrono::DateTime;
use chrono::Datelike as _;
use chrono::Days;
use chrono::NaiveDate;
use chrono::NaiveDateTime;
use chrono::NaiveTime;
use chrono::SubsecRound as _;
use chrono::TimeDelta;
use chrono::Utc;
use chrono::Weekday;

/// The number that `text` is, or `None` if it isn't this many digits.
fn number(text: &[u8], length: usize) -> Option<u32> {
    let is_number = text.len() == length && text.iter().all(u8::is_ascii_digit);

    is_number.then(|| std::str::from_utf8(text).ok()?.parse().ok())?
}

/// How long the date at the start of `text` is. One character parts it from the time.
fn date_length(text: &[u8]) -> usize {
    let digits = text
        .iter()
        .skip(7)
        .take_while(|byte| byte.is_ascii_digit())
        .count();

    match text {
        // A digit follows the hyphen's own, so the hyphen is what parts a week from an hour.
        [_, _, _, _, b'-', b'W', _, _, b'-', _, after, ..] if after.is_ascii_digit() => 8,
        [_, _, _, _, b'-', b'W', _, _, b'-', ..] => 10,
        [_, _, _, _, b'-', b'W', ..] => 8,
        [_, _, _, _, b'-', ..] => 10,

        // The digits after a week are its day, or what parts it from a time of whole pairs.
        [_, _, _, _, b'W', ..] if digits == 0 || (digits > 1 && digits % 2 == 1) => 7,
        _ => 8,
    }
}

/// The date that `text` is: `YYYY-MM-DD` or `YYYY-Www[-D]`, or either without hyphens.
fn date(text: &[u8]) -> Option<NaiveDate> {
    let (year, rest) = text.split_at_checked(4)?;
    let year = i32::try_from(number(year, 4)?).ok()?;
    let hyphen: &[u8] = if rest.starts_with(b"-") { b"-" } else { b"" };
    let rest = rest.strip_prefix(hyphen)?;

    if let Some(week) = rest.strip_prefix(b"W") {
        let (week, day) = week.split_at_checked(2)?;

        let day = if day.is_empty() {
            1
        } else {
            number(day.strip_prefix(hyphen)?, 1)?
        };

        let weekday = Weekday::try_from(u8::try_from(day.checked_sub(1)?).ok()?).ok()?;

        NaiveDate::from_isoywd_opt(year, number(week, 2)?, weekday)
    } else {
        let (month, day) = rest.split_at_checked(2)?;

        NaiveDate::from_ymd_opt(
            year,
            number(month, 2)?,
            number(day.strip_prefix(hyphen)?, 2)?,
        )
    }
}

/// The microseconds that a fraction's digits give. Those past the sixth are cut.
fn microseconds(digits: &[u8]) -> Option<u32> {
    let digits = std::str::from_utf8(digits).ok()?;
    let is_number = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());

    is_number.then(|| number(format!("{digits:0<6.6}").as_bytes(), 6))?
}

/// The hours, minutes, seconds and microseconds that `text` is: `HH[:MM[:SS[.ffffff]]]`, or
/// that without colons.
fn clock(text: &[u8]) -> Option<[u32; 4]> {
    let mark = text.iter().position(|byte| matches!(byte, b'.' | b','));
    let (whole, fraction) = text.split_at(mark.unwrap_or(text.len()));

    let pairs: Vec<&[u8]> = if whole.get(2) == Some(&b':') {
        whole.split(|byte| *byte == b':').collect()
    } else {
        whole.chunks(2).collect()
    };

    let numbers: Option<Vec<u32>> = pairs.into_iter().map(|pair| number(pair, 2)).collect();

    match (numbers?.as_slice(), fraction) {
        ([hours], b"") => Some([*hours, 0, 0, 0]),
        ([hours, minutes], b"") => Some([*hours, *minutes, 0, 0]),
        ([hours, minutes, seconds], b"") => Some([*hours, *minutes, *seconds, 0]),
        ([hours, minutes, seconds], [_, digits @ ..]) => {
            Some([*hours, *minutes, *seconds, microseconds(digits)?])
        }
        _ => None,
    }
}

/// How far from UTC an offset such as `+05:30` is, without its sign: less than a day.
fn offset(text: &[u8]) -> Option<TimeDelta> {
    let [hours, minutes, seconds, microseconds] = clock(text)?;

    let offset = TimeDelta::seconds(i64::from(hours * 3600 + minutes * 60 + seconds))
        + TimeDelta::microseconds(i64::from(microseconds));

    (offset < TimeDelta::days(1)).then_some(offset)
}

/// The time of day that `text` is, and how far from UTC its offset puts it, if it has one.
fn time_of_day(text: &[u8]) -> Option<([u32; 4], Option<TimeDelta>)> {
    let mark = text
        .iter()
        .position(|byte| matches!(byte, b'+' | b'-' | b'Z'));
    let (time, zone) = text.split_at(mark.unwrap_or(text.len()));

    let ahead = match zone {
        b"" => None,
        b"Z" => Some(TimeDelta::zero()),
        [b'+', zone @ ..] => Some(offset(zone)?),
        [b'-', zone @ ..] => Some(-offset(zone)?),
        _ => None?,
    };

    // A space can part the time from its offset.
    let time = time
        .strip_suffix(b" ")
        .filter(|_| !zone.is_empty())
        .unwrap_or(time);

    Some((clock(time)?, ahead))
}

/// The time that `text` gives, to the microsecond, as it's written, and how far from UTC its
/// offset puts it, if it has one.
fn written(text: &str) -> Option<(NaiveDateTime, Option<TimeDelta>)> {
    let (day, rest) = text.split_at_checked(date_length(text.as_bytes()).min(text.len()))?;

    let mut date = date(day.as_bytes())?;
    let mut ahead = None;
    let mut time = NaiveTime::MIN;

    if let Some(separator) = rest.chars().next() {
        let clock;
        (clock, ahead) = time_of_day(&rest.as_bytes()[separator.len_utf8()..])?;

        // Hour 24 is the next day's midnight.
        if clock == [24, 0, 0, 0] {
            date = date.checked_add_days(Days::new(1))?;
        } else {
            let [hour, minute, second, microsecond] = clock;
            time = NaiveTime::from_hms_micro_opt(hour, minute, second, microsecond)?;
        }
    }

    (1..=9999)
        .contains(&date.year())
        .then(|| (NaiveDateTime::new(date, time), ahead))
}

/// The time that `text` gives, or `None` if it doesn't give one, or doesn't say how far from
/// UTC it is.
pub fn parse(text: &str) -> Option<DateTime<Utc>> {
    let (time, ahead) = written(text)?;

    Some((time - ahead?).and_utc())
}

/// The time that `text` gives, which is in UTC if it doesn't say otherwise, or `None` if it
/// doesn't give one.
pub fn parse_as_utc(text: &str) -> Option<DateTime<Utc>> {
    let (time, ahead) = written(text)?;

    Some((time - ahead.unwrap_or_default()).and_utc())
}

/// A time that a record can have: to the second, and in a year from 1 to 9999, which is what
/// both versions can read back.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Moment(DateTime<Utc>);

impl Moment {
    /// The first one of 1970, which is before anything that a record is about.
    pub const EPOCH: Self = Self(DateTime::UNIX_EPOCH);

    /// The moment that `time` is, or `None` if it's too far off.
    pub fn new(time: DateTime<Utc>) -> Option<Self> {
        (1..=9999)
            .contains(&time.year())
            .then(|| Self(time.trunc_subsecs(0)))
    }

    /// The moment that it is now.
    pub fn now() -> Self {
        Self(Utc::now().trunc_subsecs(0))
    }

    /// The moment that `text` gives, or `None` if it doesn't give one, or doesn't say how far
    /// from UTC it is.
    pub fn parse(text: &str) -> Option<Self> {
        Self::new(parse(text)?)
    }

    /// The moment as a time.
    pub fn time(self) -> DateTime<Utc> {
        self.0
    }
}

impl fmt::Display for Moment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0.format("%Y-%m-%dT%H:%M:%SZ"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The time that `text` gives, in RFC 3339.
    fn read(text: &str) -> Option<String> {
        parse_as_utc(text).map(|time| format!("{time:?}"))
    }

    #[test]
    fn parse_needs_an_offset() {
        let utc = parse("2026-12-01T12:00:00Z");

        assert!(utc.is_some());
        assert_eq!(parse("2026-12-01T14:00:00+02:00"), utc);
        assert_eq!(parse_as_utc("2026-12-01T12:00:00"), utc);

        for text in ["2026-12-01T12:00:00", "2026-12-01", "yesterday"] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn parse_as_utc_reads_what_a_transcript_holds() {
        assert_eq!(
            read("2026-12-01T12:00:00.123Z").unwrap(),
            "2026-12-01T12:00:00.123Z"
        );
    }

    #[test]
    fn parse_as_utc_reads_the_other_forms_that_python_reads() {
        let cases = [
            ("2026-12-01", "2026-12-01T00:00:00Z"),
            ("20261201", "2026-12-01T00:00:00Z"),
            ("2026-12-01 12", "2026-12-01T12:00:00Z"),
            ("2026-12-01t12:30", "2026-12-01T12:30:00Z"),
            ("2026-12-01é12:30", "2026-12-01T12:30:00Z"),
            ("20261201T123015", "2026-12-01T12:30:15Z"),
            ("2026-12-01T12:30:15,5", "2026-12-01T12:30:15.500Z"),
            ("2026-12-01T12:30:15.1234567", "2026-12-01T12:30:15.123456Z"),
            ("2026-12-01T12:30:15+05:30", "2026-12-01T07:00:15Z"),
            ("2026-12-01T12:30:15-0530", "2026-12-01T18:00:15Z"),
            ("2026-12-01 12:30:15 +0530", "2026-12-01T07:00:15Z"),
            ("2026-12-01T12-05", "2026-12-01T17:00:00Z"),
            ("2026-12-01T12:30:15+00:00:01.5", "2026-12-01T12:30:13.500Z"),
            ("2026-12-31T24:00", "2027-01-01T00:00:00Z"),
            ("2026-W49", "2026-11-30T00:00:00Z"),
            ("2026-W49-2", "2026-12-01T00:00:00Z"),
            ("2026-W49-2T10", "2026-12-01T10:00:00Z"),
            ("2026-W49-10", "2026-11-30T10:00:00Z"),
            ("2026W492", "2026-12-01T00:00:00Z"),
            ("2026W49T10", "2026-11-30T10:00:00Z"),
            ("2026W492T10", "2026-12-01T10:00:00Z"),
            ("2026W49 1030", "2026-11-30T10:30:00Z"),
            ("2026W492010", "2026-12-01T10:00:00Z"),
        ];

        for (text, expected) in cases {
            assert_eq!(read(text).as_deref(), Some(expected), "{text}");
        }
    }

    #[test]
    fn parse_as_utc_refuses_what_python_refuses() {
        let broken = [
            "",
            "yesterday",
            "2026",
            "2026-12",
            "2026-1201",
            "202612-01",
            "0000-01-01",
            "2026-12-1",
            "2026-13-01",
            "2026-02-29",
            "2026-W54",
            "2026-W49-8",
            "2026-W49-0",
            "2026-12-01T",
            "2026-12-01TZ",
            "2026-12-01T1",
            "2026-12-01T12:3",
            "2026-12-01T12:3000",
            "2026-12-01T1230:00",
            "2026-12-01T12:30:15:00",
            "2026-12-01T12.5",
            "2026-12-01T12:30:15.",
            "2026-12-01T12:30:15.5x",
            "2026-12-01T12:30:15.123456x",
            "2026-12-01T25:00",
            "2026-12-01T24:00:01",
            "2026-12-01T12:30:60",
            "2026-12-01T12:30:15z",
            "2026-12-01T12:30:15 ",
            "2026-12-01T12:30:15Z ",
            "2026-12-01T12:30:15+",
            "2026-12-01T12:30:15+24:00",
            "2026-12-01T12:30:15+05:30Z",
            "9999-12-31T24:00",
            "٢٠٢٦-12-01",
        ];

        for text in broken {
            assert_eq!(read(text), None, "{text}");
        }
    }

    #[test]
    fn moment_is_one_that_can_be_read_back() {
        let moment = |text| Moment::parse(text).map(|moment| moment.to_string());

        assert_eq!(
            moment("2026-12-01T14:30:05.987+02:00").as_deref(),
            Some("2026-12-01T12:30:05Z")
        );
        assert_eq!(
            moment("0001-01-01T05:00+05:00").as_deref(),
            Some("0001-01-01T00:00:00Z")
        );
        assert_eq!(moment("0001-01-01T00:00+05:00"), None);
        assert_eq!(moment("9999-12-31T23:59-05:00"), None);
        assert_eq!(moment("2026-12-01T12:00:00"), None);

        // It's what it's written as, without a fraction that only this version would know of.
        let now = Moment::now();
        let cut = Moment::parse("2026-12-01T12:30:05.987Z");

        assert_eq!(Moment::parse(&now.to_string()), Some(now));
        assert_eq!(cut, Moment::parse("2026-12-01T12:30:05Z"));
    }
}
