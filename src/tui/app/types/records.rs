//! Small record structs referenced by [`super::App`].
//!
//! Split out of `types.rs` to keep every production file within the
//! file-size gate. Re-exported through `types.rs`, so existing paths such as
//! `crate::tui::app::types::ProjectGraphEdge` keep working.

use super::App;

/// One recent Canopy event retained for the Activity panel.
#[derive(Clone)]
pub(crate) struct RecentActivityEvent {
    pub at: chrono::DateTime<chrono::Utc>,
    pub summary: String,
}

impl App {
    /// Keep a bounded event history so rendering never needs database I/O.
    pub(crate) fn record_recent_activity(&mut self, summary: impl Into<String>) {
        self.recent_activity_events.insert(
            0,
            RecentActivityEvent {
                at: chrono::Utc::now(),
                summary: summary.into(),
            },
        );
        self.recent_activity_events.truncate(50);
    }
}

#[derive(Clone)]
#[allow(dead_code)]
pub(crate) struct ProjectGraphEdge {
    pub from_name: String,
    pub to_name: String,
    pub from_hash: String,
    pub to_hash: String,
    pub relation: String,
}

#[derive(Clone)]
pub(crate) struct ProjectRelationDialog {
    pub from_hash: String,
    pub from_name: String,
    pub available: Vec<crate::db::intelligence::IntelligenceNodeRecord>,
    pub filtered: Vec<usize>,
    pub selected_idx: usize,
    pub relation_idx: usize,
    pub relation_types: Vec<String>,
    pub filter_buffer: String,
    pub error: Option<String>,
}

/// Tracks session-start protocol block delivery per session for idempotency.
/// The block is the static "[CANOPY]" contract, not the
/// per-turn workspace/intents context, which is sent every turn
/// regardless of this state.
#[derive(Clone, Default)]
pub(crate) struct SessionProtocolState {
    pub protocol_sent: bool,
}
