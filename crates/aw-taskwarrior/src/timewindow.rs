//! Parses the exclude windows of `backfill` and turns them into instants (REQ-021).
//!
//! A window is `START/END`. Each side is an ISO 8601 date-time where the date and the offset are
//! optional and the time is required. Time accepts `am`/`pm` (`12pm`, `1:30pm`). A missing date
//! part matches any day, so a window without a date repeats every day. An end earlier than the
//! start is on the next day. The clock is never read here: the days come from the caller.

use chrono::{
    DateTime, Datelike, FixedOffset, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc,
};

/// One parsed `START/END` window.
#[derive(Debug, Clone, PartialEq)]
pub struct ExcludeWindow {
    start: Spec,
    end: Spec,
    /// Zone of both sides. `None` means the system local zone.
    offset: Option<FixedOffset>,
}

/// One side of a window. `None` in a date field means the field was left out.
#[derive(Debug, Clone, PartialEq)]
struct Spec {
    year: Option<i32>,
    month: Option<u32>,
    day: Option<u32>,
    time: NaiveTime,
}

/// Parses `START/END`. The error names the whole window text.
pub fn parse_window(text: &str) -> Result<ExcludeWindow, String> {
    let err = |reason: &str| format!("invalid window \"{text}\": {reason}");
    let parts: Vec<&str> = text.split('/').collect();
    if parts.len() != 2 {
        return Err(err("expected START/END"));
    }
    let (start, start_offset) = parse_spec(parts[0].trim()).map_err(|r| err(&r))?;
    let (end, end_offset) = parse_spec(parts[1].trim()).map_err(|r| err(&r))?;
    if start_offset != end_offset {
        return Err(err("both sides must use the same offset, or neither"));
    }
    if start.time == end.time {
        return Err(err("start and end are the same time"));
    }
    Ok(ExcludeWindow {
        start,
        end,
        offset: start_offset,
    })
}

/// Parses one side: `[date]T time[offset]`, or `time[offset]` with no date.
fn parse_spec(text: &str) -> Result<(Spec, Option<FixedOffset>), String> {
    let (date_text, rest) = match text.find(['T', 't']) {
        Some(i) => (&text[..i], &text[i + 1..]),
        None => ("", text),
    };
    let (year, month, day) = parse_date(date_text)?;
    let (time_text, offset) = split_offset(rest)?;
    let time = parse_time(time_text)?;
    Ok((
        Spec {
            year,
            month,
            day,
            time,
        },
        offset,
    ))
}

/// `YYYY-MM-DD`, `MM-DD`, or empty (no date). The date must exist; `MM-DD` is checked in a leap year.
/// Year, month and day of a date; `None` for a field that was left out.
type DateParts = (Option<i32>, Option<u32>, Option<u32>);

fn parse_date(text: &str) -> Result<DateParts, String> {
    if text.is_empty() {
        return Ok((None, None, None));
    }
    let fields: Vec<&str> = text.split('-').collect();
    let (year, month, day) = match fields.as_slice() {
        [y, m, d] => (
            Some(digits(y, 4, 4)? as i32),
            digits(m, 1, 2)?,
            digits(d, 1, 2)?,
        ),
        [m, d] => (None, digits(m, 1, 2)?, digits(d, 1, 2)?),
        _ => return Err(format!("date \"{text}\" must be YYYY-MM-DD or MM-DD")),
    };
    if NaiveDate::from_ymd_opt(year.unwrap_or(2000), month, day).is_none() {
        return Err(format!("date \"{text}\" does not exist"));
    }
    Ok((year, Some(month), Some(day)))
}

/// Splits a trailing `Z`, `+HH:MM` or `-HH:MM` from a time. Returns the time text and the offset.
fn split_offset(text: &str) -> Result<(&str, Option<FixedOffset>), String> {
    if let Some(body) = text.strip_suffix(['Z', 'z']) {
        return Ok((body, FixedOffset::east_opt(0)));
    }
    match text.rfind(['+', '-']) {
        Some(i) if i > 0 => {
            let sign = if &text[i..i + 1] == "-" { -1 } else { 1 };
            let digits_text: String = text[i + 1..].chars().filter(|c| *c != ':').collect();
            if digits_text.len() != 4 || !digits_text.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("offset \"{}\" must be Z or +HH:MM", &text[i..]));
            }
            let hours: i32 = digits_text[..2].parse().expect("two digits");
            let minutes: i32 = digits_text[2..].parse().expect("two digits");
            if hours > 23 || minutes > 59 {
                return Err(format!("offset \"{}\" is out of range", &text[i..]));
            }
            let seconds = sign * (hours * 3600 + minutes * 60);
            let offset = FixedOffset::east_opt(seconds)
                .ok_or_else(|| format!("offset \"{}\" is out of range", &text[i..]))?;
            Ok((&text[..i], Some(offset)))
        }
        _ => Ok((text, None)),
    }
}

