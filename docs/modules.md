# Modules

The repository is a Cargo workspace (`crates/*`) with four crates. The watcher (package `aw-taskwarrior`, executable `aw-watcher-task`) contains seven modules. The provider crate and the core crate hold the task-source logic and the shared interface.

## Crate dependency graph

```mermaid
flowchart TD
    watcher[aw-taskwarrior<br/>binary: aw-watcher-task] --> core[aw-taskwarrior-core]
    watcher -. feature provider-cli, default .-> cli[aw-taskwarrior-provider-cli]
    watcher -. feature provider-http, default .-> http[aw-taskwarrior-provider-http]
    cli --> core
    http --> core
    watcher -.-> aw[(aw-client-rust, aw-models)]
    cli -.-> tw[(task CLI)]
    http -.-> rest[(task-rest API over HTTP)]
```

`aw-taskwarrior-core` has no dependencies. The watcher never imports provider internals; it reaches a provider only through `providers.rs` and the `TaskProvider` trait.

## Watcher module graph

```mermaid
flowchart TD
    main[main.rs] --> config[config.rs]
    main --> providers[providers.rs]
    main --> connectivity[connectivity.rs]
    main --> activitywatch[activitywatch.rs]
    main --> backfill[backfill.rs]
    main --> log[log.rs]
    backfill --> timewindow[timewindow.rs]
    config --> timewindow
    providers --> config
    providers --> log
    providers --> connectivity
    providers --> core[aw-taskwarrior-core]
    activitywatch --> config
    activitywatch --> log
    activitywatch --> core
    connectivity --> log
```

`timewindow` and `log` do not depend on other project modules.

---

## aw-taskwarrior-core (`crates/aw-taskwarrior-core/src/lib.rs`)

**Responsibility:** the shared model and the interface every provider implements. Zero dependencies.

| Item | Kind | Notes |
|------|------|-------|
| `ActiveTask` | struct | `uuid: Option<String>`, `title`, `project`, `tags`. The task currently being tracked. |
| `ActiveTask::default_task()` | fn | Empty title, no uuid, empty project and tags. Means "no task active"; the watcher decides what to send (REQ-015). |
| `TaskProvider` | trait (`Send`) | `name(&self) -> &'static str`; `active_task(&self) -> Result<ActiveTask, ProviderError>` |
| `ProviderError` | enum | `Unavailable(String)`, `Timeout`, `InvalidResponse(String)`, `InvalidConfig(String)`. Implements `Display` and `Error`. |

- Tests: none (behavior is covered by the watcher and provider tests).

## aw-taskwarrior-provider-cli (`crates/aw-taskwarrior-provider-cli/src/lib.rs`)

**Responsibility:** the CLI provider. Runs `task rc.hooks:off +ACTIVE export` and turns its JSON into one `ActiveTask`.

| Item | Kind | Notes |
|------|------|-------|
| `NAME` | const | `"cli"`. Used in config (`provider = "cli"`) and logs. |
| `create(settings: Option<&toml::Table>)` | fn | Builds the provider from `[aw-taskwarrior.providers.cli]`. Key `timeout_seconds`: positive integer, default 5. Any other value gives `InvalidConfig`. |
| `CliProvider` | struct | Holds the timeout. `new(Duration)`. Implements `TaskProvider`. |
| `CliProvider::active_task` (via trait) | fn | Maps `TaskQueryError` to `ProviderError`: `Timeout` to `Timeout`, `InvalidJson` to `InvalidResponse`, `Spawn` and `NonZeroExit` to `Unavailable` |
| `RawTwTask` | struct | JSON shape: `uuid`, `description`, `project`, `tags`, `start` (`YYYYMMDDTHHMMSSZ`) |
| `TaskQueryError` | enum | `Spawn`, `Timeout`, `NonZeroExit`, `InvalidJson`. Internal to the crate. |
| `CliProvider::query()` | fn (private) | Empty output or empty array gives the default task. Otherwise picks the latest task. |
| `run_task_export_with_timeout()` | fn (private) | Spawns `task`, polls for exit every 50 ms, kills it on timeout. See the known issue in [architecture.md](architecture.md). |
| `pick_latest()` | fn (private) | Sorts by parsed `start`, newest first |
| `parse_tw_timestamp()` | fn (private) | Parses the TaskWarrior timestamp format. Invalid values give `None`. |

