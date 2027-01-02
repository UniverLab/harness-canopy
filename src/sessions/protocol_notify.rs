//! The notification centre's Remote frames: the owner's `notifications_list`
//! and `notifications_read` requests, the `notifications` and `ok` answers,
//! and the host's `notification` / `notifications_state` pushes to the
//! owner's browsers. Owner-only on the remote bridge.

use serde_json::{json, Value};

use crate::db::notifications::NotificationRow;
use crate::sessions::protocol::{bad_request, req_field, ClientFrame, FrameError};

/// Parse one `notifications_list` or `notifications_read` client frame; the
/// caller already matched `t`. `notifications_read` needs an `id` or
/// `all: true`.
pub(super) fn parse(value: &Value, frame: &str) -> Result<ClientFrame, FrameError> {
    let req = req_field(value, frame)?;
    if frame == "notifications_list" {
        let before = int_field(value, frame, &req, "before")?;
        return Ok(ClientFrame::NotificationsList { req, before });
    }
    let all = value.get("all").and_then(Value::as_bool).unwrap_or(false);
    let id = int_field(value, frame, &req, "id")?;
    if !all && id.is_none() {
        return Err(bad_request(
            Some(req),
            "notifications_read needs an id or all: true".to_string(),
        ));
    }
    Ok(ClientFrame::NotificationsRead { req, id, all })
}

/// An optional integer field: absent or null is `None`; anything else that
/// is not an integer answers `bad_request` naming the frame and the field.
fn int_field(value: &Value, frame: &str, req: &str, key: &str) -> Result<Option<i64>, FrameError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => raw.as_i64().map(Some).ok_or_else(|| {
            bad_request(
                Some(req.to_string()),
                format!("{frame} needs an integer {key}"),
            )
        }),
    }
}

/// One stored notification as the frames carry it; absent fields are null.
pub fn notification_json(row: &NotificationRow) -> Value {
    json!({
        "id": row.id,
        "kind": row.kind,
        "title": row.title,
        "body": row.body,
        "graph_id": row.graph_id,
        "session_id": row.session_id,
        "file_id": row.file_id,
        "created_at": row.created_at,
        "read_at": row.read_at,
    })
}

/// `notifications{req,items,unread,more}`: one page, newest first.
pub fn notifications_frame(
    req: &str,
    items: &[NotificationRow],
    unread: i64,
    more: bool,
) -> String {
    let items: Vec<Value> = items.iter().map(notification_json).collect();
    json!({"t": "notifications", "req": req, "items": items, "unread": unread, "more": more})
        .to_string()
}

/// `notification{item,unread}`: a notification was raised.
pub fn notification_frame(item: &NotificationRow, unread: i64) -> String {
    json!({"t": "notification", "item": notification_json(item), "unread": unread}).to_string()
}

/// `notifications_state{ids,all,unread}`: notifications were marked read.
pub fn notifications_state_frame(ids: &[i64], all: bool, unread: i64) -> String {
    json!({"t": "notifications_state", "ids": ids, "all": all, "unread": unread}).to_string()
}
