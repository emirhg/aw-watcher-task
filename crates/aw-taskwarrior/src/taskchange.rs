//! Detects a task change between polls and picks the pulsetime of the first heartbeat after it
//! (REQ-022). Pure: no clock and no I/O.
//!
//! ActivityWatch merges a heartbeat into the previous event only within the heartbeat's own
//! pulsetime. The first heartbeat after a change therefore uses a short pulsetime, so it starts a
//! new event. The change stays pending until a heartbeat is delivered, so a failed send keeps it.

use aw_taskwarrior_core::ActiveTask;

/// Tracks the task seen on the previous poll and whether a change is still undelivered.
#[derive(Debug)]
pub struct ChangeTracker {
    previous: Option<ActiveTask>,
    pending: bool,
}

impl ChangeTracker {
    /// Starts pending: the first poll after the daemon starts is a change (REQ-022).
    pub fn new() -> Self {
        ChangeTracker {
            previous: None,
            pending: true,
        }
    }

    /// Records the task of this poll. A different task (including idle) sets the change pending.
    pub fn observe(&mut self, task: &ActiveTask) {
        if self.previous.as_ref() != Some(task) {
            self.pending = true;
        }
        self.previous = Some(task.clone());
    }

    /// True while the change has not been delivered.
    pub fn pending(&self) -> bool {
        self.pending
    }

    /// Clears the change. Call only after a heartbeat was delivered.
    pub fn sent(&mut self) {
        self.pending = false;
    }
}

impl Default for ChangeTracker {
    fn default() -> Self {
        Self::new()
    }
}

/// While a change is pending: the shorter of `change_seconds` and `normal`, so a value that is
/// already shorter (the margin after an excluded tail, REQ-021) is kept. Otherwise `normal`.
pub fn pick_pulsetime(pending: bool, change_seconds: f64, normal: f64) -> f64 {
    if pending {
        change_seconds.min(normal)
    } else {
        normal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(title: &str, tags: &[&str]) -> ActiveTask {
        ActiveTask {
            uuid: Some(format!("uuid-{title}")),
            title: title.to_string(),
            project: String::new(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
        }
    }

    #[test]
    fn test_startup_is_pending() {
        let t = ChangeTracker::new();
        assert!(t.pending());
    }

    #[test]
    fn test_first_observe_keeps_pending_until_sent() {
        let mut t = ChangeTracker::new();
        t.observe(&task("A", &[]));
        assert!(t.pending());
        t.sent();
        assert!(!t.pending());
    }

    #[test]
    fn test_same_task_after_sent_is_not_pending() {
        let mut t = ChangeTracker::new();
        t.observe(&task("A", &[]));
        t.sent();
        t.observe(&task("A", &[]));
        assert!(!t.pending());
    }

    #[test]
    fn test_switch_to_another_task_is_a_change() {
        let mut t = ChangeTracker::new();
        t.observe(&task("A", &[]));
        t.sent();
        t.observe(&task("B", &[]));
        assert!(t.pending());
    }

    #[test]
    fn test_stop_idle_then_resume_same_task_is_a_change() {
        let mut t = ChangeTracker::new();
        t.observe(&task("A", &[]));
        t.sent();
        t.observe(&ActiveTask::default_task());
        // Idle sends nothing, so the change is still pending when A resumes.
        t.observe(&task("A", &[]));
        assert!(t.pending());
    }

    #[test]
    fn test_pending_stays_until_sent() {
        let mut t = ChangeTracker::new();
        t.observe(&task("A", &[]));
        t.observe(&task("A", &[]));
        t.observe(&task("A", &[]));
        assert!(t.pending());
        t.sent();
        assert!(!t.pending());
    }

    #[test]
    fn test_tag_change_counts() {
        let mut t = ChangeTracker::new();
        t.observe(&task("A", &["work"]));
        t.sent();
        t.observe(&task("A", &["work", "OFFLINE"]));
        assert!(t.pending());
    }

    #[test]
    fn test_failed_poll_with_same_last_known_task_is_not_a_change() {
        // A failed poll returns the last known task, which is equal to the previous one.
        let mut t = ChangeTracker::new();
        let last_known = task("A", &[]);
        t.observe(&last_known);
        t.sent();
        t.observe(&last_known.clone());
        assert!(!t.pending());
    }

    #[test]
    fn test_pick_pulsetime_pending_uses_change_value() {
        assert_eq!(pick_pulsetime(true, 3.0, 120.0), 3.0);
    }

    #[test]
    fn test_pick_pulsetime_pending_keeps_a_shorter_normal() {
        assert_eq!(pick_pulsetime(true, 3.0, 1.0), 1.0);
    }

    #[test]
    fn test_pick_pulsetime_not_pending_uses_normal() {
        assert_eq!(pick_pulsetime(false, 3.0, 120.0), 120.0);
    }
}
