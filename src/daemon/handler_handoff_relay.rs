//! Receiver side of the handoff relay: list, read and acknowledge the
//! handoffs addressed to a session. Reads never change a handoff; only
//! `handoff_mark_received` does, and it records when and by whom.

use axum::http::request::Parts;
use chrono::Utc;
use rmcp::model::CallToolResult;
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;

use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::helpers::{error_result, success_result};
use crate::daemon::params::{HandoffIdParams, HandoffListParams};
use crate::daemon::params_extract::Parameters;
use crate::db::handoffs::{Handoff, MarkOutcome, HANDOFF_STATUS_PENDING, HANDOFF_STATUS_RECEIVED};

/// Full structured view of one handoff, as the list and get tools return it.
fn handoff_json(handoff: &Handoff) -> serde_json::Value {
    let steps: Vec<String> = serde_json::from_str(&handoff.steps_json).unwrap_or_default();
    serde_json::json!({
        "id": handoff.id,
        "session_id": handoff.session_id,
        "receiver_session_id": handoff.receiver_session_id,
        "status": handoff.status,
        "created_at": handoff.created_at,
        "received_at": handoff.received_at,
        "received_by": handoff.received_by,
        "goal": handoff.goal,
        "state": handoff.state,
        "running_work": handoff.running_work,
        "report_back": handoff.report_back,
        "rules": handoff.rules,
        "steps": steps,
    })
}

fn check_status_filter(status: Option<&str>) -> Result<(), String> {
    match status {
        None | Some(HANDOFF_STATUS_PENDING) | Some(HANDOFF_STATUS_RECEIVED) => Ok(()),
        Some(other) => Err(format!(
            "`status` must be 'pending' or 'received', got '{other}'."
        )),
    }
}

