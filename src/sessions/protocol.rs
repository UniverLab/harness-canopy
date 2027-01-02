//! Session protocol v2: JSON text frames over the daemon WebSocket.
//!
//! Every frame carries `t`. Client frames are parsed by
//! [`parse_client_frame`]; host frames are built by the `*_frame` helpers.
//! An unknown `t` or a missing field answers `error{code:"bad_request"}`
//! naming the frame and the field.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::domain::prompt_draft::PromptDraft;

pub use super::host_frame::{parse_host_frame, HostFrame};

#[path = "protocol_client.rs"]
mod client;
#[cfg(test)]
mod fixture_tests;
#[path = "protocol_frames.rs"]
mod protocol_frames;
#[path = "protocol_graph.rs"]
mod protocol_graph;
#[path = "protocol_guests.rs"]
mod protocol_guests;
#[path = "protocol_notify.rs"]
mod protocol_notify;
#[path = "protocol_parse.rs"]
mod protocol_parse;
#[path = "protocol_prompt.rs"]
mod protocol_prompt;
#[path = "protocol_push.rs"]
mod protocol_push;
#[path = "protocol_put.rs"]
mod protocol_put;
#[path = "protocol_release.rs"]
mod protocol_release;
#[path = "protocol_schedule.rs"]
mod protocol_schedule;
#[path = "protocol_spawn.rs"]
mod protocol_spawn;
#[path = "protocol_transcribe.rs"]
mod protocol_transcribe;
#[path = "protocol_tunnel.rs"]
mod protocol_tunnel;
pub use super::protocol_dir::{dir_list_frame, DirEntry};
#[cfg(test)]
pub use super::protocol_resume::{resumable_frame, ResumableItem};
pub use crate::db::shelf::ShelfComment;
pub use client::ClientFrame;
#[cfg(test)]
pub(crate) use protocol_frames::harnesses_in;
pub use protocol_frames::{
    attach_frame, detach_frame, error_frame, exited_frame, file_frame, foreground_frame,
    hello_frame, http_body_frame, http_err_frame, http_res_frame, input_frame, installed_harnesses,
    kill_frame, list_frame, ok_frame, out_frame, prompt_frame, push_key_frame, push_prefs_frame,
    quick_prompt_frame, resize_frame, resize_release_frame, resized_frame, session_added_frame,
    session_removed_frame, session_renamed_frame, sessions_frame, shelf_added_frame,
    shelf_added_value_frame, shelf_comment_frame, shelf_comments_answer_frame,
    shelf_comments_frame, shelf_decide_frame, shelf_delete_frame, shelf_frame, shelf_frame_values,
    shelf_get_frame, shelf_get_from_frame, shelf_list_frame, shelf_missing_frame,
    shelf_removed_frame, shelf_seen_frame, size_released_frame, snapshot_frame, snapshot_frame_enc,
    snapshot_more_frame_enc, spawn_frame, spawn_frame_full, spawned_frame, toast_dismiss_frame,
    toast_frame, toast_snooze_frame, tunnel_closed_frame, tunnel_list_frame, SpawnFrameArgs,
};
#[cfg(test)]
pub use protocol_frames::{
    attach_frame_accept, resumable_list_frame, session_resume_frame, shelf_comment_delete_frame,
    OWNER_FEATURES,
};
pub use protocol_graph::GraphControlAction;
pub use protocol_guests::{
    guest_expiry_ok_frame, guest_permission_ok_frame, guest_remove_ok_frame,
    guest_sessions_ok_frame, guests_list_frame, GuestEntry, GuestGrantEntry,
};
pub use protocol_notify::{notification_frame, notifications_frame, notifications_state_frame};
#[cfg(test)]
pub use protocol_put::{
    shelf_put_abort_frame, shelf_put_begin_frame, shelf_put_end_frame, shelf_put_part_frame,
};
pub use protocol_put::{shelf_put_ack_frame, shelf_put_ready_frame};
pub use protocol_spawn::SpawnExt;
pub use protocol_transcribe::transcribed_frame;
#[cfg(test)]
pub use protocol_transcribe::{transcribe_cancel_frame, transcribe_frame};
pub use protocol_tunnel::HttpReqArgs;

