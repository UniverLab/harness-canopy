//! Terminal-targeted scheduled sends.
//!
//! A send whose target is a live terminal session always takes the raw
//! delivery path: the text is written followed by the submit key, never
//! wrapped in paste markers and never grouped with other sends.

use super::raw_sends;
use crate::db::scheduled_prompts::{ScheduledPrompt, ScheduledPromptProvenance};
use crate::db::Database;
use crate::scheduler::cron_scheduler::held_sends::HeldTracker;
use crate::sessions::{SessionHub, SessionKind};

/// Whether `session_id` names a live terminal session in the hub.
pub(super) fn is_terminal(hub: &SessionHub, session_id: &str) -> bool {
    hub.get(session_id)
        .map(|session| session.kind == SessionKind::Terminal)
        .unwrap_or(false)
}

/// Whether a send takes the raw delivery path: terminal targets always do,
/// whatever the provenance flag says; agent targets follow the flag.
pub(super) fn is_raw_target(hub: &SessionHub, send: &ScheduledPrompt) -> bool {
    is_terminal(hub, &send.target_session_id) || ScheduledPromptProvenance::is_raw(send)
}

/// Split due sends into terminal-targeted and agent-targeted halves.
pub(super) fn split_terminal_sends<'a>(
    due: &'a [ScheduledPrompt],
    hub: &SessionHub,
) -> (Vec<&'a ScheduledPrompt>, Vec<&'a ScheduledPrompt>) {
    due.iter()
        .partition(|send| is_terminal(hub, &send.target_session_id))
}

/// Deliver the terminal-targeted half of `due` alone in `fire_at` order,
/// never grouped; return the agent-targeted half for the merged path.
pub(super) fn deliver_terminal_sends<'a>(
    db: &Database,
    hub: &SessionHub,
    due: &'a [ScheduledPrompt],
    now: chrono::DateTime<chrono::Utc>,
    live_session_ids: &[String],
    held: &mut HeldTracker,
    max_hold_s: u64,
) -> Vec<&'a ScheduledPrompt> {
    let (to_terminal, to_agent) = split_terminal_sends(due, hub);
    if !to_terminal.is_empty() {
        raw_sends::deliver_raw_sends(
            db,
            hub,
            &to_terminal,
            now,
            live_session_ids,
            held,
            max_hold_s,
        );
    }
    to_agent
}
