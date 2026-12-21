//! Fills suspended time (REQ-021).
//!
//! A suspension is a gap between two poll ticks, measured with the wall clock. The whole
//! suspension is either filled or not (REQ-021): `decide` looks at the mode and the suspension
//! start, and `pulsetime_for` turns the decision into the pulsetime of the wake heartbeat.
//! Nothing here reads the clock or talks to a server.

use crate::config::BackfillMode;
use crate::timewindow;
use aw_taskwarrior_core::ActiveTask;
use chrono::{DateTime, Duration, Utc};

/// Pulsetime margin in seconds. A heartbeat merges into the previous event only within this
/// margin after it, so a heartbeat after an excluded suspension never merges across it.
pub const MARGIN_SECONDS: f64 = 1.0;

/// A time span `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// Remembers the previous poll tick and reports the gap since it, if the gap is a suspension.
#[derive(Debug)]
pub struct GapDetector {
    last_tick: Option<DateTime<Utc>>,
    min_gap: Duration,
}

impl GapDetector {
    pub fn new(min_gap_seconds: u64) -> Self {
        GapDetector {
            last_tick: None,
            min_gap: Duration::seconds(min_gap_seconds as i64),
        }
    }

    /// Records the tick at `now`. Returns the gap since the previous tick when it is longer than
    /// the threshold. The first tick and a clock that went backwards give `None`.
    pub fn observe(&mut self, now: DateTime<Utc>) -> Option<Span> {
        let previous = self.last_tick.replace(now)?;
        let gap = now - previous;
        if gap > self.min_gap {
            Some(Span {
                start: previous,
                end: now,
            })
        } else {
            None
        }
    }
}

/// What to do with one suspension (REQ-021). The whole suspension is filled or not.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Decision {
    /// Fill the whole suspension with the task on wake.
    Fill,
    /// Not filled because of the mode (`none`, or a tag miss). Normal pulsetime.
    Skip,
    /// Not filled because the suspension starts inside an exclude window. Never bridged.
    Excluded,
}

/// Decides for one suspension. `exclude` looks only at `gap.start`; partial overlap is not trimmed.
/// The exclude windows are parsed here; the config validated them at load.
pub fn decide(mode: &BackfillMode, task: &ActiveTask, gap: Span) -> Decision {
    match mode {
        BackfillMode::None => Decision::Skip,
        BackfillMode::Everything => Decision::Fill,
        BackfillMode::Tags(tags) => {
            if task.tags.iter().any(|t| tags.contains(t)) {
                Decision::Fill
            } else {
                Decision::Skip
            }
        }
        BackfillMode::Exclude(windows) => {
            // The config validated every window at load, so parsing cannot fail here.
            let inside = windows.iter().any(|w| {
                let window = timewindow::parse_window(w).expect("windows are validated at load");
                timewindow::contains(&window, gap.start)
            });
            if inside {
                Decision::Excluded
            } else {
                Decision::Fill
            }
        }
    }
}

