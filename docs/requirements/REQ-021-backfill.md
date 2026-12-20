# REQ-021: Backtrack filler for suspended time

- **Status:** Implemented
- **Added:** 2026-12-20
- **Owner:** maintainer

## Rationale

A laptop suspend stops the poll loop. No heartbeat is sent while the machine sleeps, so the
time asleep is lost. The pulsetime only bridges the gap if it is longer than the gap. The online
pulsetime (120 s) never does; the offline pulsetime (12 h) does for tasks with the offline tag,
but it also bridges any time the task was not really worked on.

The owner needs to choose, per task and per time window, whether a suspension is filled with the
task that is active when the machine wakes up. The choice is a config setting, `backfill`.

## Design

### Modes

`backfill` in `[aw-taskwarrior]` takes one of these forms. The default is `"none"`.

| Value | Meaning |
|-------|---------|
| `"none"` | No backfill. Suspended time is tracked as it is today. |
| `"everything"` | Every suspension is filled with the task active on wake. |
| `{ tag = ["OFFLINE", ...] }` | Filled only when the task active on wake has at least one of the listed tags (logical OR). |
| `{ exclude = ["12:00/13:30", ...] }` | Every suspension is filled except the time inside at least one of the listed windows (logical OR, the union is subtracted). |

Rules for the table forms: exactly one key per table; the array must not be empty; an unknown
key, a non-string entry or an invalid window fails at load with the offending value in the message.
Tags are matched case-sensitively, as the existing `offline_tag` is.

### Exclude windows

A window is `START/END`. Each side is an ISO 8601 date-time with missing parts allowed:

- Date: `YYYY-MM-DD`, or `MM-DD` (year omitted). Both are optional.
- Time: required, `HH:MM` or `HH:MM:SS`, 24-hour, or `H[:MM]` with `am`/`pm` (`12pm`, `1:30pm`).
  A time with no date is also allowed (`T12:00` or `12:00`).
- Offset: optional, `Z` or `+HH:MM` / `-HH:MM`. Without an offset, the system local time zone is used.
- Date and time are separated by `T` (case-insensitive). A date without a time is an error.

Example values: `2026-12-20T09:00:00-06:00/2026-12-20T17:30:00-06:00` (one fixed window),
`12pm/1:30pm` (every day, local time), `T12:00/T13:30` (same as the line before).

Resolution:

- A missing date part matches any day, so a window with no date repeats every day. Within one
  suspension only the days it touches are considered, so it behaves as "the suspension's own
  day". A window with a full date happens once.
- If the end is earlier than the start, the end is on the next day (`22:00/02:00`).
- Days are taken in the window's zone (its offset, or local time).

### Filling a suspension

A suspension is a gap between two poll ticks, measured by the wall clock (`Utc::now()`), as in
REQ-016. A monotonic clock may not advance during suspend. A gap longer than
`backfill_min_gap_seconds` (default 60) is a suspension. It runs from the previous tick to now.

For a suspension `[gap_start, gap_end]` and the mode:

1. Compute the window the mode allows:
   - `none`: nothing.
   - `everything`: the whole gap.
   - `tag`: the whole gap if the task on wake has a listed tag, else nothing.
   - `exclude`: the gap minus the union of the windows, which gives one or more segments.
     A window that covers part of the gap is trimmed (only the part outside the window is filled).
2. Send heartbeats for each segment with the task on wake, so ActivityWatch merges them into the
   events of the segment. Each segment gets a start beat and an end beat. The start beat has a
   1 s pulsetime: it merges only with the event that ends at the segment start, so a start after an
   excluded window never bridges it. The end beat has the segment length plus 1 s, so it merges
   with the start beat.
3. The normal heartbeat at now is sent as before. In `exclude` mode its pulsetime is 1 s when the
   last segment does not reach now (an excluded tail is not bridged). In the other modes it is the
   normal pulsetime, so a tag miss still bridges the gap as it does with backfill off.

Nothing is filled when the task on wake is idle (no heartbeat, REQ-015). The task on wake is the
task that is active when the watcher wakes, so a task switched just before the suspend is the
one filled, if the mode allows it.

The modes do not depend on `offline_tag`. The offline tag keeps its own long pulsetime, unchanged.