/// Protocol version the hub speaks.
pub const PROTO_VERSION: u32 = 2;

/// Error codes for `error` frames.
pub const ERR_BAD_REQUEST: &str = "bad_request";
pub const ERR_INVALID_EXPIRY: &str = "invalid_expiry";
pub const ERR_NOT_FOUND: &str = "not_found";
pub const ERR_FORBIDDEN: &str = "forbidden";
pub const ERR_SPAWN_FAILED: &str = "spawn_failed";
pub const ERR_DELIVERY_FAILED: &str = "delivery_failed";
pub const ERR_INTERNAL: &str = "internal";
pub const ERR_BUSY: &str = "busy";
pub const ERR_REVOKED: &str = "revoked";
pub const ERR_TOO_LARGE: &str = "too_large";
pub const ERR_CHECKSUM_MISMATCH: &str = "checksum_mismatch";
pub const ERR_DAMAGED: &str = "damaged";

/// Push subscriptions belong to paired remote devices: the local socket
/// refuses them with `error{code:"forbidden"}`, echoing `req`.
pub(crate) fn reject_push_frame(out_tx: &super::ws::OutTx, req: &str, name: &str) {
    let _ = out_tx.send(error_frame(
        Some(req),
        ERR_FORBIDDEN,
        &format!("{name} is only available to the host owner's devices"),
    ));
}

impl ShelfItem {
    /// The same item with the owner's review state removed: what a guest
    /// listing carries (no seen time, no comment count, no decision).
    pub fn stripped_for_guest(mut self) -> Self {
        self.seen = false;
        self.seen_at = None;
        self.comment_count = 0;
        self.decision = None;
        self
    }
}

/// One shelf file in `shelf` / `shelf_added` (FR3); `session_id: null` is host shelf.
/// Wire key for the sender label is `from`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShelfItem {
    pub file_id: String,
    pub session_id: Option<String>,
    pub name: String,
    pub mime: String,
    pub size: i64,
    pub caption: Option<String>,
    #[serde(rename = "from")]
    pub from_label: String,
    pub created_at: String,
    #[serde(default)]
    pub seen: bool,
    /// When the owner first opened the file (RFC 3339), if ever.
    #[serde(default)]
    pub seen_at: Option<String>,
    #[serde(default)]
    pub comment_count: u32,
    #[serde(default)]
    pub decision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub damaged: Option<bool>,
}

/// Global calendar reminder toast pushed by the daemon scheduler.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToastNotification {
    pub id: String,
    pub event_id: String,
    pub title: String,
    pub body: String,
    pub event_at: String,
    pub snooze_minutes: u32,
}

/// Session metadata row for `sessions` / `session_added` frames.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionItem {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub cli: String,
    pub model: Option<String>,
    pub workdir: String,
    pub started_at: String,
    pub pid: Option<i64>,
    pub cols: u16,
    pub rows: u16,
    pub last_output_at: String,
    pub status: String,
    pub exit_code: Option<i32>,
    /// Whether the shell's process group holds the PTY (`Some(true)` at prompt,
    /// `Some(false)` in another program; absent when unreadable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_shell: Option<bool>,
    /// First failure-detail line (TUI card text); owner-only, absent when healthy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_detail: Option<String>,
}

/// Client frames live in `protocol_client.rs` (re-exported above).
///
/// A rejected client frame: the request id to echo (when the frame carried
/// a usable one) and the `bad_request` message naming frame and field.
#[derive(Debug)]
pub struct FrameError {
    pub req: Option<String>,
    pub message: String,
}

fn bad_request(req: Option<String>, message: String) -> FrameError {
    FrameError { req, message }
}