/// Pulsetime of the wake heartbeat for `decision`: the gap plus a margin when filled, the margin
/// when excluded (never bridged), `normal` when skipped.
pub fn pulsetime_for(decision: Decision, gap: Span, normal: f64) -> f64 {
    match decision {
        Decision::Fill => {
            let length = (gap.end - gap.start).num_milliseconds() as f64 / 1000.0;
            length + MARGIN_SECONDS
        }
        Decision::Excluded => MARGIN_SECONDS,
        Decision::Skip => normal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn span(start: &str, end: &str) -> Span {
        Span {
            start: utc(start),
            end: utc(end),
        }
    }

    fn task(tags: &[&str]) -> ActiveTask {
        ActiveTask {
            uuid: Some("u".to_string()),
            title: "t".to_string(),
            project: String::new(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
        }
    }

    fn exclude(windows: &[&str]) -> BackfillMode {
        BackfillMode::Exclude(windows.iter().map(|w| w.to_string()).collect())
    }

    const GAP_START: &str = "2026-12-20T08:00:00Z";
    const GAP_END: &str = "2026-12-20T12:00:00Z";

    fn gap() -> Span {
        span(GAP_START, GAP_END)
    }

    // ---- mode (REQ-021) ----

    // ---- decide and pulsetime_for (REQ-021 revision) ----

    #[test]
    fn test_decide_none_skips() {
        assert_eq!(
            decide(&BackfillMode::None, &task(&["OFFLINE"]), gap()),
            Decision::Skip
        );
    }

    #[test]
    fn test_decide_everything_fills() {
        assert_eq!(
            decide(&BackfillMode::Everything, &task(&[]), gap()),
            Decision::Fill
        );
    }

    #[test]
    fn test_decide_tag_match_fills_any_listed_tag() {
        let mode = BackfillMode::Tags(vec!["A".to_string(), "B".to_string()]);
        assert_eq!(decide(&mode, &task(&["B"]), gap()), Decision::Fill);
    }

    #[test]
    fn test_decide_tag_miss_skips_and_is_case_sensitive() {
        let mode = BackfillMode::Tags(vec!["OFFLINE".to_string()]);
        assert_eq!(decide(&mode, &task(&["work"]), gap()), Decision::Skip);
        assert_eq!(decide(&mode, &task(&["offline"]), gap()), Decision::Skip);
    }

    #[test]
    fn test_decide_exclude_start_outside_fills() {
        // The window is 13:00-14:00 UTC; the suspension starts at 08:00 UTC.
        let mode = exclude(&["T13:00Z/T14:00Z"]);
        assert_eq!(decide(&mode, &task(&[]), gap()), Decision::Fill);
    }

    #[test]
    fn test_decide_exclude_start_inside_is_excluded() {
        let mode = exclude(&["T07:00Z/T09:00Z"]);
        assert_eq!(decide(&mode, &task(&[]), gap()), Decision::Excluded);
    }

    #[test]
    fn test_decide_window_starting_later_inside_gap_still_fills() {
        // Gap 08:00-12:00 UTC; the window 10:00-11:00 starts inside the gap, not at its start.
        let mode = exclude(&["T10:00Z/T11:00Z"]);
        assert_eq!(decide(&mode, &task(&[]), gap()), Decision::Fill);
    }

    #[test]
    fn test_decide_multiple_windows_are_or() {
        let mode = exclude(&["T01:00Z/T02:00Z", "T07:30Z/T08:30Z"]);
        assert_eq!(decide(&mode, &task(&[]), gap()), Decision::Excluded);
    }

    #[test]
    fn test_decide_daily_window_matches_each_day() {
        let mode = exclude(&["T08:00Z/T09:00Z"]);
        let next_day = span("2026-12-21T08:00:00Z", "2026-12-21T12:00:00Z");
        assert_eq!(decide(&mode, &task(&[]), next_day), Decision::Excluded);
    }

    #[test]
    fn test_decide_one_off_window_on_another_day_is_ignored() {
        let mode = exclude(&["2026-12-22T08:00Z/2026-12-22T09:00Z"]);
        assert_eq!(decide(&mode, &task(&[]), gap()), Decision::Fill);
    }

    #[test]
    fn test_decide_window_crossing_midnight_at_start() {
        let mode = exclude(&["T23:30Z/T00:30Z"]);
        let late = span("2026-12-20T23:45:00Z", "2026-12-21T02:00:00Z");
        assert_eq!(decide(&mode, &task(&[]), late), Decision::Excluded);
    }

    #[test]
    fn test_decide_offset_window() {
        // 09:00-06:00 is 15:00 UTC.
        let mode = exclude(&["2026-12-20T09:00:00-06:00/2026-12-20T10:00:00-06:00"]);
        let afternoon = span("2026-12-20T15:10:00Z", "2026-12-20T16:00:00Z");
        assert_eq!(decide(&mode, &task(&[]), afternoon), Decision::Excluded);
    }

    #[test]
    fn test_pulsetime_fill_is_gap_plus_margin() {
        // 08:00 to 12:00 is 4 h.
        assert_eq!(
            pulsetime_for(Decision::Fill, gap(), 120.0),
            4.0 * 3600.0 + MARGIN_SECONDS
        );
    }

    #[test]
    fn test_pulsetime_excluded_is_margin_even_for_offline() {
        assert_eq!(
            pulsetime_for(Decision::Excluded, gap(), 43_200.0),
            MARGIN_SECONDS
        );
    }

    #[test]
    fn test_pulsetime_skip_is_normal() {
        assert_eq!(pulsetime_for(Decision::Skip, gap(), 43_200.0), 43_200.0);
    }

    #[test]
    fn test_first_tick_is_never_a_gap() {
        let mut d = GapDetector::new(60);
        assert_eq!(d.observe(utc(GAP_START)), None);
    }

    #[test]
    fn test_normal_polls_are_not_a_gap() {
        let mut d = GapDetector::new(60);
        d.observe(utc("2026-12-20T08:00:00Z"));
        assert_eq!(d.observe(utc("2026-12-20T08:00:05Z")), None);
        assert_eq!(d.observe(utc("2026-12-20T08:01:05Z")), None);
    }

    #[test]
    fn test_gap_at_threshold_is_not_a_suspension() {
        let mut d = GapDetector::new(60);
        d.observe(utc("2026-12-20T08:00:00Z"));
        assert_eq!(d.observe(utc("2026-12-20T08:01:00Z")), None);
    }

    #[test]
    fn test_gap_above_threshold_is_the_span_since_last_tick() {
        let mut d = GapDetector::new(60);
        d.observe(utc("2026-12-20T08:00:00Z"));
        assert_eq!(
            d.observe(utc("2026-12-20T09:00:00Z")),
            Some(span("2026-12-20T08:00:00Z", "2026-12-20T09:00:00Z"))
        );
        // The next tick is measured from this one.
        assert_eq!(d.observe(utc("2026-12-20T09:00:05Z")), None);
    }

    #[test]
    fn test_clock_going_backwards_is_not_a_gap() {
        let mut d = GapDetector::new(60);
        d.observe(utc("2026-12-20T09:00:00Z"));
        assert_eq!(d.observe(utc("2026-12-20T08:00:00Z")), None);
        assert_eq!(d.observe(utc("2026-12-20T08:00:05Z")), None);
    }
}
