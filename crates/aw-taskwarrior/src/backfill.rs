//! Fills suspended time (REQ-021).
//!
//! A suspension is a gap between two poll ticks, measured with the wall clock. The planner
//! decides which part of the gap the `backfill` mode allows, and the heartbeat plan turns those
//! parts into heartbeats. Nothing here reads the clock or talks to a server.

use crate::config::BackfillMode;
use crate::timewindow::{self, ExcludeWindow};
use aw_taskwarrior_core::ActiveTask;
use chrono::{DateTime, Duration, Utc};

/// Pulsetime margin in seconds. A heartbeat merges into the previous event only within this
/// margin after it, so a segment start after an excluded window never merges across it.
const MARGIN_SECONDS: f64 = 1.0;

/// A time span `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// One heartbeat to send for backfill: its timestamp and pulsetime in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Beat {
    pub at: DateTime<Utc>,
    pub pulsetime: f64,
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

/// The parts of `gap` that `mode` allows, in time order. `task` is the task active on wake.
///
/// The exclude windows are parsed here from the strings the config validated at load.
pub fn plan_segments(mode: &BackfillMode, task: &ActiveTask, gap: Span) -> Vec<Span> {
    match mode {
        BackfillMode::None => Vec::new(),
        BackfillMode::Everything => vec![gap],
        BackfillMode::Tags(tags) => {
            if task.tags.iter().any(|t| tags.contains(t)) {
                vec![gap]
            } else {
                Vec::new()
            }
        }
        BackfillMode::Exclude(windows) => {
            // The config validated every window at load, so parsing cannot fail here.
            let cuts = windows
                .iter()
                .map(|w| timewindow::parse_window(w).expect("windows are validated at load"))
                .flat_map(|w: ExcludeWindow| timewindow::instances(&w, gap.start, gap.end))
                .collect();
            subtract(gap, cuts)
        }
    }
}

/// `gap` minus the union of `cuts`, in time order. Each cut is `(start, end)`, in any order.
fn subtract(gap: Span, mut cuts: Vec<(DateTime<Utc>, DateTime<Utc>)>) -> Vec<Span> {
    cuts.sort_by_key(|cut| cut.0);
    let mut out = Vec::new();
    let mut cursor = gap.start;
    for (start, end) in cuts {
        if cursor >= gap.end {
            break;
        }
        if start > cursor {
            out.push(Span {
                start: cursor,
                end: start.min(gap.end),
            });
        }
        cursor = cursor.max(end);
    }
    if cursor < gap.end {
        out.push(Span {
            start: cursor,
            end: gap.end,
        });
    }
    out
}

/// The heartbeats that fill `segments`: a start beat and an end beat for each segment.
///
/// The start beat uses the margin, so it merges only with the event that ends at the segment's
/// start. The end beat's pulsetime covers the whole segment, so it merges with the start.
pub fn heartbeat_plan(segments: &[Span]) -> Vec<Beat> {
    let mut out = Vec::with_capacity(segments.len() * 2);
    for segment in segments {
        out.push(Beat {
            at: segment.start,
            pulsetime: MARGIN_SECONDS,
        });
        let length = (segment.end - segment.start).num_milliseconds() as f64 / 1000.0;
        out.push(Beat {
            at: segment.end,
            pulsetime: length + MARGIN_SECONDS,
        });
    }
    out
}

