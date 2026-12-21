# Architecture

aw-taskwarrior is a single-process polling daemon. Every few seconds it asks TaskWarrior which task is active, then sends one heartbeat to an ActivityWatch server. ActivityWatch merges heartbeats into time spans.

## System context

```mermaid
flowchart LR
    user([User]) -->|starts/stops tasks| tw[TaskWarrior CLI<br/>task rc.hooks:off +ACTIVE export]
    daemon[aw-taskwarrior daemon] -->|via TaskProvider| prov[active-task provider]
    prov -->|cli: spawns and reads JSON| tw
    daemon -->|create bucket, heartbeat HTTP| aws[ActivityWatch server<br/>aw-server, host and port from aw-client.toml, default 127.0.0.1:5600]
    awqt[aw-qt] -.->|discovers aw-* binaries, optional autostart| daemon
    aws --> ui[ActivityWatch UI]
```

External parts:
- **TaskWarrior CLI (`task`)**: source of the active-task state for the `cli` provider. Run with hooks disabled.
- **ActivityWatch server (`aw-server`)**: receives the bucket and heartbeats over HTTP.
- **aw-qt**: optional. It starts the daemon when listed in its `autostart_modules`.

### Provider seam (REQ-006)

The watcher never calls `task` itself. It holds a `Box<dyn TaskProvider>` built from config (`provider = "cli"` by default; `provider = "http"` reads from the task-rest API). Each provider crate is selected by a Cargo feature, and both are on by default. The library provider (REQ-008) will plug into the same seam and is not implemented yet.

The HTTP provider logs in to `GET /auth` with Basic credentials from config when they are set, then reads the active tasks with `GET /?status=pending&start.any=` and the token. Without credentials (task-rest local mode, REQ-012) it reads the same filtered list with no login. See [REQ-007](requirements/REQ-007-http-task-provider.md), [REQ-010](requirements/REQ-010-task-rest-attribute-filter.md) and [REQ-012](requirements/REQ-012-http-provider-optional-auth.md).

## Startup

```mermaid
flowchart TD
    A([main]) --> B[config::load]
    B -->|error| X1[log error, exit 1]
    B -->|ok or defaults| P[providers::build]
    P -->|unknown or not compiled in| X4[log error, exit 1]
    P -->|ok| C[install Ctrl-C/SIGTERM handler]
    C --> D[AwTaskWatcherClient::new]
    D -->|error| X2[log error, exit 1]
    D -->|ok| E[log bucket id]
    E --> F{ensure_bucket_with_shutdown_check}
    F -->|shutdown requested| X3[exit 0]
    F -->|bucket ready or exists| G[last_known_task = default_task]
    G --> H([enter poll loop])
```

The provider is built before any network I/O, so a bad `provider` value fails immediately.

`ensure_bucket_with_shutdown_check` retries forever. Each failed attempt logs an error and waits 30 seconds, checking the shutdown flag once per second.

## Poll loop

```mermaid
sequenceDiagram
    autonumber
    participant M as main loop
    participant P as providers::resolve_task
    participant T as CliProvider
    participant TW as task CLI
    participant A as activitywatch
    participant S as aw-server

    loop every poll_interval_seconds (default 5)
        M->>P: resolve_task(provider, last_known_task)
        P->>T: active_task()
        T->>TW: task rc.hooks:off +ACTIVE export
        alt query succeeds
            TW-->>T: JSON array (possibly empty)
            T-->>P: ActiveTask (latest start, or default)
            P->>P: last_known_task = task
        else spawn, timeout (default 5s), non-zero exit, bad JSON
            T-->>P: ProviderError
            P->>P: report failure to task-source LinkMonitor, reuse last_known_task
        end
        P-->>M: ActiveTask
        M->>M: heartbeat_task(task, cfg)
        alt Some(task)
            M->>M: select_pulsetime(task, cfg)
            M->>A: send_heartbeat(task, pulsetime)
            A->>S: heartbeat(bucket, event, pulsetime)
            S-->>A: ok or error
            A-->>M: Result (reported to aw-server LinkMonitor, loop continues)
        else None (idle and no_task_title empty)
            M->>M: no heartbeat, log idle once
        end
        M->>M: sleep, checking shutdown every 200 ms
    end
```

Key rules:
- The active task is the one with the most recent `start` timestamp. Tasks with an unparseable `start` sort last.
- With no active task, no heartbeat is sent by default, so the idle time shows as a gap. If `no_task_title` is set in `aw-taskwarrior.toml` (non-empty after trimming), the heartbeat carries that title instead (REQ-015).
- Pulsetime depends on the task's tags. A task with the offline tag gets the long pulsetime (12 h by default), so a suspend does not split its span. Other tasks get 120 s.
- Empty values are omitted from the heartbeat data: project, tags and uuid are left out when empty or absent.
- After a suspension, the `backfill` mode (REQ-021) decides whether the whole suspension is filled, through the pulsetime of the wake heartbeat. Default `none` changes nothing.
- The first delivered heartbeat of a task change (including the first poll after start) uses `task_change_pulsetime_seconds` (default 3 s), so it starts a new event. Later heartbeats use the normal pulsetime (REQ-022).