- Tests (11): empty array, single task, missing project, most recent start wins, unparseable start sorts last, timestamp format, invalid timestamp, and `create` with no settings, a valid timeout, a non-positive timeout, and a non-integer timeout.

## aw-taskwarrior-provider-http (`crates/aw-taskwarrior-provider-http/src/lib.rs`)

**Responsibility:** the HTTP provider for task-rest (REQ-007). With `username` and `password` it authenticates with `GET /auth` (Basic) and sends the token in `x-access-tokens`; without them it uses task-rest local mode (REQ-012). It lists tasks with `GET /?status=pending&start.any=` (REQ-010) and picks the latest started task on the client side. Unknown settings are rejected (REQ-013).

| Item | Kind | Notes |
|------|------|-------|
| `NAME` | const | `"http"`. Used in config (`provider = "http"`) and logs. |
| `create(settings: Option<&toml::Table>)` | fn | Builds the provider from `[aw-taskwarrior.providers.http]`. Keys: `base_url` (required; http or https; no user info, query or fragment; a path prefix is kept), `username` and `password` (both or neither, non-empty), `timeout_seconds` (positive integer, default 5). Any unknown key, or invalid value, gives `InvalidConfig` naming the key. No network I/O. |
| `HttpProvider` | struct | Holds the blocking client, the base URL, the credentials and the cached JWT (`Mutex<Option<String>>`). Its `Debug` output hides the password and token. |
| `HttpProvider::active_task` (via trait) | fn | Uses the cached token or authenticates. On `401`, re-authenticates once and retries. Second `401` gives `Unavailable("authentication rejected: ...")`. |
| `select_active()` | fn (private) | Keeps tasks with `status == "pending"` and a `start`. Picks the latest start; ties go to the higher `id`; unparseable starts sort last. No match gives `ActiveTask::default_task()`. |
| `read_active_task()` | fn (private) | Maps a response: `401` to auth rejected; a `message` object with `type == "error"` to `Unavailable(description)`; other non-2xx to `Unavailable("HTTP <code>")`; non-JSON on 2xx or a missing `tasks` list to `InvalidResponse`. |
| `ApiTask` | struct (private) | One task from task-rest: `id`, `description`, `status`, `start` (RFC 2822 text), `project`, `tags`, `uuid`. Missing optional fields default. |
| `live_task_rest_returns_active_task` | test (ignored) | Needs a running task-rest and `TASK_REST_URL`; `TASK_REST_USER` and `TASK_REST_PASSWORD` are optional (absent = local mode). Run with `cargo test -p aw-taskwarrior-provider-http -- --ignored --nocapture`. |

- Local mode (REQ-012): with neither `username` nor `password`, no `/auth` request and no token header are sent; a `401` reports "server requires authentication". `ACTIVE_FILTER` (`status=pending`, `start.any=`) is sent on every list request (REQ-010).
- Tests (49, plus the ignored live test): settings validation (required keys, unknown keys rejected, scheme, user info, query, empty values, timeout, path prefix, username and password set together, Debug hides secrets); `/auth` errors (non-JSON `200`, `500`, timeout, REQ-013); a lone unparseable `start` (REQ-013); local-mode requests and errors; `/auth` `404` hint; the filtered fixture (`tests/fixtures/task_list_active.json`); RFC 2822 offsets resolve to the same instant; selection on the captured fixtures (`tests/fixtures/task_list.json` and `task_list_head.json`, real task-rest responses): latest start with id tie-break, active set, project and tags mapping, pending without start, completed or deleted tasks, empty list, unparseable start, recurring and waiting tasks, newer fields ignored; HTTP flow against a loopback mock server: auth then list with the token header, cached token reuse, expired token replaced and retried, second rejection with no secrets in the error, wrong password, error message bodies, non-JSON bodies, `500` without JSON, sync-style 200 errors, connection refused, timeout.
- The mock server binds only to `127.0.0.1` on port 0. The test suite makes no other network calls.

---

## aw-taskwarrior (watcher) (`crates/aw-taskwarrior/src/main.rs`)

### main.rs

**Responsibility:** entry point. Loads config, builds the provider, installs the shutdown handler, creates the ActivityWatch client, and runs the poll loop.