/// Pulsetime of the normal heartbeat sent at `now` after a suspension. In `exclude` mode it is the
/// margin when the last segment does not reach `now`, so an excluded tail is not bridged. Other
/// modes keep `normal`, so a tag miss still bridges the gap as it does with backfill off.
pub fn wake_pulsetime(
    mode: &BackfillMode,
    segments: &[Span],
    now: DateTime<Utc>,
    normal: f64,
) -> f64 {
    let excluded_tail = match segments.last() {
        Some(last) => last.end != now,
        None => true,
    };
    if matches!(mode, BackfillMode::Exclude(_)) && excluded_tail {
        MARGIN_SECONDS
    } else {
        normal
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

    #[test]
    fn test_none_fills_nothing() {
        let got = plan_segments(&BackfillMode::None, &task(&["OFFLINE"]), gap());
        assert!(got.is_empty());
    }

    #[test]
    fn test_everything_fills_whole_gap() {
        let got = plan_segments(&BackfillMode::Everything, &task(&[]), gap());
        assert_eq!(got, vec![gap()]);
    }

    #[test]
    fn test_tag_match_fills_whole_gap() {
        let mode = BackfillMode::Tags(vec!["OFFLINE".to_string()]);
        assert_eq!(
            plan_segments(&mode, &task(&["OFFLINE"]), gap()),
            vec![gap()]
        );
    }

    #[test]
    fn test_tag_any_of_several_is_enough() {
        let mode = BackfillMode::Tags(vec!["A".to_string(), "B".to_string()]);
        assert_eq!(plan_segments(&mode, &task(&["B"]), gap()), vec![gap()]);
    }

    #[test]
    fn test_tag_miss_fills_nothing() {
        let mode = BackfillMode::Tags(vec!["OFFLINE".to_string()]);
        assert!(plan_segments(&mode, &task(&["work"]), gap()).is_empty());
        assert!(plan_segments(&mode, &task(&[]), gap()).is_empty());
    }

    #[test]
    fn test_tag_match_is_case_sensitive() {
        let mode = BackfillMode::Tags(vec!["OFFLINE".to_string()]);
        assert!(plan_segments(&mode, &task(&["offline"]), gap()).is_empty());
    }

    // ---- exclude windows ----

    #[test]
    fn test_exclude_covering_gap_fills_nothing() {
        let mode = exclude(&["T07:00Z/T13:00Z"]);
        assert!(plan_segments(&mode, &task(&[]), gap()).is_empty());
    }

    #[test]
    fn test_exclude_partial_overlap_is_trimmed() {
        // Gap 11:30-13:00 against window 12:00-13:30: only 11:30-12:00 stays.
        let mode = exclude(&["T12:00Z/T13:30Z"]);
        let got = plan_segments(
            &mode,
            &task(&[]),
            span("2026-12-20T11:30:00Z", "2026-12-20T13:00:00Z"),
        );
        assert_eq!(
            got,
            vec![span("2026-12-20T11:30:00Z", "2026-12-20T12:00:00Z")]
        );
    }

    #[test]
    fn test_exclude_middle_window_splits_gap() {
        let mode = exclude(&["T09:00Z/T10:00Z"]);
        let got = plan_segments(&mode, &task(&[]), gap());
        assert_eq!(
            got,
            vec![
                span(GAP_START, "2026-12-20T09:00:00Z"),
                span("2026-12-20T10:00:00Z", GAP_END),
            ]
        );
    }

    #[test]
    fn test_exclude_multiple_windows_are_or() {
        let mode = exclude(&["T09:00Z/T10:00Z", "T11:00Z/T11:30Z"]);
        let got = plan_segments(&mode, &task(&[]), gap());
        assert_eq!(
            got,
            vec![
                span(GAP_START, "2026-12-20T09:00:00Z"),
                span("2026-12-20T10:00:00Z", "2026-12-20T11:00:00Z"),
                span("2026-12-20T11:30:00Z", GAP_END),
            ]
        );
    }

    #[test]
    fn test_exclude_overlapping_windows_merge() {
        let mode = exclude(&["T09:00Z/T10:30Z", "T10:00Z/T11:00Z"]);
        let got = plan_segments(&mode, &task(&[]), gap());
        assert_eq!(
            got,
            vec![
                span(GAP_START, "2026-12-20T09:00:00Z"),
                span("2026-12-20T11:00:00Z", GAP_END),
            ]
        );
    }

    #[test]
    fn test_exclude_daily_window_hits_each_day_of_a_long_gap() {
        // 20 Dec 10:00 to 21 Dec 13:00 with 12:00-13:00 every day.
        let mode = exclude(&["T12:00Z/T13:00Z"]);
        let got = plan_segments(
            &mode,
            &task(&[]),
            span("2026-12-20T10:00:00Z", "2026-12-21T13:00:00Z"),
        );
        assert_eq!(
            got,
            vec![
                span("2026-12-20T10:00:00Z", "2026-12-20T12:00:00Z"),
                span("2026-12-20T13:00:00Z", "2026-12-21T12:00:00Z"),
            ]
        );
    }

    #[test]
    fn test_exclude_window_crossing_midnight() {
        let mode = exclude(&["T23:30Z/T00:30Z"]);
        let got = plan_segments(
            &mode,
            &task(&[]),
            span("2026-12-20T23:00:00Z", "2026-12-21T01:00:00Z"),
        );
        assert_eq!(
            got,
            vec![
                span("2026-12-20T23:00:00Z", "2026-12-20T23:30:00Z"),
                span("2026-12-21T00:30:00Z", "2026-12-21T01:00:00Z"),
            ]
        );
    }

    #[test]
    fn test_exclude_one_off_window_on_another_day_is_ignored() {
        let mode = exclude(&["2026-12-22T10:00Z/2026-12-22T11:00Z"]);
        assert_eq!(plan_segments(&mode, &task(&[]), gap()), vec![gap()]);
    }

    #[test]
    fn test_exclude_with_offset_window() {
        // The window is 15:00-15:30 UTC (09:00-06:00). The gap 14:00-16:00 UTC keeps both sides.
        let mode = exclude(&["2026-12-20T09:00:00-06:00/2026-12-20T09:30:00-06:00"]);
        let got = plan_segments(
            &mode,
            &task(&[]),
            span("2026-12-20T14:00:00Z", "2026-12-20T16:00:00Z"),
        );
        assert_eq!(
            got,
            vec![
                span("2026-12-20T14:00:00Z", "2026-12-20T15:00:00Z"),
                span("2026-12-20T15:30:00Z", "2026-12-20T16:00:00Z"),
            ]
        );
    }

    // ---- heartbeat plan ----

    #[test]
    fn test_heartbeat_plan_one_segment() {
        let got = heartbeat_plan(&[gap()]);
        assert_eq!(
            got,
            vec![
                Beat {
                    at: utc(GAP_START),
                    pulsetime: MARGIN_SECONDS,
                },
                Beat {
                    at: utc(GAP_END),
                    pulsetime: 4.0 * 3600.0 + MARGIN_SECONDS,
                },
            ]
        );
    }

    #[test]
    fn test_heartbeat_plan_starts_after_exclusion_use_margin() {
        let segments = [
            span(GAP_START, "2026-12-20T09:00:00Z"),
            span("2026-12-20T10:00:00Z", GAP_END),
        ];
        let got = heartbeat_plan(&segments);
        assert_eq!(got.len(), 4);
        // The second segment starts after an excluded hour: short pulsetime, so it does not merge.
        assert_eq!(got[2].at, utc("2026-12-20T10:00:00Z"));
        assert_eq!(got[2].pulsetime, MARGIN_SECONDS);
        assert_eq!(got[3].pulsetime, 2.0 * 3600.0 + MARGIN_SECONDS);
    }

    #[test]
    fn test_heartbeat_plan_empty_when_nothing_allowed() {
        assert!(heartbeat_plan(&[]).is_empty());
    }

    // ---- wake pulsetime ----

    #[test]
    fn test_wake_pulsetime_normal_when_filled_up_to_now() {
        let now = utc(GAP_END);
        let mode = exclude(&["T13:00Z/T14:00Z"]);
        assert_eq!(wake_pulsetime(&mode, &[gap()], now, 43_200.0), 43_200.0);
    }

    #[test]
    fn test_wake_pulsetime_margin_when_tail_excluded() {
        let now = utc(GAP_END);
        let mode = exclude(&["T09:00Z/T13:00Z"]);
        let segments = [span(GAP_START, "2026-12-20T09:00:00Z")];
        assert_eq!(
            wake_pulsetime(&mode, &segments, now, 43_200.0),
            MARGIN_SECONDS
        );
        assert_eq!(wake_pulsetime(&mode, &[], now, 43_200.0), MARGIN_SECONDS);
    }

    #[test]
    fn test_wake_pulsetime_normal_when_tag_did_not_match() {
        // A tag miss is not an exclusion: the normal pulsetime (for example the offline one)
        // still bridges the gap, as it does with backfill off.
        let now = utc(GAP_END);
        let mode = BackfillMode::Tags(vec!["FIELD".to_string()]);
        assert_eq!(wake_pulsetime(&mode, &[], now, 43_200.0), 43_200.0);
    }

    // ---- gap detector (REQ-021) ----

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
