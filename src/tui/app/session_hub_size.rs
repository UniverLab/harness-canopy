//! The Focus panel's view of who holds a session's size: a `resized` frame
//! with `remote` (and the holder's name) makes the session remote-sized, and
//! a local resize or a `size_released` hands it back to the TUI.

use super::types::App;

impl App {
    /// A `resized` frame. Only the daemon's `remote` flag marks a size as
    /// remote-owned; sizes are never compared, so a late echo of the TUI's
    /// own resize cannot look like a remote device. A local-owned size
    /// clears a stale remote size and re-asserts the pane size.
    pub(crate) fn note_remote_resized(
        &mut self,
        id: &str,
        cols: u16,
        rows: u16,
        remote: bool,
        remote_name: Option<String>,
    ) {
        let is_own = self.is_own_session(id);
        let Some(agent) = self
            .interactive_agents
            .iter_mut()
            .chain(self.terminal_agents.iter_mut())
            .find(|agent| agent.id == id)
        else {
            return;
        };
        if remote {
            agent.remote_size = Some((cols, rows));
            agent.remote_name = remote_name;
            if !is_own {
                agent.resize_vt_only(cols, rows);
            }
        } else if agent.remote_size.take().is_some() {
            agent.remote_name = None;
            if !is_own {
                self.resize_interactive_agents();
            }
        }
    }

    /// A `size_released` frame: the remote device let go (or vanished), so
    /// the TUI owns the size again and re-asserts its own pane size, which
    /// broadcasts `resized` to any remaining device. Unknown id is ignored.
    pub(crate) fn note_remote_size_released(&mut self, id: &str) {
        let is_own = self.is_own_session(id);
        let mut known = false;
        for agent in self
            .interactive_agents
            .iter_mut()
            .chain(self.terminal_agents.iter_mut())
        {
            if agent.id == id {
                agent.remote_size = None;
                agent.remote_name = None;
                known = true;
                break;
            }
        }
        if known && !is_own {
            self.resize_interactive_agents();
        }
    }
}
