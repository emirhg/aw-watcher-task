# REQ-022: Short pulsetime for the first heartbeat of a task change

- **Status:** Documented, not implemented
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

Backfill beats carry their own pulsetimes (1 s for the start beat, segment length plus 1 s for the
end beat). So backfill works as before, and the wake heartbeat keeps the normal pulsetime when the fill
reaches now.

- A task that stays active across a suspension is not a change; its events keep bridging and backfill
  fills as before.
- A stopped task that is started again after a suspension is a change. Its resume is a new event and the
  idle time stays a gap. Backfill does not fill it either, because nothing is active on the wake tick.
- If backfill sends its first beat for a change, that beat is the first event of the new task and clears
  the change. The wake heartbeat then uses the normal pulsetime. If nothing is backfilled, the wake
  heartbeat is the first one and uses the short pulsetime.

### Configuration

`task_change_pulsetime_seconds` in `[aw-taskwarrior]`, a non-negative integer, default 3. Setting `0`
always starts a new event, because the next poll is later than the end of the previous event.

### Modules

- New `crates/aw-taskwarrior/src/taskchange.rs`: `ChangeTracker` (`observe`, `pending`, `sent`) and
  `pick_pulsetime`. Pure, no clock.
- `crates/aw-taskwarrior/src/config.rs`: `task_change_pulsetime_seconds`.
- `crates/aw-taskwarrior/src/main.rs`: calls `observe` after `resolve_task`, picks the pulsetime,
  and calls `sent` after each delivered heartbeat (including backfill beats).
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

- [ ] The first delivered heartbeat after a task change uses `task_change_pulsetime_seconds`.
- [ ] Later heartbeats of the same task use the normal pulsetime.
- [ ] A switch from one task to another starts a new event.
- [ ] Stop, idle, then the same task again starts a new event.
- [ ] The first poll after daemon start is a change.
- [ ] A failed send keeps the change pending until a heartbeat is delivered.
- [ ] A failed poll (last known task reused) is not a change.
- [ ] A change in the tags alone counts as a change.
- [ ] The tracker and the pulsetime choice are unit-tested without a clock or a server.
- [ ] Backfill behavior from REQ-021 is unchanged apart from the first-beat rule above.

## Code references

Empty until implemented.
