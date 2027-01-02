//! Own-session helpers: `CANOPY_AGENT_ID` handling for a TUI running inside
//! a live Canopy session.
//!
//! Split out of `types.rs` to keep every production file within the
//! file-size gate. Re-exported through `types.rs`, so existing paths such as
//! `crate::tui::app::types::parse_own_session_id` keep working.

use super::{AgentEntry, App, AutomationKind, Focus, SidebarLayer};

/// Normalize `CANOPY_AGENT_ID`: trimmed and non-empty, or `None`.
pub(crate) fn parse_own_session_id(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

impl App {
    /// True when `id` matches `CANOPY_AGENT_ID` and names a live session in
    /// this TUI's connected daemon lists.
    pub(crate) fn is_own_session(&self, id: &str) -> bool {
        self.own_session_id.as_deref() == Some(id) && self.hub_session_attached(id)
    }

    /// True when an incoming running hub item matches `CANOPY_AGENT_ID`
    /// (checked before its placeholder enters the live lists).
    pub(crate) fn is_own_running_item(
        &self,
        item: &crate::sessions::protocol::SessionItem,
    ) -> bool {
        item.status == "running" && self.own_session_id.as_deref() == Some(item.id.as_str())
    }

    /// The own session id while it matches a live session of the connected
    /// daemon.
    pub(crate) fn own_live_session_id(&self) -> Option<&str> {
        let id = self.own_session_id.as_deref()?;
        self.is_own_session(id).then_some(id)
    }

    /// True when this TUI runs inside a live Canopy session of the connected
    /// daemon.
    pub(crate) fn inside_own_session(&self) -> bool {
        self.own_live_session_id().is_some()
    }

    /// True when `entry` refers to this TUI's own live session.
    pub(crate) fn is_own_entry(&self, entry: &AgentEntry) -> bool {
        let id = match entry {
            AgentEntry::Interactive(idx) => {
                self.interactive_agents.get(*idx).map(|a| a.id.as_str())
            }
            AgentEntry::Terminal(idx) => self.terminal_agents.get(*idx).map(|a| a.id.as_str()),
            AgentEntry::Agent(_) | AgentEntry::Corrupt(_) | AgentEntry::Orphaned(_) => None,
        };
        id.is_some_and(|id| self.is_own_session(id))
    }

    /// Id of the selected live session, if any.
    pub(crate) fn selected_live_session_id(&self) -> Option<&str> {
        match self.selected_agent()? {
            AgentEntry::Interactive(idx) => {
                self.interactive_agents.get(*idx).map(|a| a.id.as_str())
            }
            AgentEntry::Terminal(idx) => self.terminal_agents.get(*idx).map(|a| a.id.as_str()),
            AgentEntry::Agent(_) | AgentEntry::Corrupt(_) | AgentEntry::Orphaned(_) => None,
        }
    }

    /// Id of the live session currently shown in the content panel, excluding
    /// this window's own session.
    pub(crate) fn shown_live_session_id(&self) -> Option<&str> {
        let focus = crate::tui::ui::panel::panel_background_focus(self);
        let showing_live = match focus {
            Focus::Preview => {
                !self.playground_active
                    && self.sidebar_layer != SidebarLayer::Knowledge
                    && !(self.sidebar_layer == SidebarLayer::Automation
                        && self.automation_kind == AutomationKind::Graph)
                    && !(self.agents_rag_focused && self.rag_info.has_rag_activity())
            }
            Focus::Agent => {
                !self.playground_active && self.sidebar_layer != SidebarLayer::Knowledge
            }
            _ => false,
        };
        if !showing_live {
            return None;
        }
        let id = self.selected_live_session_id()?;
        (!self.is_own_session(id)).then_some(id)
    }
}
