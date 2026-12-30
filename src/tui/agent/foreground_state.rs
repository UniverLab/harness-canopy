//! Whether a program other than the shell holds a terminal session's PTY,
//! and the submit latch that keeps the command box away until the shell is
//! back.
//!
//! The hub reports the PTY's foreground process group as a `foreground`
//! frame. While that group is another program's, the box is off and every
//! key reaches the program, whatever the screen shows. A host or system that
//! cannot read the group reports nothing; then the submit latch and the
//! screen-based idle check decide, as before.

use std::sync::atomic::Ordering;

use super::InteractiveAgent;

/// The hub has not reported the foreground group (yet, or ever).
pub(crate) const FOREGROUND_UNKNOWN: u8 = 0;
/// The shell's own process group holds the PTY.
pub(crate) const FOREGROUND_SHELL: u8 = 1;
/// Another process group, a program, holds the PTY.
pub(crate) const FOREGROUND_OTHER: u8 = 2;

/// The stored code for a hub report (`None` when the hub could not read it).
pub(crate) fn foreground_code(shell: Option<bool>) -> u8 {
    match shell {
        None => FOREGROUND_UNKNOWN,
        Some(true) => FOREGROUND_SHELL,
        Some(false) => FOREGROUND_OTHER,
    }
}

impl InteractiveAgent {
    /// Record a `foreground` report from the hub.
    pub(crate) fn note_foreground(&self, shell: bool) {
        self.foreground
            .store(foreground_code(Some(shell)), Ordering::Relaxed);
    }

    /// True when an interactive child (wizard, editor, assistant, running
    /// command) owns the terminal, so input must go straight to the session
    /// instead of the warp buffer. A known foreground program always counts;
    /// otherwise this is the submit-set `warp_command_running` latch.
    pub fn foreground_app_active(&self) -> bool {
        if self.is_terminal && self.foreground.load(Ordering::Relaxed) == FOREGROUND_OTHER {
            return true;
        }
        self.warp_command_running
    }

    /// Latch the warp box off after a submit. The echo of the command is
    /// awaited before the latch can release (see [`Self::settle_warp_echo`]).
    pub(crate) fn latch_warp_command(&mut self) {
        self.warp_command_running = true;
        self.warp_echo_pending = Some(self.output_seq());
    }

    /// Whether the echo of the last submitted command is still awaited.
    pub(crate) fn echo_pending(&self) -> bool {
        self.warp_echo_pending.is_some()
    }

    /// Test stand-in for a hub output chunk: the screen takes `bytes` and
    /// the output sequence advances, as it does when the chunk arrives.
    #[cfg(test)]
    pub(crate) fn feed_output_for_test(&self, bytes: &[u8]) {
        self.vt.lock().expect("lock vt").process(bytes);
        self.last_seq.fetch_add(1, Ordering::Relaxed);
    }

    /// Stop awaiting the echo once output newer than the submit arrived.
    pub(crate) fn settle_warp_echo(&mut self) {
        if let Some(at) = self.warp_echo_pending {
            if self.output_seq() > at {
                self.warp_echo_pending = None;
            }
        }
    }
}

#[cfg(test)]
#[path = "foreground_state_tests.rs"]
mod tests;