- Private functions: `main`, `sleep_with_shutdown_check(Duration, &Arc<AtomicBool>)`.
- Uses: `config::load`, `providers::build`, `providers::resolve_task`, `activitywatch::AwTaskWatcherClient`, `activitywatch::select_pulsetime`, `activitywatch::heartbeat_task`, `backfill::GapDetector`, `backfill::plan_segments`, `backfill::heartbeat_plan`, `backfill::wake_pulsetime`, `taskchange::ChangeTracker`, `taskchange::pick_pulsetime`, `connectivity::LinkMonitor`, `connectivity::observe`, `ActiveTask::default_task`, `log::*`.
- Startup order: config, provider (fails fast, before any network I/O), signal handler, ActivityWatch client, bucket.
- Tests: none.

### config.rs

**Responsibility:** runtime settings with defaults, following the ActivityWatch config convention (REQ-009). Server host and port come from `~/.config/activitywatch/aw-client/aw-client.toml`; daemon settings come from `~/.config/activitywatch/aw-taskwarrior/aw-taskwarrior.toml`, section `[aw-taskwarrior]`. Both files are optional. Base directory: `dirs::config_dir()` on Linux and macOS, `%LOCALAPPDATA%` (`dirs::data_local_dir()`) on Windows (REQ-014).

| Item | Kind | Notes |
|------|------|-------|
| `Config` | struct | Fields: `poll_interval_seconds` (5), `aw_server_host` ("127.0.0.1", from aw-client.toml), `aw_server_port` (5600, from aw-client.toml), `api_key` (None), `offline_tag` ("OFFLINE"), `online_pulsetime_seconds` (120), `offline_pulsetime_seconds` (43200), `no_task_title` (empty: no heartbeat while idle, REQ-015), `backfill` (`BackfillMode::None`, REQ-021), `backfill_min_gap_seconds` (60, REQ-021), `task_change_pulsetime_seconds` (3, REQ-022), `provider` ("cli"), `providers` (empty table) |
| `BackfillMode` | enum | `None`, `Everything`, `Tags(Vec<String>)`, `Exclude(Vec<String>)` (raw window strings, validated at load). Read from `backfill` as a string or a one-key table (REQ-021). |
| `ConfigLoadError` | enum | `Io { path, source }`, `Parse { path, source }`, `InvalidValue { path, message }`. All are fatal at startup and name the file. |
| `config_path()` | fn | Path of `aw-taskwarrior.toml`, or None if no config dir exists |
| `client_config_path()` | fn | Path of `aw-client.toml`, or None if no config dir exists |
| `load(testing: bool)` | fn | Reads `aw-client.toml` (`[server]`, or `[server-testing]` when testing; port may be a string or an integer), then `aw-taskwarrior.toml` (`[aw-taskwarrior]`, or `[aw-taskwarrior-testing]`). Missing files give defaults. If `aw-taskwarrior.toml` is missing, it is first created from `examples/aw-taskwarrior.toml` with every key commented out; a creation failure is logged and the defaults are used (REQ-014). Testing mode defaults the port to 5666. Always called with `false` until REQ-001. |

- Private types: `ClientFile`/`ServerSection`/`PortValue` (aw-client.toml), `OwnFile`/`Section` (aw-taskwarrior.toml). `Section` rejects unknown keys, so a removed `aw_server_host` or `aw_server_port` fails at startup.
- Private functions: `load_from(client_path, own_path, testing)` (testable core of `load`), `read_optional`, `apply_client_file`, `apply_own_file`, `component_path`, `base_config_dir`, `commented_example`, `comment_out_keys`, `create_default_file` (writes only when the file is absent, `create_new`).
- Embedded constant: `EXAMPLE_CONFIG` (`include_str!` of `examples/aw-taskwarrior.toml`).
- The old path `~/.config/aw-taskwarrior/config.toml` is never read.

- `providers` holds the raw `[aw-taskwarrior.providers.<name>]` tables. The watcher does not interpret them; they are passed to the chosen provider's `create()`.
- Tests (41): task change pulsetime (default 3, read, zero accepted, negative rejected); backfill mode values (none, everything, tag and exclude arrays, minimum gap), bad shapes rejected (both keys, empty array, unknown key, wrong types), a bad window named in the error; first run (commented example has no active keys; created file loads as defaults; existing file kept; unwritable location is an error; base directory per platform); defaults and provider default; config paths follow the convention; aw-client.toml with string port, integer port, missing keys, testing section, ignored sections, non-numeric port, malformed file; aw-taskwarrior.toml full section, partial section, nested provider settings, removed server key rejected and named, testing section, ignored sections, wrong type; `load_from` with no files, missing files, testing defaults, both files, malformed file names its path.

