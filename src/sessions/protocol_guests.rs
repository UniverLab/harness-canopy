//! The owner's guest-management frames on the remote bridge: `guests`,
//! `guest_permission`, `guest_sessions`, `guest_expiry` and `guest_remove`.
//! Parsed here; answered in `remote/bridge_guests.rs`. The local socket
//! refuses them.
//!
//! The time limit rides as `expires_at`: absent keeps the stored one on
//! `guest_permission` and `guest_sessions`, while `guest_expiry` reads an
//! absent `expires_at` as no limit; an empty string or null clears it, and
//! an RFC 3339 timestamp sets it. The timestamp itself is validated where
//! the frame is answered (an unparseable, past or too-far value reads
//! `invalid_expiry`), never here.

use serde_json::{json, Value};

use crate::sessions::protocol::{bad_request, req_field, str_field, ClientFrame, FrameError};

/// One named grant in a `guest_sessions` request, or in a `guests_list`
/// answer: the session's name and whether the guest may write into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestGrantEntry {
    pub name: String,
    pub write: bool,
}

/// One trusted login as the `guests_list` answer shows it. `expires_at` is
/// the grant's RFC 3339 time limit, absent when the grant has none;
/// `entered` is false for an invited login that accepted no invitation yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestEntry {
    pub login: String,
    /// Whether a live guest peer of this login exists right now.
    pub connected: bool,
    pub all_sessions: bool,
    pub write_all: bool,
    pub upload: bool,
    pub sessions: Vec<GuestGrantEntry>,
    pub expires_at: Option<String>,
    pub entered: bool,
}

/// Parse one guest-management frame; the caller already matched `t`.
pub(super) fn parse(value: &Value, frame: &str) -> Result<ClientFrame, FrameError> {
    let req = req_field(value, frame)?;
    match frame {
        "guests" => Ok(ClientFrame::Guests { req }),
        "guest_permission" => {
            let login = str_field(value, frame, "login")?;
            let session = value
                .get("session")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let write = required_bool(value, frame, &req, "write")?;
            Ok(ClientFrame::GuestPermission {
                req,
                login,
                session,
                write,
                expires_at: parse_expires_at(value, frame)?,
            })
        }
        "guest_sessions" => {
            let login = str_field(value, frame, "login")?;
            let all = value.get("all").and_then(Value::as_bool).unwrap_or(false);
            let sessions = parse_entries(value, frame, &req)?;
            Ok(ClientFrame::GuestSessions {
                req,
                login,
                all,
                sessions,
                expires_at: parse_expires_at(value, frame)?,
            })
        }
        "guest_expiry" => {
            let login = str_field(value, frame, "login")?;
            Ok(ClientFrame::GuestExpiry {
                req,
                login,
                expires_at: parse_expires_at(value, frame)?,
            })
        }
        _ => {
            let login = str_field(value, frame, "login")?;
            Ok(ClientFrame::GuestRemove { req, login })
        }
    }
}

/// The `expires_at` of a guest frame: absent keeps the stored time limit
/// (`None`), an empty string or null clears it (`Some(None)`), and any
/// other string sets it (`Some(Some(_))`) — validated where answered
/// (`guest_expiry` maps the absent case to a clear when it answers). A
/// non-string, non-null value refuses the frame.
fn parse_expires_at(value: &Value, frame: &str) -> Result<Option<Option<String>>, FrameError> {
    match value.get("expires_at") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(raw)) if raw.is_empty() => Ok(Some(None)),
        Some(Value::String(raw)) => Ok(Some(Some(raw.clone()))),
        Some(_) => Err(bad_request(
            None,
            format!("{frame}: field 'expires_at' must be a string or null"),
        )),
    }
}

/// A required boolean field; a missing or non-boolean value refuses the frame.
fn required_bool(value: &Value, frame: &str, req: &str, field: &str) -> Result<bool, FrameError> {
    value.get(field).and_then(Value::as_bool).ok_or_else(|| {
        bad_request(
            Some(req.to_string()),
            format!("{frame}: field '{field}' must be a boolean"),
        )
    })
}

/// The `sessions` array of a `guest_sessions`: each entry an object with a
/// `name` and an optional boolean `write` (default view-only). Absent, the
/// array is empty.
fn parse_entries(
    value: &Value,
    frame: &str,
    req: &str,
) -> Result<Vec<GuestGrantEntry>, FrameError> {
    let refuse = |message: String| bad_request(Some(req.to_string()), message);
    let Some(raw) = value.get("sessions") else {
        return Ok(Vec::new());
    };
    let Some(items) = raw.as_array() else {
        return Err(refuse(format!(
            "{frame}: field 'sessions' must be an array"
        )));
    };
    items
        .iter()
        .map(|item| {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| refuse(format!("{frame}: each session needs a string 'name'")))?;
            let write = item.get("write").and_then(Value::as_bool).unwrap_or(false);
            Ok(GuestGrantEntry {
                name: name.to_string(),
                write,
            })
        })
        .collect()
}

