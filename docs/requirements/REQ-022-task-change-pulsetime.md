# REQ-022: Short pulsetime for the first heartbeat of a task change

- **Status:** Implemented
- **Added:** 2026-12-20
- **Owner:** maintainer

## Rationale

ActivityWatch merges a heartbeat into the last event only when the data is identical and the
heartbeat's timestamp falls within the heartbeat's own pulsetime after that event ends
(`aw-transform/src/heartbeat.rs`). The server decides; the watcher only sends the pulsetime.

Today every heartbeat of a task uses the long pulsetime (120 s, or 12 h for the offline tag). If a
task is stopped, the machine sleeps, and the same task is started again, the first new heartbeat
merges into the old event. The idle time is absorbed into the task. This happens with backfill off.

The owner wants a task change to start a new event: the first heartbeat of the new task uses a
short pulsetime, and the following heartbeats use the normal pulsetime and merge into that event.

## Design

### Task changes

A poll is a task change when the resolved task differs from the task of the previous poll. The
comparison uses `ActiveTask` equality, so a changed tag counts too. Idle (the default task) is a
task like any other: stopping a task is a change, and so is starting one after an idle period.

Three more rules:

- **Start of the daemon.** The first poll counts as a change, so downtime of the daemon is never
  bridged into an old event.
- **Only after delivery.** The change is cleared only when a heartbeat is delivered to aw-server.
  If the send fails, the next heartbeat still uses the short pulsetime.
- **Provider failure.** A failed poll returns the last known task, which is equal to the previous
  task, so it is not a change.

### Pulsetime

- The first delivered heartbeat of a change uses `task_change_pulsetime_seconds` (default 3 s).
- Later heartbeats use the normal pulsetime from REQ-016 and the offline tag rule (unchanged).

### Interaction with backfill (REQ-021)

Backfill sends one wake heartbeat for a suspension. Its pulsetime is the gap length plus 1 s when the
suspension is filled, 1 s when it is excluded, and the normal pulsetime when it is skipped
(REQ-021, `backfill::pulsetime_for`). REQ-022 then takes the shorter of that value and the task-change
value while a change is pending.

- A task that stays active across a suspension is not a change; its events keep bridging and backfill
  fills as before.
- A stopped task that is started again after a suspension is a change. Its resume is a new event and the
  idle time stays a gap. Backfill does not fill it either, because nothing is active on the wake tick.
- If a suspension is filled and a change is pending, one anchor heartbeat of the new task at the
  suspension start (1 s pulsetime) comes first. It is the new task's first event and clears the change,
  so the wake heartbeat merges into it. If the suspension is not filled, the wake heartbeat is the first
  heartbeat of the change and uses the short pulsetime.

### Configuration

`task_change_pulsetime_seconds` in `[aw-taskwarrior]`, a non-negative integer, default 3. Setting `0`
always starts a new event, because the next poll is later than the end of the previous event.

### Modules

- New `crates/aw-taskwarrior/src/taskchange.rs`: `ChangeTracker` (`observe`, `pending`, `sent`) and
  `pick_pulsetime`. Pure, no clock.
- `crates/aw-taskwarrior/src/config.rs`: `task_change_pulsetime_seconds`.
- `crates/aw-taskwarrior/src/main.rs`: calls `observe` after `resolve_task`, picks the pulsetime,
  and calls `sent` after each delivered heartbeat (including the anchor heartbeat).
- `crates/aw-taskwarrior/src/activitywatch.rs`: unchanged.

See [../modules.md](../modules.md) for the items.

### Flow

```mermaid
flowchart TD
    poll[poll] --> resolve[resolve task]
    resolve --> observe[ChangeTracker.observe task]
    observe --> idle{task to send?}
    idle -- no --> poll
    idle -- yes --> pending{change pending?}
    pending -- yes --> short[pulsetime = task_change_pulsetime_seconds]
    pending -- no --> normal[pulsetime = normal]
    short --> send[send heartbeat]
    normal --> send
    send --> ok{delivered?}
    ok -- yes --> clear[ChangeTracker.sent]
    ok -- no --> poll
    clear --> poll
```

## Acceptance criteria

- [x] The first delivered heartbeat after a task change uses `task_change_pulsetime_seconds`.
- [x] Later heartbeats of the same task use the normal pulsetime.
- [x] A switch from one task to another starts a new event.
- [x] Stop, idle, then the same task again starts a new event.
- [x] The first poll after daemon start is a change.
- [x] A failed send keeps the change pending until a heartbeat is delivered.
- [x] A failed poll (last known task reused) is not a change.
- [x] A change in the tags alone counts as a change.
- [x] The tracker and the pulsetime choice are unit-tested without a clock or a server.
- [x] Backfill follows REQ-021 (whole-suspension pulsetime); the anchor heartbeat is the only change for a pending task change, as described above.

## Code references

- Implemented in: `crates/aw-taskwarrior/src/taskchange.rs` (`ChangeTracker`, `pick_pulsetime`; tests in the same module), `crates/aw-taskwarrior/src/config.rs` (`task_change_pulsetime_seconds`), `crates/aw-taskwarrior/src/main.rs` (`change_tracker.observe`, `pick_pulsetime`, `send_and_observe`, `backfill_gap`).
- Checked end to end with the daemon against a scratch aw-server (port 5699, scratch XDG dirs, a stub `task` driven by a state file, daemon paused with SIGSTOP where a suspend is simulated):
  - OFFLINE task stopped, suspended, resumed (`none`): two events, the idle time stays a gap.
  - OFFLINE task active across a suspend (`none`): one event, as before.
  - Switch T1 to T2 across a suspend (`none`): two events.
  - Daemon restarted with the same task after 5 s: two events.
  - `everything` with a task active across a suspend: one event covering the suspend.
  - aw-server down when the same task resumes, back after 6 s: two events. Control with the pulsetime set to 43200: one event, so the split comes from the short first heartbeat that stayed pending through the failed sends.