### providers.rs

**Responsibility:** the only watcher file that knows which providers exist. Selects the provider from config and applies the watcher's failure policy.

| Item | Kind | Notes |
|------|------|-------|
| `build(&Config)` | fn | Matches `cfg.provider`. Each provider is one `cfg(feature)` arm. An unknown or not-compiled name gives `Err("provider '<name>' is not available; rebuild with the matching feature")`. |
| `resolve_task(&dyn TaskProvider, &mut ActiveTask, &mut LinkMonitor)` | fn | On success, updates `last_known`, returns the task, and reports success to the monitor. On error, reports the failure to the monitor (state transition logging, REQ-016) and returns `last_known`. No per-poll error line. |

- `build()` also has an `http` arm (feature `provider-http`) that passes `[aw-taskwarrior.providers.http]` to `aw_taskwarrior_provider_http::create`.
- Tests (6): success updates last known, failure returns last known, failure before any success returns the default, unknown provider is an error, `http` without settings names `base_url`, default provider builds `cli`.

### activitywatch.rs

**Responsibility:** ActivityWatch client wrapper: bucket creation, heartbeat construction, and pulsetime choice.

| Item | Kind | Notes |
|------|------|-------|
| `AwTaskWatcherClient` | struct | Holds `AwClient` and the bucket id |
| `new(&Config)` | fn | Bucket id is `aw-watcher-taskwarrior_{hostname}`. Client name "aw-taskwarrior". |
| `bucket_id()` | fn | Returns the bucket id |
| `ensure_bucket_with_shutdown_check(&Arc<AtomicBool>)` | fn | Creates bucket type `task-activity`. Treats "304" or "already exists" as success. Retries every 30 s. |
| `send_heartbeat(&ActiveTask, f64, DateTime<Utc>)` | fn | Builds event data with only non-empty fields: `title`, `project`, `tags`, `uuid`. Duration is zero. The timestamp is a parameter so backfill can send past times (REQ-021). |
| `send_and_observe(...) -> bool` | fn (main.rs) | Sends one heartbeat and reports the result to the aw-server monitor (REQ-016). Returns `true` on delivery, so the caller can clear a pending task change (REQ-022). |
| `select_pulsetime(&ActiveTask, &Config)` | fn | Offline pulsetime if any tag equals `offline_tag`, otherwise online pulsetime |
| `heartbeat_task(&ActiveTask, &Config)` | fn | `None` when the task is `default_task()` and `no_task_title` is empty after trimming (no heartbeat). For `default_task()` with a title set, returns the task with that title. Any other task is returned unchanged. (REQ-015) |

- Tests (7): pulsetime choice (offline tag present, absent, custom tag name); idle title selection (REQ-015): idle with no title sends nothing, a blank title sends nothing, a title sends only the title, a real task is unchanged.

### connectivity.rs

**Responsibility:** tracks one link (task source or aw-server) as `Unknown`, `Up` or `Down`, and logs only the transitions (REQ-016). The state logic takes `now` as a parameter, so tests need no real clock.

| Item | Kind | Notes |
|------|------|-------|
| `Link` | enum | `Provider(&'static str)` for the task source (its provider name), `AwServer` for aw-server. |
| `LinkMonitor` | struct | Holds the `Link` and the state. `new(Link)` starts in `Unknown`. |
| `Transition` | enum | `Lost { error }` on the first failure after `Up` or `Unknown`; `Recovered { down_for, failed_polls }` on the first success after `Down`. |
| `LinkMonitor::record_ok(now)` / `record_err(error, now)` | fn | Update the state and return `Some(Transition)` only when the state changes. |
| `describe(Link, &Transition)` | fn | Builds the log message for a transition. Error text is put on one line. |
| `format_duration(chrono::Duration)` | fn | `1h 02m 03s`, `4m 05s`, `12s`. |
| `observe(&mut LinkMonitor, Result<(), &str>)` | fn | Reads `Utc::now()`, calls the monitor, and writes `Lost` with `log_error` and `Recovered` with `log_info`. |

- Private types: `State` (`Unknown`, `Up`, `Down { since, failed_polls }`).
- Tests (12): first failure, repeated failures counted, recovery with duration and count, silent `Unknown` and `Up` successes, new outage after recovery, `describe` for both links, multi-line error kept on one line, `format_duration`, links independent.

### timewindow.rs