/// A run of ASCII digits with a length between `min` and `max`.
fn digits(text: &str, min: usize, max: usize) -> Result<u32, String> {
    if text.len() < min || text.len() > max || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("\"{text}\" is not a valid number"));
    }
    text.parse()
        .map_err(|_| format!("\"{text}\" is not a valid number"))
}

/// `HH`, `HH:MM` or `HH:MM:SS`, 24-hour, or 12-hour with `am`/`pm` (`12pm`, `1:30pm`).
fn parse_time(text: &str) -> Result<NaiveTime, String> {
    let lower = text.trim().to_ascii_lowercase();
    let (body, meridiem) = if let Some(b) = lower.strip_suffix("am") {
        (b.trim_end(), Some(false))
    } else if let Some(b) = lower.strip_suffix("pm") {
        (b.trim_end(), Some(true))
    } else {
        (lower.as_str(), None)
    };
    let fields: Vec<&str> = body.split(':').collect();
    if fields.len() > 3 {
        return Err(format!("time \"{text}\" has too many fields"));
    }
    let hour = digits(fields[0], 1, 2)?;
    let minute = match fields.get(1) {
        Some(f) => digits(f, 2, 2)?,
        None => 0,
    };
    let second = match fields.get(2) {
        Some(f) => digits(f, 2, 2)?,
        None => 0,
    };
    let hour = match meridiem {
        Some(pm) => {
            if !(1..=12).contains(&hour) {
                return Err(format!("time \"{text}\" has an hour outside 1-12"));
            }
            hour % 12 + if pm { 12 } else { 0 }
        }
        None => {
            if hour > 23 {
                return Err(format!("time \"{text}\" has an hour outside 0-23"));
            }
            hour
        }
    };
    NaiveTime::from_hms_opt(hour, minute, second)
        .ok_or_else(|| format!("time \"{text}\" is out of range"))
}

/// True if `instant` is inside an instance of `window`: start inclusive, end exclusive (REQ-021).
pub fn contains(window: &ExcludeWindow, instant: DateTime<Utc>) -> bool {
    // An instance overlaps the one-nanosecond span [instant, instant + 1 ns) exactly when it
    // starts at or before `instant` and ends after it.
    let probe_end = instant + chrono::Duration::nanoseconds(1);
    !instances(window, instant, probe_end).is_empty()
}

/// The instants `[start, end)` of `window` that overlap the gap `[gap_start, gap_end)`. They are
/// not clipped to the gap; the caller subtracts them from it.
pub fn instances(
    window: &ExcludeWindow,
    gap_start: DateTime<Utc>,
    gap_end: DateTime<Utc>,
) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    let mut out = Vec::new();
    let Some(mut day) = local_date(gap_start, window.offset).pred_opt() else {
        return out;
    };
    let Some(last) = local_date(gap_end, window.offset).succ_opt() else {
        return out;
    };
    while day <= last {
        if let Some((start, end)) = instance_on(window, day) {
            if start < gap_end && end > gap_start {
                out.push((start, end));
            }
        }
        match day.succ_opt() {
            Some(next) => day = next,
            None => break,
        }
    }
    out
}

/// The window instance that starts on `day`, if the start side matches that day.
fn instance_on(window: &ExcludeWindow, day: NaiveDate) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    if !window.start.matches(day) {
        return None;
    }
    let start = to_utc(NaiveDateTime::new(day, window.start.time), window.offset)?;
    let end_date = window.end.date_on(day)?;
    let mut end = to_utc(NaiveDateTime::new(end_date, window.end.time), window.offset)?;
    if end <= start {
        // The end is on the next day (for example 22:00/02:00).
        let next = end_date.succ_opt()?;
        end = to_utc(NaiveDateTime::new(next, window.end.time), window.offset)?;
    }
    Some((start, end))
}