/// Parse one client text frame.
pub fn parse_client_frame(text: &str) -> Result<ClientFrame, FrameError> {
    let value: Value =
        serde_json::from_str(text).map_err(|_| bad_request(None, "invalid JSON".to_string()))?;
    let frame = match value.get("t") {
        Some(Value::String(t)) => t.clone(),
        Some(_) => {
            return Err(bad_request(None, "field 't' must be a string".to_string()));
        }
        None => return Err(bad_request(None, "missing field 't'".to_string())),
    };
    match frame.as_str() {
        "list" | "attach" | "detach" | "input" => {
            protocol_spawn::parse_session_frame(&value, &frame)
        }
        "prompt" => protocol_prompt::parse_prompt_frame(&value, &frame),
        "quick_prompt" | "quick_prompts" => {
            protocol_prompt::parse_quick_prompt_frame(&value, &frame)
        }
        "prompt_schedule" | "scheduled_list" | "scheduled_cancel" => {
            protocol_schedule::parse(&value, &frame)
        }
        "resize" => {
            let id = id_field(&value, &frame)?;
            let cols = size_field(&value, &frame, "cols")?;
            let rows = size_field(&value, &frame, "rows")?;
            Ok(ClientFrame::Resize { id, cols, rows })
        }
        "resize_release" => protocol_release::parse(&value, &frame),
        "spawn" => protocol_spawn::parse_spawn_frame(&value, &frame),
        "kill" => {
            let req = req_field(&value, &frame)?;
            let id = id_field(&value, &frame)?;
            Ok(ClientFrame::Kill { req, id })
        }
        "shelf_list" => {
            let req = req_field(&value, &frame)?;
            let id = opt_str_field(&value, &frame, "id")?;
            Ok(ClientFrame::ShelfList { req, id })
        }
        "shelf_get" => protocol_parse::parse_shelf_get_frame(&value, &frame),
        "shelf_delete" => {
            let req = req_field(&value, &frame)?;
            let file_id = str_field(&value, &frame, "file_id")?;
            Ok(ClientFrame::ShelfDelete { req, file_id })
        }
        "shelf_seen"
        | "shelf_comment"
        | "shelf_comment_delete"
        | "shelf_comments"
        | "shelf_decide" => protocol_frames::parse::parse_shelf_review_frame(&value, &frame),
        "shelf_put_begin" | "shelf_put_part" | "shelf_put_end" | "shelf_put_abort" => {
            protocol_put::parse(&value, &frame)
        }
        "transcribe" | "transcribe_cancel" => protocol_transcribe::parse(&value, &frame),
        "compose" => {
            let req = req_field(&value, &frame)?;
            let draft = draft_field(&value, &frame)?;
            Ok(ClientFrame::Compose { req, draft })
        }
        "catalog" => {
            let req = req_field(&value, &frame)?;
            Ok(ClientFrame::Catalog { req })
        }
        "graphs" => {
            let req = req_field(&value, &frame)?;
            Ok(ClientFrame::Graphs { req })
        }
        "graph_watch" => {
            let req = req_field(&value, &frame)?;
            let id = id_field(&value, &frame)?;
            Ok(ClientFrame::GraphWatch { req, id })
        }
        "graph_unwatch" => {
            let id = id_field(&value, &frame)?;
            Ok(ClientFrame::GraphUnwatch { id })
        }
        "graph_control" => protocol_graph::parse(&value, &frame),
        "guests" | "guest_permission" | "guest_sessions" | "guest_expiry" | "guest_remove" => {
            protocol_guests::parse(&value, &frame)
        }
        "resumable_list" | "session_resume" => super::protocol_resume::parse(&value, &frame),
        "dir_list" => super::protocol_dir::parse(&value, &frame),
        "host.metrics" | "host.metrics.watch" | "host.metrics.unwatch" => {
            protocol_parse::parse_host_metrics_frame(&value, &frame)
        }
        "toast_dismiss" | "toast_snooze" => protocol_parse::parse_toast_frame(&value, &frame),
        "push_key" | "push_subscribe" | "push_unsubscribe" => {
            protocol_push::parse_subscription(&value, &frame)
        }
        "push_prefs" | "push_prefs_set" => protocol_push::parse(&value, &frame),
        "notifications_list" | "notifications_read" => protocol_notify::parse(&value, &frame),
        "tunnel_ports" | "tunnel_open" | "tunnel_close" | "http_req" | "http_cancel" => {
            protocol_tunnel::parse_tunnel_frame(&value, &frame)
        }
        _ => Err(bad_request(None, format!("unknown frame '{frame}'"))),
    }
}