**Responsibility:** parses and resolves the exclude windows of `backfill` (REQ-021). Pure: the zone and the days come from the caller, so no clock is read.

| Item | Kind | Notes |
|------|------|-------|
| `ExcludeWindow` | struct | One parsed `START/END` window: two `TimeSpec` values |
| `TimeSpec` | struct | Optional year, month, day; hour, minute, second; optional fixed offset |
| `parse_window(&str)` | fn | Validates one window. Error names the value. Accepts ISO 8601 with missing date parts, `am`/`pm`, `Z`, `+HH:MM` |
| `resolve(&ExcludeWindow, day range, zone)` | fn | Instances of the window on each day of the range that matches its date parts. An end before the start rolls to the next day |

- Tests: full ISO with offset; time only; `12pm`/`1:30pm`; date-only and missing time rejected; missing date parts repeat daily; end before start rolls over; invalid input names the value.

### backfill.rs

**Responsibility:** fills suspended time (REQ-021). Detects a suspension from the gap between poll ticks, plans the segments the mode allows, and builds the heartbeat sequence. No I/O.

| Item | Kind | Notes |
|------|------|-------|
| `GapDetector` | struct | Holds the last tick. `new(min_gap_seconds)`, `observe(now) -> Option<Span>`. A gap above `backfill_min_gap_seconds` is a suspension, returned as the span since the last tick. The first tick and a clock that went backwards give `None`. |
| `Span` | struct | `start`, `end` (UTC). A time span. |
| `Beat` | struct | `at`, `pulsetime` (seconds). One planned backfill heartbeat. |
| `plan_segments(&BackfillMode, &ActiveTask, Span)` | fn | Returns the allowed segments: nothing (`none`, tag miss), the whole gap, or the gap minus the union of the windows (`exclude`). Windows are parsed here; the config already validated them. |
| `heartbeat_plan(&[Span])` | fn | Two beats per segment. Start beat: 1 s pulsetime. End beat: segment length plus 1 s |
| `wake_pulsetime(&BackfillMode, &[Span], now, normal)` | fn | Pulsetime of the normal heartbeat after a suspension. In `exclude` mode: 1 s when the last segment does not reach now, otherwise `normal`. Other modes: `normal`. |

- Tests (26): none, everything, tag match and miss, exclude full cover, partial overlap trimmed, middle window splits, multiple windows OR, overlapping windows merge, daily window over a long gap, midnight crossing, one-off window on another day ignored, offset window, heartbeat plan, wake pulsetime, gap threshold, first tick, clock backwards.

### taskchange.rs

**Responsibility:** detects a task change between polls and picks the pulsetime of the first heartbeat after it (REQ-022). Pure, no clock.

| Item | Kind | Notes |
|------|------|-------|
| `ChangeTracker` | struct | Holds the previous task and a `pending` flag. Starts pending (the first poll after start is a change). |
| `ChangeTracker::observe(&ActiveTask)` | fn | Sets pending when the task differs from the previous poll, including idle and tag changes. |
| `ChangeTracker::pending()` | fn | True while the change has not been delivered. |
| `ChangeTracker::sent()` | fn | Clears pending. Called only after a heartbeat is delivered. |
| `pick_pulsetime(pending, change_seconds, normal)` | fn | `change_seconds` while pending, else `normal`. |

- Tests (11): startup pending; same task after `sent` not pending; switch to another task; stop, idle, resume is a change; failed poll (last known task) is not a change; pending stays until `sent`; tag change counts; `pick_pulsetime` both branches.

### log.rs

**Responsibility:** timestamped logging to stdout (info) and stderr (error). No levels beyond these two, no files.

| Item | Kind | Notes |
|------|------|-------|
| `log_info(&str)` | fn | `[RFC3339 timestamp] INFO  msg` on stdout |
| `log_error(&str)` | fn | `[RFC3339 timestamp] ERROR msg` on stderr |

- Tests: none.

---

## Test summary

175 unit tests, all run with `cargo test` from the repository root, plus 1 live test that is ignored by default:

| Crate | Tests |
|-------|-------|
| aw-taskwarrior-core | 0 |
| aw-taskwarrior-provider-cli | 11 |
| aw-taskwarrior-provider-http | 49 (+1 ignored live test) |
| aw-taskwarrior (watcher) | 115 (config 41, timewindow 12, backfill 26, taskchange 11, connectivity 12, activitywatch 7, providers 6) |
