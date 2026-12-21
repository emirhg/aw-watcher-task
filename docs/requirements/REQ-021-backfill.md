# REQ-021: Backtrack filler for suspended time

- **Status:** Implemented (revised 2026-12-21)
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
| `{ exclude = ["12:00/13:30", ...] }` | A suspension is filled as a whole, unless its start time falls inside one of the listed windows (logical OR). Then it is not filled. |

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

### Revision (2026-12-21)

The first version split a suspension into segments and trimmed partly covered windows. That is
removed. The rule is now whole-or-nothing and decided by the watcher, which sets the pulsetime of
the wake heartbeat. The server only merges (same data, gap within the heartbeat's pulsetime).

### Filling a suspension

A suspension is a gap between two poll ticks, measured by the wall clock (`Utc::now()`), as in
REQ-016. A monotonic clock may not advance during suspend. A gap longer than
`backfill_min_gap_seconds` (default 60) is a suspension. It runs from the previous tick (`gap_start`)
to now (`gap_end`).

The watcher decides once per suspension (`backfill::decide`):

- `none`: skip (nothing is filled).
- `everything`: fill.
- `tag`: fill if the task on wake has any listed tag (case-sensitive), otherwise skip.
- `exclude`: excluded if `gap_start` is inside any window (logical OR), otherwise fill. A window that
  starts later inside the gap does not stop the fill. Partial coverage is not trimmed.

The decision sets the pulsetime of the wake heartbeat (`backfill::pulsetime_for`), so ActivityWatch
merges or not merges it:

- Fill: the gap length plus a 1 s margin. The heartbeat merges the whole suspension into the task's
  event.
- Excluded: a 1 s margin. The suspension is never bridged, even for a task with the offline tag.
- Skip: the normal pulsetime, as with backfill off. A tag miss still bridges through the offline
  pulsetime.

If the decision is fill and a task change is pending (REQ-022), the watcher first sends one anchor
heartbeat of the task on wake at `gap_start` with a 1 s margin. It starts the new task's event at the
suspension start, and the wake heartbeat then merges into it. For the usual case (same task) only the
wake heartbeat is sent.

Nothing is filled when the task on wake is idle (no heartbeat, REQ-015). The task on wake is the
task that is active when the watcher wakes, so a task switched just before the suspend is the one
filled, if the mode allows it.

The modes do not depend on `offline_tag`. The offline tag keeps its own long pulsetime, unchanged.

One INFO log line is written per suspension that was handled, with the result:
`Suspended 71s; backfilled`, `Suspended 71s; not backfilled (excluded)`, or
`Suspended 71s; not backfilled (mode)`.

### Modules

- `crates/aw-taskwarrior/src/timewindow.rs`: the time-window parser (`parse_window`, `instances`) and
  `contains` (is an instant inside a window). Pure, no clock.
- `crates/aw-taskwarrior/src/backfill.rs`: the gap detector (`GapDetector`), `Decision`, `decide`,
  `pulsetime_for`. Pure, no I/O.
- `crates/aw-taskwarrior/src/config.rs`: `backfill` and `backfill_min_gap_seconds`, with the
  `BackfillMode` type and load-time validation through `timewindow::parse_window`.
- `crates/aw-taskwarrior/src/activitywatch.rs`: `send_heartbeat` takes the timestamp as a parameter.
- `crates/aw-taskwarrior/src/main.rs`: the poll loop calls the gap detector, then `decide` and
  `pulsetime_for`, sends the optional anchor heartbeat, and sends the wake heartbeat.

No new dependency. Local time comes from `chrono`, which is already used (see
[../dependencies.md](../dependencies.md)). See [../modules.md](../modules.md) for the items.

### Flow

```mermaid
flowchart TD
    tick[poll tick] --> gap{gap since last tick > backfill_min_gap_seconds?}
    gap -- no --> normal[normal heartbeat]
    gap -- yes --> task{task on wake is idle?}
    task -- yes --> normal
    task -- no --> decide{decide: mode and gap start}
    decide -- skip --> normalp[wake heartbeat, normal pulsetime]
    decide -- excluded --> shortp[wake heartbeat, 1 s pulsetime]
    decide -- fill --> pend{task change pending?}
    pend -- yes --> anchor[anchor heartbeat at gap start, 1 s]
    pend -- no --> fillp[wake heartbeat, gap + 1 s pulsetime]
    anchor --> fillp
```

## Acceptance criteria

- [x] With no `backfill` key, or `backfill = "none"`, behavior is unchanged.
- [x] `backfill = "everything"` fills every suspension with the task on wake.
- [x] `backfill = { tag = [...] }` fills only when the task on wake has one of the listed tags; an empty array is a load error.
- [x] `backfill = { exclude = [...] }` fills a suspension whole unless its start is inside a window; a window that starts later inside the gap does not stop the fill.
- [x] Window values accept ISO 8601 with missing date parts, `am`/`pm` times, `Z` and `+HH:MM` offsets; a missing date part repeats daily.
- [x] An end before the start rolls over to the next day.
- [x] Setting both `tag` and `exclude` in one table, an unknown key, or an invalid window fails at load and names the value.
- [x] A gap at or below `backfill_min_gap_seconds` is not a suspension and is not backfilled.
- [x] An excluded suspension is not bridged by a pulsetime, even for the offline tag.
- [x] One INFO line per suspension that was handled (filled or not), with the result.
- [x] The decision, pulsetime, window check and gap logic are unit-tested without a clock or a server.

## Code references

- Implemented in: `crates/aw-taskwarrior/src/timewindow.rs` (`parse_window`, `instances`, `contains`), `crates/aw-taskwarrior/src/backfill.rs` (`GapDetector`, `decide`, `pulsetime_for`), `crates/aw-taskwarrior/src/config.rs` (`BackfillMode`, `parse_backfill`), `crates/aw-taskwarrior/src/main.rs` (`backfill_pulsetime`), `crates/aw-taskwarrior/src/activitywatch.rs` (`send_heartbeat` with timestamp).
- End-to-end checks of the revision (scratch aw-server on port 5699, scratch XDG dirs, stub `task`,
  daemon paused by SIGSTOP for 70 s), the wake event after each run:
  - `everything`, task active across the suspend: one event, log `backfilled`.
  - `exclude` window containing the suspension start: two events, the gap kept, log `not backfilled (excluded)`.
  - `exclude` window starting later inside the gap: whole gap filled, one event, log `backfilled`.
  - `tag = ["FIELD"]` against an OFFLINE task: one event through the offline pulsetime, log `not backfilled (mode)`.
  - `tag = ["OFFLINE"]`: one event, log `backfilled`.
  - Task switched during the suspend, `everything`: the new task's event starts at the suspension start and covers the gap.
  - Regression, `none`: stop and resume gives two events; task active across a suspend gives one event with no log line.