One INFO log line is written per filled suspension, with the segments and the total filled time.

### Modules

- New `crates/aw-taskwarrior/src/timewindow.rs`: the time-window parser and resolver (`parse_window`,
  `ExcludeWindow`, `resolve`). Pure, no clock; the zone and the days are inputs.
- New `crates/aw-taskwarrior/src/backfill.rs`: the gap detector (`GapDetector`), `plan_segments`
  (mode and exclusions to segments), `heartbeat_plan` (segments to heartbeat timestamps and
  pulsetimes). Pure, no I/O.
- `crates/aw-taskwarrior/src/config.rs`: `backfill` and `backfill_min_gap_seconds`, with the
  `BackfillMode` type and load-time validation through `timewindow::parse_window`.
- `crates/aw-taskwarrior/src/activitywatch.rs`: `send_heartbeat` takes the timestamp as a parameter.
- `crates/aw-taskwarrior/src/main.rs`: the poll loop calls the gap detector and sends the planned
  heartbeats before the normal one.

No new dependency. Local time comes from `chrono`, which is already used (see
[../dependencies.md](../dependencies.md)). See [../modules.md](../modules.md) for the items.

### Flow

```mermaid
flowchart TD
    tick[poll tick] --> gap{gap since last tick > backfill_min_gap_seconds?}
    gap -- no --> normal[normal heartbeat]
    gap -- yes --> task{task on wake is idle?}
    task -- yes --> normal
    task -- no --> mode{mode}
    mode -- none --> normal
    mode -- everything --> whole[segment = whole gap]
    mode -- tag --> tagq{task has a listed tag?}
    tagq -- no --> normal
    tagq -- yes --> whole
    mode -- exclude --> sub[gap minus union of windows]
    whole --> hb[heartbeats per segment, pulsetime from segment]
    sub --> hb
    hb --> normal
```

## Acceptance criteria

- [x] With no `backfill` key, or `backfill = "none"`, behavior is unchanged.
- [x] `backfill = "everything"` fills every suspension with the task on wake.
- [x] `backfill = { tag = [...] }` fills only when the task on wake has one of the listed tags; an empty array is a load error.
- [x] `backfill = { exclude = [...] }` fills the gap minus the union of the windows; a partly covered window is trimmed.
- [x] Window values accept ISO 8601 with missing date parts, `am`/`pm` times, `Z` and `+HH:MM` offsets; a missing date part repeats daily.
- [x] An end before the start rolls over to the next day.
- [x] Setting both `tag` and `exclude` in one table, an unknown key, or an invalid window fails at load and names the value.
- [x] A gap at or below `backfill_min_gap_seconds` is not a suspension and is not backfilled.
- [x] An excluded window is not bridged by a pulsetime.
- [x] One INFO line per suspension that was handled (filled or not).
- [x] The planning, parsing and gap logic are unit-tested without a clock or a server.

## Code references

- Implemented in: `crates/aw-taskwarrior/src/timewindow.rs` (`parse_window`, `instances`), `crates/aw-taskwarrior/src/backfill.rs` (`GapDetector`, `plan_segments`, `heartbeat_plan`, `wake_pulsetime`), `crates/aw-taskwarrior/src/config.rs` (`BackfillMode`, `parse_backfill`), `crates/aw-taskwarrior/src/main.rs` (`backfill_gap`), `crates/aw-taskwarrior/src/activitywatch.rs` (`send_heartbeat` with timestamp).
- Checked end to end with the daemon against a scratch aw-server (port 5699, scratch XDG dirs, stub `task`), with the daemon paused by SIGSTOP for 71 s:
  - `everything`: one merged event covering the pause; log `Suspended 71s; backfilled 71s in 1 segment(s)`.
  - `exclude` with 23:18:33 to 23:18:43 inside the pause: two events with the excluded 10 s left as a gap; log `backfilled 61s in 2 segment(s)`.
  - `none`: no log line; one event bridged by the OFFLINE pulsetime, as before.
  - `tag = ["FIELD"]` against an OFFLINE task: nothing filled, one event bridged by the normal pulsetime; log `backfilled 0s in 0 segment(s)`.