pub(super) fn req_field(value: &Value, frame: &str) -> Result<String, FrameError> {
    str_field(value, frame, "req")
}

pub(super) fn id_field(value: &Value, frame: &str) -> Result<String, FrameError> {
    str_field(value, frame, "id")
}

/// The optional `accept` list: string items kept, anything else dropped; a
/// missing or non-array field is an empty list.
fn accept_field(value: &Value) -> Vec<String> {
    value["accept"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn str_field(value: &Value, frame: &str, field: &str) -> Result<String, FrameError> {
    match value.get(field) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Null) | None => Err(bad_request(
            None,
            format!("{frame}: missing field '{field}'"),
        )),
        Some(_) => Err(bad_request(
            None,
            format!("{frame}: field '{field}' must be a string"),
        )),
    }
}

pub(super) fn opt_str_field(
    value: &Value,
    frame: &str,
    field: &str,
) -> Result<Option<String>, FrameError> {
    match value.get(field) {
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(Value::Null) | None => Ok(None),
        Some(_) => Err(bad_request(
            None,
            format!("{frame}: field '{field}' must be a string"),
        )),
    }
}

fn u64_field(value: &Value, frame: &str, field: &str) -> Result<u64, FrameError> {
    opt_u64_field(value, frame, field)?
        .ok_or_else(|| bad_request(None, format!("{frame}: missing field '{field}'")))
}

fn opt_u64_field(value: &Value, frame: &str, field: &str) -> Result<Option<u64>, FrameError> {
    match value.get(field) {
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| bad_request(None, format!("{frame}: field '{field}' must be a number"))),
        Some(Value::Null) | None => Ok(None),
        Some(_) => Err(bad_request(
            None,
            format!("{frame}: field '{field}' must be a number"),
        )),
    }
}

/// An optional boolean field: absent or `null` reads as `false`.
fn opt_bool_field(value: &Value, frame: &str, field: &str) -> Result<bool, FrameError> {
    match value.get(field) {
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(Value::Null) | None => Ok(false),
        Some(_) => Err(bad_request(
            None,
            format!("{frame}: field '{field}' must be a boolean"),
        )),
    }
}

fn size_field(value: &Value, frame: &str, field: &str) -> Result<u16, FrameError> {
    match value.get(field) {
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .filter(|v| *v >= 1)
            .ok_or_else(|| {
                bad_request(
                    None,
                    format!("{frame}: field '{field}' must be an integer 1..=65535"),
                )
            }),
        Some(Value::Null) | None => Err(bad_request(
            None,
            format!("{frame}: missing field '{field}'"),
        )),
        Some(_) => Err(bad_request(
            None,
            format!("{frame}: field '{field}' must be an integer 1..=65535"),
        )),
    }
}

fn data_field(value: &Value, frame: &str) -> Result<Vec<u8>, FrameError> {
    use base64::Engine as _;
    let encoded = str_field(value, frame, "data")?;
    base64::engine::general_purpose::STANDARD
        .decode(encoded.as_bytes())
        .map_err(|_| bad_request(None, format!("{frame}: field 'data' is not valid base64")))
}

/// Whether `field` carries a value (`null` counts as absent, matching
/// [`str_field`]).
fn present_field(value: &Value, field: &str) -> bool {
    matches!(value.get(field), Some(field_value) if !field_value.is_null())
}

