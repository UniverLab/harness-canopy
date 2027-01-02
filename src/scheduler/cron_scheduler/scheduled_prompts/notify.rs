//! Delivery notifications for hook and agent-trigger sends, and the names
//! their bodies show. Split from `scheduled_prompts.rs` for the file-size gate.

use super::{agent_trigger_delivery_body, hook_delivery_body};
use crate::application::ports::AgentRepository;
use crate::db::scheduled_prompts::{ScheduledPrompt, ScheduledPromptProvenance};
use crate::db::Database;
use crate::domain::notification::{send_notification, NotificationLevel};

pub(crate) fn notify_hook_delivery(db: &Database, send: &ScheduledPrompt) -> bool {
    let Some(provenance) = send.provenance.as_ref() else {
        return false;
    };
    match provenance.kind.as_str() {
        "hook" => {
            let name = hook_graph_name(db, provenance);
            send_notification(
                "Hook message delivered",
                &hook_delivery_body(provenance, name.as_deref()),
                NotificationLevel::Info,
            );
            true
        }
        "agent_trigger" => {
            let name = trigger_agent_name(db, provenance);
            send_notification(
                "Agent message delivered",
                &agent_trigger_delivery_body(provenance, name.as_deref()),
                NotificationLevel::Info,
            );
            true
        }
        _ => false,
    }
}

/// Name of the graph behind a hook delivery; `None` once it is gone.
pub(crate) fn hook_graph_name(
    db: &Database,
    provenance: &ScheduledPromptProvenance,
) -> Option<String> {
    db.get_graph(&provenance.graph_id)
        .ok()
        .flatten()
        .map(|g| g.name)
}

/// Name of the agent behind an agent-trigger delivery; `None` once it is
/// gone. An agent's name is its id, so the id is what the user sees.
pub(crate) fn trigger_agent_name(
    db: &Database,
    provenance: &ScheduledPromptProvenance,
) -> Option<String> {
    provenance
        .agent_id
        .as_deref()
        .and_then(|id| db.get_agent(id).ok().flatten())
        .map(|a| a.id)
}
