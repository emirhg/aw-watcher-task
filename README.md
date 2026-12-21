# aw-watcher-task - Linux release (x86_64-unknown-linux-gnu)

Binary: `aw-watcher-task` (x86-64 ELF, dynamically linked). Checksum in `SHA256SUMS`. The Cargo package is still `aw-taskwarrior`; the executable is named `aw-watcher-task` (REQ-017).

## Provenance

- Source commit: `8420a5a` on `main` of aw-taskwarrior (built with `cargo build --release -p aw-taskwarrior` at that commit, release profile with LTO; includes REQ-013 to REQ-022).
- Built with: Rust 1.99.0 (Arch Linux package), glibc 2.44.
- Shared libraries: `libc.so.6`, `libgcc_s.so.1` (both present on standard Linux distributions).
- Tested: unit tests pass (115 watcher tests, 175 across the workspace), a startup smoke test with a closed ActivityWatch port. REQ-016 logging was checked end to end earlier. REQ-021 backfill and REQ-022 task-change pulsetime were checked end to end with a scratch aw-server (stopped and resumed tasks, task switches, daemon restart, aw-server outage, backfill modes).

## Install

1. Put `task` (TaskWarrior 3.x) on `PATH`.
2. Copy `aw-watcher-task` to a folder on `PATH`, for example `~/.local/bin`, or to the folder aw-qt searches.
3. Optional settings: `~/.config/activitywatch/aw-taskwarrior/aw-taskwarrior.toml` and `~/.config/activitywatch/aw-client/aw-client.toml`. See the README of the repository for a full example.
4. Connectivity is logged once per change: when the task source or the ActivityWatch server goes down, and again with the outage length when it recovers (REQ-016).
5. Stop the daemon with Ctrl+C or SIGTERM.
6. Optional backfill of suspended time (REQ-021): `backfill = "none"` (default), `"everything"`, `{ tag = ["OFFLINE"] }`, or `{ exclude = ["12pm/1:30pm"] }`. See the repository README, "Backfilling suspended time".
7. A task change starts a new event: the first heartbeat after a change uses `task_change_pulsetime_seconds` (default 3 s, REQ-022).
