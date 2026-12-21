mod activitywatch;
mod backfill;
mod config;
mod connectivity;
mod log;
mod providers;
mod taskchange;
mod timewindow;

use aw_taskwarrior_core::ActiveTask;
use backfill::{GapDetector, Span};
use chrono::Utc;
use config::BackfillMode;
use connectivity::{Link, LinkMonitor};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use taskchange::{pick_pulsetime, ChangeTracker};

fn main() {
    // Load config
    let cfg = match config::load(false) {
        Ok(c) => c,
        Err(e) => {
            log::log_error(&format!("Fatal: {}", e));
            std::process::exit(1);
        }
    };

    // Build the task provider selected by config (fails fast before any network I/O)
    let provider = match providers::build(&cfg) {
        Ok(p) => p,
        Err(e) => {
            log::log_error(&format!("Fatal: {}", e));
            std::process::exit(1);
        }
    };
    log::log_info(&format!("Using task provider '{}'", provider.name()));

    // Install signal handler for clean shutdown
    let shutdown = Arc::new(AtomicBool::new(false));
    {
        let shutdown = shutdown.clone();
        ctrlc::set_handler(move || {
            shutdown.store(true, Ordering::SeqCst);
        })
        .expect("Error installing signal handler");
    }

    // Create ActivityWatch client
    let aw_client = match activitywatch::AwTaskWatcherClient::new(&cfg) {
        Ok(c) => c,
        Err(e) => {
            log::log_error(&format!("Fatal: failed to create AW client: {}", e));
            std::process::exit(1);
        }
    };

    log::log_info(&format!(
        "Starting aw-taskwarrior, bucket={}",
        aw_client.bucket_id()
    ));

    // Ensure bucket exists (retry with shutdown signal honored)
    if !aw_client.ensure_bucket_with_shutdown_check(&shutdown) {
        log::log_info("Shutdown requested during startup, exiting");
        std::process::exit(0);
    }

    // Initialize last known task to the default task
    let mut last_known_task = ActiveTask::default_task();
    // Set while idle so the "no task" line is logged once, not on every poll (REQ-015)
    let mut idle_logged = false;
    // One monitor per link; each logs only its state transitions (REQ-016)
    let mut provider_monitor = LinkMonitor::new(Link::Provider(provider.name()));
    let mut server_monitor = LinkMonitor::new(Link::AwServer);
    // Detects suspensions from the gap between poll ticks (REQ-021). Unused when backfill is off.
    let mut gap_detector = GapDetector::new(cfg.backfill_min_gap_seconds);
    // Detects task changes; the first heartbeat after one uses the short pulsetime (REQ-022)
    let mut change_tracker = ChangeTracker::new();

    // Main poll loop
    while !shutdown.load(Ordering::SeqCst) {
        let now = Utc::now();
        // A suspension since the previous tick, when backfill is on (REQ-021)
        let gap = match cfg.backfill {
            BackfillMode::None => None,
            _ => gap_detector.observe(now),
        };

        // Ask the provider for the active task; falls back to the last known task on failure
        let task = providers::resolve_task(
            provider.as_ref(),
            &mut last_known_task,
            &mut provider_monitor,
        );
        change_tracker.observe(&task);

        // Decide what to send: None while idle with no no_task_title (REQ-015)
        match activitywatch::heartbeat_task(&task, &cfg) {
            Some(to_send) => {
                idle_logged = false;
                // Select pulsetime based on whether task has offline tag
                let mut pulsetime = activitywatch::select_pulsetime(&to_send, &cfg);

                // An idle task is never backfilled, even when no_task_title sends a marker (REQ-021)
                let on_task = task != ActiveTask::default_task();
                if let (Some(gap), true) = (gap, on_task) {
                    // Fill the allowed part of the suspension with the task on wake (REQ-021)
                    pulsetime = backfill_pulsetime(
                        &aw_client,
                        &mut server_monitor,
                        &mut change_tracker,
                        &cfg,
                        &to_send,
                        gap,
                    );
                }

                // The first heartbeat after a task change is short (REQ-022)
                let pulsetime = pick_pulsetime(
                    change_tracker.pending(),
                    cfg.task_change_pulsetime_seconds as f64,
                    pulsetime,
                );

                // Send heartbeat to ActivityWatch
                send_and_observe(
                    &aw_client,
                    &mut server_monitor,
                    &mut change_tracker,
                    &to_send,
                    pulsetime,
                    now,
                );
            }
            None => {
                if !idle_logged {
                    log::log_info("No active task; no heartbeat sent until one starts");
                    idle_logged = true;
                }
            }
        }

        // Sleep for the configured poll interval, checking shutdown signal frequently
        sleep_with_shutdown_check(Duration::from_secs(cfg.poll_interval_seconds), &shutdown);
    }

    log::log_info("Received shutdown signal, exiting cleanly");
    std::process::exit(0);
}

/// Sends one heartbeat and reports its result to the aw-server monitor (REQ-016). A delivered
/// heartbeat clears a pending task change (REQ-022). Returns whether it was delivered.
fn send_and_observe(
    aw_client: &activitywatch::AwTaskWatcherClient,
    monitor: &mut LinkMonitor,
    tracker: &mut ChangeTracker,
    task: &ActiveTask,
    pulsetime: f64,
    at: chrono::DateTime<Utc>,
) -> bool {
    match aw_client.send_heartbeat(task, pulsetime, at) {
        Ok(()) => {
            connectivity::observe(monitor, Ok(()));
            tracker.sent();
            true
        }
        Err(e) => {
            connectivity::observe(monitor, Err(e.as_str()));
            false
        }
    }
}

/// Decides whether the suspension `gap` is filled (REQ-021), sends the anchor heartbeat when a task
/// change is pending, and returns the pulsetime of the wake heartbeat. Logs one line.
fn backfill_pulsetime(
    aw_client: &activitywatch::AwTaskWatcherClient,
    monitor: &mut LinkMonitor,
    tracker: &mut ChangeTracker,
    cfg: &config::Config,
    task: &ActiveTask,
    gap: Span,
) -> f64 {
    let decision = backfill::decide(&cfg.backfill, task, gap);
    let suspended = (gap.end - gap.start).num_seconds();
    match decision {
        backfill::Decision::Fill => log::log_info(&format!("Suspended {}s; backfilled", suspended)),
        backfill::Decision::Excluded => log::log_info(&format!(
            "Suspended {}s; not backfilled (excluded)",
            suspended
        )),
        backfill::Decision::Skip => {
            log::log_info(&format!("Suspended {}s; not backfilled (mode)", suspended))
        }
    }
    // A pending task change: the anchor starts the new task's event at the suspension start, so
    // the wake heartbeat merges into it (REQ-021 revision).
    if decision == backfill::Decision::Fill && tracker.pending() {
        send_and_observe(
            aw_client,
            monitor,
            tracker,
            task,
            backfill::MARGIN_SECONDS,
            gap.start,
        );
    }
    let normal = activitywatch::select_pulsetime(task, cfg);
    backfill::pulsetime_for(decision, gap, normal)
}

fn sleep_with_shutdown_check(duration: Duration, shutdown: &Arc<AtomicBool>) {
    let check_interval = Duration::from_millis(200);
    let mut remaining = duration;

    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }

        let sleep_time = if remaining > check_interval {
            check_interval
        } else {
            remaining
        };

        thread::sleep(sleep_time);
        remaining = remaining.saturating_sub(sleep_time);

        if remaining.is_zero() {
            break;
        }
    }
}
