# Requirements

Each requirement has its own file, written from [_template.md](_template.md). Write or update the requirement here before writing code for it.

| ID | Title | Status |
|----|-------|--------|
| [REQ-001](REQ-001-testing-flag.md) | `--testing` flag using a `_testing` bucket suffix | Documented, not implemented |
| [REQ-002](REQ-002-cli-overrides.md) | CLI arguments for host, port and API key override | Documented, not implemented |
| [REQ-003](REQ-003-log-levels.md) | Structured logging with configurable levels | Documented, not implemented |
| [REQ-004](REQ-004-health-metrics.md) | Performance metrics and health reporting | Documented, not implemented |
| [REQ-005](REQ-005-event-categories.md) | Event categorization by task type or project | Documented, not implemented |
| [REQ-006](REQ-006-provider-plugin-architecture.md) | Plugin-style active-task providers as Cargo workspace crates | Implemented |
| [REQ-007](REQ-007-http-task-provider.md) | HTTP REST task provider (task-rest) | Implemented |
| [REQ-008](REQ-008-library-task-provider.md) | In-process library task provider | Documented, not implemented |
| [REQ-009](REQ-009-activitywatch-config-convention.md) | Follow the ActivityWatch config convention; server settings from aw-client.toml | Implemented |
| [REQ-010](REQ-010-task-rest-attribute-filter.md) | Server-side task filtering in task-rest | Implemented |
| [REQ-011](REQ-011-windows-cross-build.md) | Cross-compile aw-taskwarrior for Windows 11 from Linux | Implemented |
| [REQ-012](REQ-012-http-provider-optional-auth.md) | HTTP provider without credentials (task-rest local mode) | Implemented |
| [REQ-013](REQ-013-http-provider-hardening.md) | HTTP provider hardening against task-rest | Implemented |
| [REQ-014](REQ-014-config-location-and-first-run.md) | Windows config location and first-run config file | Implemented |
| [REQ-015](REQ-015-idle-task-title.md) | Configurable title for idle periods, empty by default (no heartbeat) | Implemented |
| [REQ-016](REQ-016-connectivity-logging.md) | Log connectivity state transitions for the task source and aw-server | Implemented |
| [REQ-017](REQ-017-binary-name.md) | Name the executable `aw-watcher-task` (package stays `aw-taskwarrior`) | Implemented |
| [REQ-021](REQ-021-backfill.md) | Backtrack filler: fill suspended time per `backfill` mode (revised: whole suspensions, pulsetime-driven) | Implemented (revised) |
| [REQ-022](REQ-022-task-change-pulsetime.md) | Short pulsetime for the first heartbeat of a task change | Implemented |

Status is mirrored in [../STATUS.md](../STATUS.md).