fn draft_field(value: &Value, frame: &str) -> Result<PromptDraft, FrameError> {
    match value.get("draft") {
        Some(draft) if !draft.is_null() => serde_json::from_value(draft.clone())
            .map_err(|e| bad_request(None, format!("{frame}: field 'draft' is invalid: {e}"))),
        _ => Err(bad_request(None, format!("{frame}: missing field 'draft'"))),
    }
}

fn encode_b64(data: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_frames_roundtrip() {
        let toast = ToastNotification {
            id: "t1".to_string(),
            event_id: "ev1".to_string(),
            title: "Standup".to_string(),
            body: "2026-11-27 10:00 - Room A".to_string(),
            event_at: "2026-11-27T10:00:00Z".to_string(),
            snooze_minutes: 5,
        };
        let wire = toast_frame(&toast);
        match parse_host_frame(&wire).expect("parse toast") {
            HostFrame::Toast(parsed) => assert_eq!(parsed, toast),
            other => panic!("unexpected host frame: {other:?}"),
        }

        let dismiss_wire = toast_dismiss_frame("r1", "ev1");
        match parse_client_frame(&dismiss_wire).expect("parse toast_dismiss") {
            ClientFrame::ToastDismiss { req, event_id } => {
                assert_eq!(req, "r1");
                assert_eq!(event_id, "ev1");
            }
            other => panic!("unexpected client frame: {other:?}"),
        }

        let snooze_wire = toast_snooze_frame("r2", "ev1", Some(5));
        match parse_client_frame(&snooze_wire).expect("parse toast_snooze") {
            ClientFrame::ToastSnooze {
                req,
                event_id,
                minutes,
            } => {
                assert_eq!(req, "r2");
                assert_eq!(event_id, "ev1");
                assert_eq!(minutes, Some(5));
            }
            other => panic!("unexpected client frame: {other:?}"),
        }
    }

    #[test]
    fn shelf_get_from_part_absent_null_number_badtype() {
        let get = |text: &str| match parse_client_frame(text).expect("shelf_get parses") {
            ClientFrame::ShelfGet {
                req,
                file_id,
                from_part,
            } => {
                assert_eq!(req, "r");
                assert_eq!(file_id, "f");
                from_part
            }
            other => panic!("unexpected client frame: {other:?}"),
        };
        assert_eq!(
            get(r#"{"t": "shelf_get", "req": "r", "file_id": "f"}"#),
            None,
            "absent from_part means the whole file"
        );
        assert_eq!(
            get(r#"{"t": "shelf_get", "req": "r", "file_id": "f", "from_part": null}"#),
            None,
            "null from_part means the whole file"
        );
        assert_eq!(
            get(r#"{"t": "shelf_get", "req": "r", "file_id": "f", "from_part": 2}"#),
            Some(2),
            "a part number resumes there"
        );
        assert_eq!(
            get(&shelf_get_frame("r", "f")),
            None,
            "the old frame shape still means the whole file"
        );
        assert_eq!(
            get(&shelf_get_from_frame("r", "f", Some(3))),
            Some(3),
            "the new frame round-trips its part"
        );
        assert_eq!(
            get(&shelf_get_from_frame("r", "f", None)),
            None,
            "the new frame without a part means the whole file"
        );

        let err = |text: &str| match parse_client_frame(text) {
            Ok(frame) => panic!("expected a bad_request error, parsed {frame:?}"),
            Err(e) => e.message,
        };
        let bad_type = err(r#"{"t": "shelf_get", "req": "r", "file_id": "f", "from_part": "2"}"#);
        assert!(
            bad_type.contains("from_part"),
            "must name the field: {bad_type}"
        );
        let overflow = err(
            r#"{"t": "shelf_get", "req": "r", "file_id": "f", "from_part": 18446744073709551615}"#,
        );
        assert!(
            overflow.contains("from_part"),
            "must name the field: {overflow}"
        );
        let negative = err(r#"{"t": "shelf_get", "req": "r", "file_id": "f", "from_part": -1}"#);
        assert!(
            negative.contains("from_part"),
            "must name the field: {negative}"
        );
    }
}