/// `guests_list{req, guests:[...]}`: one entry per trusted login (plus every
/// invited login that accepted nothing yet), by login.
pub fn guests_list_frame(req: &str, guests: &[GuestEntry]) -> String {
    let entries: Vec<Value> = guests.iter().map(guest_json).collect();
    json!({"t": "guests_list", "req": req, "guests": entries}).to_string()
}

fn guest_json(guest: &GuestEntry) -> Value {
    let sessions: Vec<Value> = guest
        .sessions
        .iter()
        .map(|session| json!({"name": session.name, "write": session.write}))
        .collect();
    let mut entry = json!({
        "login": guest.login,
        "connected": guest.connected,
        "all_sessions": guest.all_sessions,
        "write_all": guest.write_all,
        "upload": guest.upload,
        "sessions": sessions,
        "entered": guest.entered,
    });
    if let Some(expires_at) = &guest.expires_at {
        entry["expires_at"] = json!(expires_at);
    }
    entry
}

/// `guest_permission_ok{req, login, session, write}`; an all-sessions
/// change answers an empty `session`.
pub fn guest_permission_ok_frame(req: &str, login: &str, session: &str, write: bool) -> String {
    json!({
        "t": "guest_permission_ok",
        "req": req,
        "login": login,
        "session": session,
        "write": write,
    })
    .to_string()
}

/// `guest_sessions_ok{req, login}`.
pub fn guest_sessions_ok_frame(req: &str, login: &str) -> String {
    json!({"t": "guest_sessions_ok", "req": req, "login": login}).to_string()
}

/// `guest_expiry_ok{req, login}`.
pub fn guest_expiry_ok_frame(req: &str, login: &str) -> String {
    json!({"t": "guest_expiry_ok", "req": req, "login": login}).to_string()
}

/// `guest_remove_ok{req, login}`: the grant (or the pending invitation) is
/// gone and every live connection of that login closed before this answer.
pub fn guest_remove_ok_frame(req: &str, login: &str) -> String {
    json!({"t": "guest_remove_ok", "req": req, "login": login}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::protocol::parse_client_frame;

    #[test]
    fn guest_permission_needs_a_boolean_write() {
        let missing = parse_client_frame(r#"{"t":"guest_permission","req":"r1","login":"g"}"#);
        let error = missing.expect_err("write is required");
        assert_eq!(error.req.as_deref(), Some("r1"));
        assert!(error.message.contains("'write'"));
    }

    #[test]
    fn guest_sessions_entries_default_to_view_only() {
        let wire = r#"{"t":"guest_sessions","req":"r2","login":"g","sessions":[{"name":"alpha"},{"name":"beta","write":true}]}"#;
        match parse_client_frame(wire).expect("parses") {
            ClientFrame::GuestSessions { all, sessions, .. } => {
                assert!(!all);
                assert_eq!(
                    sessions,
                    vec![
                        GuestGrantEntry {
                            name: "alpha".into(),
                            write: false
                        },
                        GuestGrantEntry {
                            name: "beta".into(),
                            write: true
                        },
                    ]
                );
            }
            other => panic!("expected guest_sessions, got {other:?}"),
        }
    }

    #[test]
    fn expiry_absent_keeps_empty_or_null_clears_a_string_sets() {
        let keep =
            parse_client_frame(r#"{"t":"guest_expiry","req":"r1","login":"g"}"#).expect("parses");
        assert!(matches!(
            keep,
            ClientFrame::GuestExpiry {
                expires_at: None,
                ..
            }
        ));
        for wire in [
            r#"{"t":"guest_expiry","req":"r2","login":"g","expires_at":null}"#,
            r#"{"t":"guest_expiry","req":"r3","login":"g","expires_at":""}"#,
        ] {
            match parse_client_frame(wire).expect("parses") {
                ClientFrame::GuestExpiry { expires_at, .. } => {
                    assert_eq!(expires_at, Some(None), "{wire}");
                }
                other => panic!("expected guest_expiry, got {other:?}"),
            }
        }
        match parse_client_frame(
            r#"{"t":"guest_expiry","req":"r4","login":"g","expires_at":"2026-08-01T00:00:00Z"}"#,
        )
        .expect("parses")
        {
            ClientFrame::GuestExpiry { expires_at, .. } => {
                assert_eq!(expires_at, Some(Some("2026-08-01T00:00:00Z".to_string())));
            }
            other => panic!("expected guest_expiry, got {other:?}"),
        }
    }

    #[test]
    fn expiry_and_remove_frames_parse() {
        match parse_client_frame(r#"{"t":"guest_remove","req":"r5","login":"g"}"#).expect("parses")
        {
            ClientFrame::GuestRemove { req, login } => {
                assert_eq!(req, "r5");
                assert_eq!(login, "g");
            }
            other => panic!("expected guest_remove, got {other:?}"),
        }
        let bad =
            parse_client_frame(r#"{"t":"guest_expiry","req":"r6","login":"g","expires_at":7}"#);
        assert!(bad.is_err(), "a numeric expiry refuses the frame");
    }
}