## Backfill of suspended time (REQ-021)

When the gap between two poll ticks is longer than `backfill_min_gap_seconds` (wall clock), the
machine was suspended. The watcher decides once whether the whole suspension is filled, and sets the
pulsetime of the wake heartbeat from that decision. The server only merges (REQ-021 revision).

```mermaid
sequenceDiagram
    autonumber
    participant M as main loop
    participant G as GapDetector
    participant B as backfill
    participant A as activitywatch
    participant S as aw-server

    M->>G: observe(now)
    alt no gap, or gap at or below threshold
        G-->>M: None
    else suspension [gap_start, now]
        G-->>M: Span
        M->>B: decide(mode, task on wake, span)
        B-->>M: Fill, Skip or Excluded
        M->>B: pulsetime_for(decision, span, normal)
        opt Fill and a task change is pending
            M->>A: anchor heartbeat at gap_start, 1 s pulsetime
            A->>S: heartbeat
        end
        M->>A: wake heartbeat at now, with the pulsetime
        A->>S: heartbeat
    end
```

- `Fill`: pulsetime is the gap length plus 1 s, so the whole suspension merges into the task's event.
- `Excluded`: pulsetime is 1 s, so the suspension stays a gap, even for the offline tag.
- `Skip` (`none`, or a tag miss): the normal pulsetime, as with backfill off.
- `exclude` is decided by the suspension start only (`gap_start` inside a window). Partly covered
  windows are not trimmed.
- An idle task on wake sends nothing (REQ-015).

## Connectivity logging (REQ-016)

Each link has a state: `Unknown` at start, then `Up` or `Down`. Only transitions are logged.

```mermaid
stateDiagram-v2
    [*] --> Unknown
    Unknown --> Down: failure (log lost)
    Unknown --> Up: success (silent)
    Up --> Up: success (silent)
    Up --> Down: failure (log lost)
    Down --> Down: failure (silent)
    Down --> Up: success (log recovered, duration)
```

The two links are `task provider '<name>'` and `ActivityWatch server`. Both use the wall clock, so the outage length includes time asleep.

## Shutdown

```mermaid
flowchart LR
    S1[Ctrl-C or SIGTERM] --> S2[ctrlc handler sets AtomicBool shutdown]
    S2 --> S3[sleep loop breaks within 200 ms]
    S3 --> S4[poll loop condition fails]
    S4 --> S5[log exit message, process exit 0]
```

Shutdown is also honored during startup retries and during the sleep between polls. An in-flight heartbeat or `task` query is not interrupted.

## Failure handling

| Failure | Behavior |
|---------|----------|
| Provider error (for `cli`: `task` missing, timed out, non-zero exit, or invalid JSON; for `http`: unreachable, timeout, auth rejected) | Log once when the link goes down, log once with the outage length when it recovers, reuse last known task (REQ-016) |
| Unknown or not compiled-in provider name | Fatal at startup, exit 1 |
| Invalid provider settings (e.g. `timeout_seconds = 0`) | Fatal at startup, exit 1 |
| ActivityWatch unreachable at startup | Log error, retry every 30 s until reachable or shutdown |
| Heartbeat fails (transport error) | Log once when aw-server goes down, log once with the outage length on recovery; next poll sends again (REQ-016) |
| `aw-client.toml` or `aw-taskwarrior.toml` unreadable or malformed, or an unknown key in `[aw-taskwarrior]` | Fatal, exit 1; the message names the file |
| Either config file missing | Use built-in defaults |

## Design decisions

- **Polling, not hooks.** One long-running daemon replaces per-event processes spawned by TaskWarrior hooks. (Source: README.)
- **Server-side gap merging.** Dynamic pulsetime replaces the client-side AFK-based backfill.
- **Graceful degradation.** A failed `task` query reuses the last known state. An unreachable server is retried indefinitely.
- **stdout/stderr logging only.** No log files, so aw-qt can read the output.
- **Zero-config default.** Every setting has a built-in default in `crates/aw-taskwarrior/src/config.rs`.
- **ActivityWatch config convention.** Settings live in `~/.config/activitywatch/aw-taskwarrior/aw-taskwarrior.toml`. The server host and port are read from `aw-client.toml`, so there is one source of truth for the server (REQ-009).
- **Plugin-style providers.** The watcher depends only on the `TaskProvider` trait. Each source is a separate crate, selected by config and a Cargo feature (REQ-006).

## Known issue

`CliProvider::query` (in `crates/aw-taskwarrior-provider-cli/src/lib.rs`) spawns `task` once to wait for it to exit, then runs it a second time with `.output()` to collect stdout. The first run's output is discarded. Each poll therefore starts TaskWarrior twice. Tracked in [STATUS.md](STATUS.md).
