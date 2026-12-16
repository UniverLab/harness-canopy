//! `graph_control` parser arm: pause, continue, approve, or reject one graph.
//! Split from `protocol.rs` for the file-size gate.

use serde_json::Value;

use super::{bad_request, id_field, req_field, ClientFrame, FrameError};

/// Which way `graph_control` moves the graph: pause it, continue it by
/// retrying the node that was mid-flight when it paused, or approve/reject
/// a pending approval gate with an optional human comment. Continue never
/// skips: skipping abandons a spec, so the remote only retries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GraphControlAction {
    Pause,
    Continue,
    Approve { comment: Option<String> },
    Reject { comment: Option<String> },
}

/// Parse one `graph_control` client frame; the caller has already matched
/// `t`. `action` is `"pause"`, `"continue"`, `"approve"`, or `"reject"`;
/// anything else (or a missing/invalid field) answers `bad_request` naming
/// the frame and the field.
pub(super) fn parse(value: &Value, frame: &str) -> Result<ClientFrame, FrameError> {
    let req = req_field(value, frame)?;
    let id = id_field(value, frame)?;
    let action = match value.get("action") {
        Some(Value::String(action)) if action == "pause" => GraphControlAction::Pause,
        Some(Value::String(action)) if action == "continue" => GraphControlAction::Continue,
        Some(Value::String(action)) if action == "approve" => GraphControlAction::Approve {
            comment: parse_comment(value, frame, &req)?,
        },
        Some(Value::String(action)) if action == "reject" => GraphControlAction::Reject {
            comment: parse_comment(value, frame, &req)?,
        },
        _ => {
            return Err(bad_request(
                Some(req),
                format!(
                    "{frame}: field 'action' must be 'pause', 'continue', 'approve', or 'reject'"
                ),
            ));
        }
    };
    Ok(ClientFrame::GraphControl { req, id, action })
}

fn parse_comment(value: &Value, frame: &str, req: &str) -> Result<Option<String>, FrameError> {
    match value.get("comment") {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            Ok((!trimmed.is_empty()).then(|| s.clone()))
        }
        Some(Value::Null) | None => Ok(None),
        Some(_) => Err(bad_request(
            Some(req.to_string()),
            format!("{frame}: field 'comment' must be a string"),
        )),
    }
}
