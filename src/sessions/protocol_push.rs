//! The push-kind choice frames: the owner's `push_prefs` request and its
//! `push_prefs_set` change. The answer is built in `protocol_frames`.
//! Owner-only on the remote bridge.

use serde_json::Value;

use crate::db::push_kind_prefs::PUSH_KINDS;
use crate::sessions::protocol::{bad_request, req_field, str_field, ClientFrame, FrameError};

/// Parse one `push_prefs` or `push_prefs_set` client frame; the caller
/// already matched `t`. `push_prefs_set` needs a non-empty `kinds` object
/// whose keys are all choosable kinds and whose values are all booleans;
/// one bad entry refuses the whole frame.
pub(super) fn parse(value: &Value, frame: &str) -> Result<ClientFrame, FrameError> {
    let req = req_field(value, frame)?;
    if frame == "push_prefs" {
        return Ok(ClientFrame::PushPrefs { req });
    }
    let kinds = parse_kinds(value, frame, &req)?;
    Ok(ClientFrame::PushPrefsSet { req, kinds })
}

/// Parse a `push_key`, `push_subscribe` or `push_unsubscribe` frame.
pub(super) fn parse_subscription(value: &Value, frame: &str) -> Result<ClientFrame, FrameError> {
    let req = req_field(value, frame)?;
    if frame == "push_key" {
        return Ok(ClientFrame::PushKey { req });
    }
    if frame == "push_unsubscribe" {
        return Ok(ClientFrame::PushUnsubscribe { req });
    }
    let endpoint = str_field(value, frame, "endpoint")?;
    let p256dh = str_field(value, frame, "p256dh")?;
    let auth = str_field(value, frame, "auth")?;
    Ok(ClientFrame::PushSubscribe {
        req,
        endpoint,
        p256dh,
        auth,
    })
}

/// The `kinds` object of a `push_prefs_set`, as `(kind, on)` pairs.
fn parse_kinds(value: &Value, frame: &str, req: &str) -> Result<Vec<(String, bool)>, FrameError> {
    let refuse = |message: String| bad_request(Some(req.to_string()), message);
    let Some(map) = value.get("kinds").and_then(Value::as_object) else {
        return Err(refuse(format!("{frame} needs a kinds object")));
    };
    if map.is_empty() {
        return Err(refuse(format!("{frame} needs at least one kind")));
    }
    let mut kinds = Vec::with_capacity(map.len());
    for (kind, raw) in map {
        if !PUSH_KINDS.contains(&kind.as_str()) {
            return Err(refuse(format!("{frame}: unknown kind '{kind}'")));
        }
        let Some(on) = raw.as_bool() else {
            return Err(refuse(format!("{frame}: kind '{kind}' needs a boolean")));
        };
        kinds.push((kind.clone(), on));
    }
    Ok(kinds)
}

#[cfg(test)]
mod tests {
    use crate::sessions::protocol::{parse_client_frame, ClientFrame};

    #[test]
    fn push_prefs_parses_with_just_a_req() {
        let frame = parse_client_frame(r#"{"t":"push_prefs","req":"p1"}"#).expect("parse");
        assert!(matches!(frame, ClientFrame::PushPrefs { req } if req == "p1"));
    }

    #[test]
    fn push_prefs_set_accepts_one_or_more_kinds_with_booleans() {
        let frame = parse_client_frame(
            r#"{"t":"push_prefs_set","req":"s1","kinds":{"graph_failed":false,"file_received":true}}"#,
        )
        .expect("parse");
        let ClientFrame::PushPrefsSet { req, mut kinds } = frame else {
            panic!("expected push_prefs_set");
        };
        kinds.sort();
        assert_eq!(req, "s1");
        assert_eq!(
            kinds,
            vec![
                ("file_received".to_string(), true),
                ("graph_failed".to_string(), false),
            ]
        );
    }

    #[test]
    fn push_prefs_set_refuses_every_malformed_kinds_object() {
        let refused = [
            r#"{"t":"push_prefs_set","req":"s1","kinds":{}}"#,
            r#"{"t":"push_prefs_set","req":"s1"}"#,
            r#"{"t":"push_prefs_set","req":"s1","kinds":[["graph_failed",false]]}"#,
            r#"{"t":"push_prefs_set","req":"s1","kinds":{"graph_started":false}}"#,
            r#"{"t":"push_prefs_set","req":"s1","kinds":{"graph_failed":"off"}}"#,
            r#"{"t":"push_prefs_set","req":"s1","kinds":{"graph_failed":false,"nope":true}}"#,
        ];
        for text in refused {
            let err = parse_client_frame(text).expect_err(text);
            assert_eq!(
                err.req.as_deref(),
                Some("s1"),
                "bad_request must echo the req"
            );
        }
    }
}
