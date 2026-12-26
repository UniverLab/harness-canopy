//! The `remote` action `notify`: an agent in an interactive session tells the
//! owner something only they can act on, outside the session.
//!
//! The caller is the session the MCP call arrives from, never an argument.
//! Graph nodes are refused: graphs already notify the owner. The row goes to
//! the notification centre even with no paired device; the push goes out as
//! `agent_message` and carries the session id so a tap opens the session.

use std::path::Path;
use std::time::Instant;

use axum::http::request::Parts;
use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;
use serde_json::json;

use crate::daemon::handler::TaskTriggerHandler;
use crate::daemon::handler_formatting::build_json_result;
use crate::daemon::helpers::{data_dir, error_result};
use crate::daemon::params::RemoteNotifyParams;
use crate::db::notifications::NewNotification;
use crate::db::Database;
use crate::remote::agent_notify::{admit, compose_body, label, sanitise, KIND_AGENT_MESSAGE};
use crate::remote::push_notify::store_and_fan_out;
use crate::shared::sync_identity::graph_identity;

/// Refusal of a graph node's call.
pub const GRAPH_REFUSAL: &str =
    "Graph nodes cannot send notifications: graphs already notify the owner.";
/// Refusal of a call with no session id, or one that is not a live session.
pub const IDENTIFIED_REFUSAL: &str = "Notifications need an identified interactive session.";

/// A checked notice: the label of its kind, the sanitised title and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub label: &'static str,
    pub title: String,
    pub body: String,
}

/// The refusal of a caller, or `None` when it may send. A graph node is
/// refused first; otherwise the caller must be a known and live session.
pub fn identity_refusal(graph: bool, known: bool, live: bool) -> Option<&'static str> {
    if graph {
        Some(GRAPH_REFUSAL)
    } else if !(known && live) {
        Some(IDENTIFIED_REFUSAL)
    } else {
        None
    }
}

/// Sanitise one text argument and check its length in characters; the error
/// names the argument and its range.
fn bounded(value: &str, name: &str, max: usize) -> Result<String, String> {
    let text = sanitise(value);
    let len = text.chars().count();
    if (1..=max).contains(&len) {
        Ok(text)
    } else {
        Err(format!(
            "`{name}` must be 1 to {max} characters of text after cleaning (got {len})."
        ))
    }
}

/// Check the three arguments of `notify`.
pub fn validate_notice(params: &RemoteNotifyParams) -> Result<Notice, String> {
    let title = bounded(&params.title, "title", 80)?;
    let body = bounded(&params.body, "body", 200)?;
    let label = label(&params.kind)
        .ok_or_else(|| "`kind` must be one of needs_you, review_ready, finished.".to_string())?;
    Ok(Notice { label, title, body })
}

/// The row title: the session's name, sanitised and cut to 80 characters;
/// a session without a name reads as `Session ` and its first 8 id chars.
pub fn session_title(name: Option<&str>, session_id: &str) -> String {
    let named = name.map(sanitise).unwrap_or_default();
    if named.is_empty() {
        format!("Session {}", session_id.chars().take(8).collect::<String>())
    } else {
        named.chars().take(80).collect()
    }
}

/// The notification row of a notice from `session_id`.
pub fn notice_row(
    session_id: &str,
    session_name: Option<&str>,
    notice: &Notice,
) -> NewNotification {
    NewNotification {
        kind: KIND_AGENT_MESSAGE.to_string(),
        title: session_title(session_name, session_id),
        body: compose_body(notice.label, &notice.title, &notice.body),
        graph_id: None,
        session_id: Some(session_id.to_string()),
        file_id: None,
    }
}

/// Store the notice for `session_id` and fan it out. Returns how many paired
/// devices have the `agent_message` switch on (zero is a normal answer).
pub fn send_notice(
    db: &Database,
    canopy_dir: &Path,
    session_id: &str,
    session_name: Option<&str>,
    notice: &Notice,
) -> Result<usize, String> {
    let devices = db
        .list_push_subscriptions_for_kind(KIND_AGENT_MESSAGE)
        .map_err(|e| format!("notify: could not list paired devices: {e:#}"))?
        .len();
    let new = notice_row(session_id, session_name, notice);
    store_and_fan_out(db, canopy_dir, &new)
        .map(|_| devices)
        .ok_or_else(|| "notify: could not store the notification.".to_string())
}

impl TaskTriggerHandler {
    pub(crate) fn remote_notify_impl(
        &self,
        params: &RemoteNotifyParams,
        parts: Option<&Parts>,
    ) -> Result<CallToolResult, McpError> {
        let session_id = self.resolve_sync_agent_id(parts).ok();
        let session = session_id
            .as_deref()
            .and_then(|id| self.db.get_hookable_session(id).ok().flatten());
        let live = match (session_id.as_deref(), self.hub.as_ref()) {
            (Some(id), Some(hub)) => hub.get(id).is_some(),
            _ => false,
        };
        let graph = graph_identity(parts).is_some();
        if let Some(message) = identity_refusal(graph, session.is_some(), live) {
            return Ok(error_result(message));
        }
        let Some(session_id) = session_id else {
            return Ok(error_result(IDENTIFIED_REFUSAL));
        };
        let notice = match validate_notice(params) {
            Ok(notice) => notice,
            Err(message) => return Ok(error_result(&message)),
        };
        if let Err(minutes) = admit(&session_id, Instant::now()) {
            return Ok(error_result(&format!(
                "Too many notifications from this session. Try again in {minutes} minutes."
            )));
        }
        let dir = data_dir()?;
        let name = session.as_ref().map(|s| s.name.as_str());
        match send_notice(&self.db, &dir, &session_id, name, &notice) {
            Ok(devices) => Ok(build_json_result(
                &json!({ "sent": true, "devices": devices }),
            )),
            Err(message) => Ok(error_result(&message)),
        }
    }
}