#[tool_router(router = tool_router_handoff_relay, vis = "pub(crate)")]
impl TaskTriggerHandler {
    #[tool(
        name = "handoff_list",
        description = "List handoff records, newest first. Optional filters: `receiver_session_id` (only handoffs addressed to that session) and `status` (`pending` or `received`); both combine. Read-only: listing never changes a handoff."
    )]
    pub(crate) async fn handoff_list(
        &self,
        Parameters(params): Parameters<HandoffListParams>,
    ) -> Result<CallToolResult, McpError> {
        if let Err(message) = check_status_filter(params.status.as_deref()) {
            return Ok(error_result(&message));
        }
        let handoffs = self
            .db
            .list_handoffs(
                params.receiver_session_id.as_deref(),
                params.status.as_deref(),
            )
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let body = serde_json::json!({
            "count": handoffs.len(),
            "handoffs": handoffs.iter().map(handoff_json).collect::<Vec<_>>(),
        });
        Ok(success_result(&body.to_string()))
    }

    #[tool(
        name = "handoff_get",
        description = "Read one handoff record in full by id: goal, state, running work, report-back address, rules, numbered next steps, status, and who received it and when. Read-only."
    )]
    pub(crate) async fn handoff_get(
        &self,
        Parameters(params): Parameters<HandoffIdParams>,
    ) -> Result<CallToolResult, McpError> {
        match self
            .db
            .get_handoff(&params.id)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?
        {
            Some(handoff) => Ok(success_result(&handoff_json(&handoff).to_string())),
            None => Ok(error_result(&format!(
                "No handoff with id '{}'.",
                params.id
            ))),
        }
    }

    #[tool(
        name = "handoff_mark_received",
        description = "Mark one handoff received, one call, recording when and by which session. Repeating the call on a received handoff changes nothing and reports the original acknowledgement. Returns the outcome."
    )]
    pub(crate) async fn handoff_mark_received(
        &self,
        Parameters(params): Parameters<HandoffIdParams>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let by = self.resolve_sync_agent_id(parts.as_ref())?;
        let now = Utc::now().timestamp();
        let outcome = self
            .db
            .mark_handoff_received(&params.id, &by, now)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(match outcome {
            MarkOutcome::Marked => success_result(&format!(
                "Handoff '{}' marked received by '{by}' at {now}.",
                params.id
            )),
            MarkOutcome::AlreadyReceived(handoff) => success_result(&format!(
                "Handoff '{}' was already received at {} by '{}'; nothing changed.",
                params.id,
                handoff.received_at.unwrap_or_default(),
                handoff.received_by.as_deref().unwrap_or("unknown"),
            )),
            MarkOutcome::NotFound => error_result(&format!("No handoff with id '{}'.", params.id)),
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::daemon::handler::OptionalExtension;
    use crate::daemon::handler_handoff::tests::{add_session, agent_parts, make_handler, text};
    use crate::daemon::params::{HandoffIdParams, HandoffListParams};
    use crate::daemon::params_extract::Parameters;
    use crate::db::handoffs::NewHandoff;

    fn seed(db: &crate::db::Database, id: &str, receiver: &str) {
        db.insert_handoff(&NewHandoff {
            id,
            session_id: "caller-1",
            receiver_session_id: receiver,
            goal: "goal",
            state: "state",
            running_work: "running",
            report_back: "report",
            rules: "rules",
            steps_json: "[\"one\",\"two\"]",
        })
        .unwrap();
    }

    #[tokio::test]
    async fn list_filters_by_receiver_and_status_and_rejects_unknown_status() {
        let (_dir, db, handler) = make_handler();
        add_session(&db, "dest-1", "dest");
        seed(&db, "ho-a", "dest-1");
        seed(&db, "ho-b", "other");
        let listed = handler
            .handoff_list(Parameters(HandoffListParams {
                receiver_session_id: Some("dest-1".to_string()),
                status: Some("pending".to_string()),
            }))
            .await
            .unwrap();
        let out = text(&listed);
        assert!(out.contains("\"count\":1"), "{out}");
        assert!(out.contains("ho-a") && !out.contains("ho-b"), "{out}");
        let bad = handler
            .handoff_list(Parameters(HandoffListParams {
                receiver_session_id: None,
                status: Some("done".to_string()),
            }))
            .await
            .unwrap();
        assert!(bad.is_error.unwrap_or(false));
    }

    #[tokio::test]
    async fn get_returns_full_record_and_unknown_id_is_an_error() {
        let (_dir, db, handler) = make_handler();
        seed(&db, "ho-a", "dest-1");
        let got = handler
            .handoff_get(Parameters(HandoffIdParams {
                id: "ho-a".to_string(),
            }))
            .await
            .unwrap();
        let out = text(&got);
        assert!(out.contains("\"steps\":[\"one\",\"two\"]"), "{out}");
        assert!(out.contains("\"status\":\"pending\""), "{out}");
        let missing = handler
            .handoff_get(Parameters(HandoffIdParams {
                id: "ho-none".to_string(),
            }))
            .await
            .unwrap();
        assert!(missing.is_error.unwrap_or(false));
    }

    #[tokio::test]
    async fn mark_received_records_receiver_once() {
        let (_dir, db, handler) = make_handler();
        add_session(&db, "dest-1", "dest");
        seed(&db, "ho-a", "dest-1");
        let parts = agent_parts("dest-1");
        let first = handler
            .handoff_mark_received(
                Parameters(HandoffIdParams {
                    id: "ho-a".to_string(),
                }),
                OptionalExtension(Some(parts.clone())),
            )
            .await
            .unwrap();
        assert!(!first.is_error.unwrap_or(false), "{}", text(&first));
        let stored = db.get_handoff("ho-a").unwrap().unwrap();
        assert_eq!(stored.status, "received");
        assert_eq!(stored.received_by.as_deref(), Some("dest-1"));
        assert!(stored.received_at.is_some());

        let second = handler
            .handoff_mark_received(
                Parameters(HandoffIdParams {
                    id: "ho-a".to_string(),
                }),
                OptionalExtension(Some(agent_parts("dest-1"))),
            )
            .await
            .unwrap();
        assert!(
            text(&second).contains("nothing changed"),
            "{}",
            text(&second)
        );
        assert_eq!(
            db.get_handoff("ho-a").unwrap().unwrap().received_at,
            stored.received_at,
            "repeat must not rewrite the acknowledgement"
        );
    }
}
