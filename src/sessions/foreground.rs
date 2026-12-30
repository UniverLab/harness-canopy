//! Which process group holds the foreground of a hub session's PTY.
//!
//! The hub's PTY child is its session leader, so the shell's own process
//! group is the child's pid. A foreground group other than that pid is a
//! program running in the terminal (an editor, an assistant, a wizard).
//! The hub samples it, and publishes a change as
//! [`HubEvent::SessionForeground`] so the TUI can take the command box away.

use std::sync::Arc;
use std::time::Duration;

use super::hub::HubSession;
use super::hub_event::HubEvent;
use super::SessionStatus;

/// How often a session's foreground is re-read while it runs. A program
/// can take the terminal without printing anything, so the reader thread
/// alone would miss it.
const WATCH_INTERVAL: Duration = Duration::from_millis(100);

/// `Some(true)` when the foreground group is the shell's, `Some(false)`
/// when another group holds it, `None` when either side is unknown.
pub fn classify_foreground(pgid: Option<i32>, shell_pid: Option<i64>) -> Option<bool> {
    match (pgid, shell_pid) {
        (Some(pgid), Some(pid)) => Some(i64::from(pgid) == pid),
        _ => None,
    }
}

impl HubSession {
    /// Read the PTY's foreground group now. Returns the classification only
    /// when it differs from the last sampled value, so callers publish
    /// changes and nothing else.
    pub(crate) fn sample_foreground(&self) -> Option<bool> {
        let pgid = self
            .master
            .lock()
            .ok()
            .and_then(|master| master.process_group_leader());
        let shell = classify_foreground(pgid, self.pid)?;
        let mut last = self.foreground_shell.lock().ok()?;
        if *last == Some(shell) {
            return None;
        }
        *last = Some(shell);
        Some(shell)
    }

    /// Sample the foreground and broadcast a change to attached connections.
    pub(crate) fn publish_foreground(&self) {
        if let Some(shell) = self.sample_foreground() {
            let _ = self.events.send(HubEvent::SessionForeground {
                id: self.id.clone(),
                shell,
            });
        }
    }
}

/// Re-sample a running session's foreground until it exits. Holds only a
/// weak reference, so the watcher never keeps a session alive.
pub(crate) fn spawn_foreground_watch(session: &Arc<HubSession>) {
    let weak = Arc::downgrade(session);
    std::thread::spawn(move || loop {
        std::thread::sleep(WATCH_INTERVAL);
        let Some(session) = weak.upgrade() else {
            return;
        };
        if session.status() != SessionStatus::Running {
            return;
        }
        session.publish_foreground();
    });
}

#[cfg(test)]
#[path = "foreground_tests.rs"]
mod tests;