impl Spec {
    /// True if every date field that was written matches `day`.
    fn matches(&self, day: NaiveDate) -> bool {
        self.year.is_none_or(|y| y == day.year())
            && self.month.is_none_or(|m| m == day.month())
            && self.day.is_none_or(|d| d == day.day())
    }

    /// The date of this side: written fields, with the rest taken from `day`.
    fn date_on(&self, day: NaiveDate) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(
            self.year.unwrap_or(day.year()),
            self.month.unwrap_or(day.month()),
            self.day.unwrap_or(day.day()),
        )
    }
}

/// The calendar date of `instant` in the window's zone.
fn local_date(instant: DateTime<Utc>, offset: Option<FixedOffset>) -> NaiveDate {
    match offset {
        Some(o) => instant.with_timezone(&o).date_naive(),
        None => instant.with_timezone(&Local).date_naive(),
    }
}

/// Converts a wall-clock time in the window's zone to UTC. A time skipped by a DST change gives
/// `None`; an ambiguous one takes the earlier instant.
fn to_utc(naive: NaiveDateTime, offset: Option<FixedOffset>) -> Option<DateTime<Utc>> {
    match offset {
        Some(o) => o
            .from_local_datetime(&naive)
            .single()
            .map(|d| d.with_timezone(&Utc)),
        None => Local
            .from_local_datetime(&naive)
            .earliest()
            .map(|d| d.with_timezone(&Utc)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn time(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    // ---- time of day ----

    #[test]
    fn test_parse_time_24_hour() {
        assert_eq!(parse_time("13:30"), Ok(time(13, 30)));
        assert_eq!(parse_time("09"), Ok(time(9, 0)));
        assert_eq!(
            parse_time("09:05:07"),
            Ok(NaiveTime::from_hms_opt(9, 5, 7).unwrap())
        );
    }

    #[test]
    fn test_parse_time_am_pm() {
        assert_eq!(parse_time("12pm"), Ok(time(12, 0)));
        assert_eq!(parse_time("12am"), Ok(time(0, 0)));
        assert_eq!(parse_time("1:30pm"), Ok(time(13, 30)));
        assert_eq!(parse_time("1:30AM"), Ok(time(1, 30)));
        assert_eq!(parse_time("11 pm"), Ok(time(23, 0)));
    }

    #[test]
    fn test_parse_time_rejects_out_of_range() {
        for bad in [
            "24:00", "13pm", "0:30am", "12:60", "9:5", "", "abc", "1:2:3:4",
        ] {
            assert!(parse_time(bad).is_err(), "accepted: {bad}");
        }
    }

    // ---- windows ----

    #[test]
    fn test_full_iso_with_offset_is_one_instance() {
        let w = parse_window("2026-12-20T09:00:00-06:00/2026-12-20T17:30:00-06:00").unwrap();
        let got = instances(&w, utc("2026-12-20T00:00:00Z"), utc("2026-12-21T00:00:00Z"));
        assert_eq!(
            got,
            vec![(utc("2026-12-20T15:00:00Z"), utc("2026-12-20T23:30:00Z"))]
        );
    }

    #[test]
    fn test_full_iso_only_matches_its_own_day() {
        let w = parse_window("2026-12-20T09:00:00Z/2026-12-20T10:00:00Z").unwrap();
        let got = instances(&w, utc("2026-12-21T00:00:00Z"), utc("2026-12-22T00:00:00Z"));
        assert!(got.is_empty());
    }

    #[test]
    fn test_time_only_repeats_every_day() {
        let w = parse_window("T12:00Z/T13:30Z").unwrap();
        let got = instances(&w, utc("2026-12-20T00:00:00Z"), utc("2026-12-22T00:00:00Z"));
        assert_eq!(
            got,
            vec![
                (utc("2026-12-20T12:00:00Z"), utc("2026-12-20T13:30:00Z")),
                (utc("2026-12-21T12:00:00Z"), utc("2026-12-21T13:30:00Z")),
            ]
        );
    }

    #[test]
    fn test_am_pm_window_with_offset() {
        let w = parse_window("12pmZ/1:30pmZ").unwrap();
        let got = instances(&w, utc("2026-12-20T00:00:00Z"), utc("2026-12-20T23:00:00Z"));
        assert_eq!(
            got,
            vec![(utc("2026-12-20T12:00:00Z"), utc("2026-12-20T13:30:00Z"))]
        );
    }

    #[test]
    fn test_month_day_without_year_repeats_yearly() {
        let w = parse_window("12-20T09:00Z/12-20T10:00Z").unwrap();
        let got = instances(&w, utc("2026-12-20T00:00:00Z"), utc("2026-12-21T00:00:00Z"));
        assert_eq!(
            got,
            vec![(utc("2026-12-20T09:00:00Z"), utc("2026-12-20T10:00:00Z"))]
        );
    }

    #[test]
    fn test_end_before_start_rolls_to_next_day() {
        let w = parse_window("T22:00Z/T02:00Z").unwrap();
        let got = instances(&w, utc("2026-12-20T00:00:00Z"), utc("2026-12-21T00:00:00Z"));
        assert!(got.contains(&(utc("2026-12-20T22:00:00Z"), utc("2026-12-21T02:00:00Z"))));
        assert!(got.contains(&(utc("2026-12-19T22:00:00Z"), utc("2026-12-20T02:00:00Z"))));
    }

    #[test]
    fn test_no_offset_uses_local_zone() {
        let w = parse_window("T12:00/T13:30").unwrap();
        let got = instances(&w, utc("2026-12-20T00:00:00Z"), utc("2026-12-21T00:00:00Z"));
        let local_noon = Local
            .with_ymd_and_hms(2026, 12, 20, 12, 0, 0)
            .single()
            .unwrap()
            .with_timezone(&Utc);
        assert!(got.iter().any(|(s, _)| *s == local_noon), "{got:?}");
    }

    #[test]
    fn test_invalid_window_names_the_text() {
        let err = parse_window("12:00-13:00").unwrap_err();
        assert!(err.contains("12:00-13:00"), "{err}");
    }

    // ---- contains (REQ-021) ----

    #[test]
    fn test_contains_inside_window() {
        let w = parse_window("T12:00Z/T13:30Z").unwrap();
        assert!(contains(&w, utc("2026-12-20T12:30:00Z")));
    }

    #[test]
    fn test_contains_start_is_inclusive_end_is_exclusive() {
        let w = parse_window("T12:00Z/T13:30Z").unwrap();
        assert!(contains(&w, utc("2026-12-20T12:00:00Z")));
        assert!(!contains(&w, utc("2026-12-20T13:30:00Z")));
    }

    #[test]
    fn test_contains_outside_window() {
        let w = parse_window("T12:00Z/T13:30Z").unwrap();
        assert!(!contains(&w, utc("2026-12-20T11:59:59Z")));
        assert!(!contains(&w, utc("2026-12-20T13:30:01Z")));
    }

    #[test]
    fn test_contains_daily_window_on_another_day() {
        let w = parse_window("T12:00Z/T13:30Z").unwrap();
        assert!(contains(&w, utc("2026-12-22T12:30:00Z")));
    }

    #[test]
    fn test_contains_one_off_window_on_another_day_is_false() {
        let w = parse_window("2026-12-22T10:00Z/2026-12-22T11:00Z").unwrap();
        assert!(!contains(&w, utc("2026-12-20T10:30:00Z")));
        assert!(contains(&w, utc("2026-12-22T10:30:00Z")));
    }

    #[test]
    fn test_contains_window_crossing_midnight() {
        let w = parse_window("T23:30Z/T00:30Z").unwrap();
        assert!(contains(&w, utc("2026-12-21T00:10:00Z")));
        assert!(contains(&w, utc("2026-12-20T23:45:00Z")));
        assert!(!contains(&w, utc("2026-12-20T12:00:00Z")));
    }

    #[test]
    fn test_contains_offset_window() {
        // 09:00-06:00 is 15:00 UTC; the window is 15:00 to 15:30 UTC.
        let w = parse_window("2026-12-20T09:00:00-06:00/2026-12-20T09:30:00-06:00").unwrap();
        assert!(contains(&w, utc("2026-12-20T15:10:00Z")));
        assert!(!contains(&w, utc("2026-12-20T15:30:00Z")));
    }

    #[test]
    fn test_rejects_bad_shapes() {
        let bad = [
            "12:00",                 // no separator
            "a/b/c",                 // too many parts
            "2026-12-20/2026-12-21", // date only, no time
            "T12:00/T12:00",         // same start and end
            "T12:00Z/T13:00+01:00",  // different offsets
            "02-30T10:00/T11:00",    // no such date
            "T25:00/T26:00",         // out of range
        ];
        for text in bad {
            assert!(parse_window(text).is_err(), "accepted: {text}");
        }
    }
}
