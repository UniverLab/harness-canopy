//! Graph outcome fan-out to paired devices over Web Push.
//!
//! Called from the same points that already raise the desktop
//! notifications of graphs, so both channels agree; completed specs
//! inside a running graph never notify. Payloads carry the graph's name
//! and outcome only — never terminal output, prompts, file contents or
//! paths. Failures are logged naming only the device id; they never
//! delay or fail the graph.

use std::path::Path;

use crate::db::notifications::{NewNotification, NotificationRow};
use crate::db::Database;
use crate::remote::push_keys::VapidKey;
use crate::remote::push_send::{deliver_to_device, encrypt_for_subscription, push_client};

/// Payload `kind` values: the four graph outcomes plus the confirmation
/// a device gets when its subscription is accepted.
pub const KIND_COMPLETED: &str = "graph_completed";
pub const KIND_FAILED: &str = "graph_failed";
pub const KIND_BLOCKED: &str = "graph_blocked";
pub const KIND_APPROVAL: &str = "graph_approval";
pub const KIND_ENABLED: &str = "push_enabled";
/// A `workspace` exec is waiting for the owner. Payload carries the approval
/// id only, never the command.
pub const KIND_WORKSPACE_APPROVAL: &str = "workspace_approval";

/// Whether `kind` is one of the four graph outcomes that fan out to
/// every subscribed device.
pub fn is_graph_kind(kind: &str) -> bool {
    matches!(
        kind,
        KIND_COMPLETED | KIND_FAILED | KIND_BLOCKED | KIND_APPROVAL
    )
}

/// Build the encrypted-payload JSON: version, kind, title, body and
/// graph id — nothing else, so terminal output and paths can never leak
/// through this channel.
pub fn payload_json(kind: &str, title: &str, body: &str, graph_id: &str) -> String {
    serde_json::json!({
        "v": 1,
        "kind": kind,
        "title": title,
        "body": body,
        "graph_id": graph_id,
    })
    .to_string()
}

/// Send one notification about `graph_id` to every subscribed device, on
/// a background thread: posting to a slow push service must never stall
/// the graph. With no subscriptions this does nothing — not even
/// creating the VAPID key.
///
/// Everything blocking — the VAPID key load, the HTTP client build, the
/// posts — happens on that thread: the callers run on the async executor
/// (the remote bridge, the graph dispatch), where a blocking HTTP client
/// must never be built.
pub fn notify_graph(
    db: &Database,
    canopy_dir: &Path,
    kind: &str,
    title: &str,
    body: &str,
    graph_id: &str,
) {
    debug_assert!(is_graph_kind(kind));
    let new = NewNotification {
        kind: kind.to_string(),
        title: title.to_string(),
        body: body.to_string(),
        graph_id: Some(graph_id.to_string()),
        session_id: None,
        file_id: None,
    };
    store_and_fan_out(db, canopy_dir, &new);
}

/// Store one notification in the notification centre, then send it to every
/// subscribed device. Storing happens even with no subscription; a store
/// failure is logged and the push still goes out (without the row id). The
/// returned row, when stored, is what the caller broadcasts to browsers.
pub fn store_and_fan_out(
    db: &Database,
    canopy_dir: &Path,
    new: &NewNotification,
) -> Option<NotificationRow> {
    let stored = match db.insert_notification(new) {
        Ok(row) => Some(row),
        Err(err) => {
            tracing::warn!("notifications: could not store a {} row: {err:#}", new.kind);
            None
        }
    };
    let payload = notification_payload(new, stored.as_ref().map(|row| row.id));
    fan_out(db, canopy_dir, &new.kind, payload);
    if let Some(row) = stored.as_ref() {
        crate::remote::file_notify::publish_stored(db, row);
    }
    stored
}

/// The encrypted payload of a stored notification: version, kind, title,
/// body, the graph id (graph kinds) or the session and file ids (files),
/// and the row id when it was stored. Never a path or file content.
pub fn notification_payload(new: &NewNotification, id: Option<i64>) -> String {
    let mut value = serde_json::json!({
        "v": 1,
        "kind": new.kind,
        "title": new.title,
        "body": new.body,
    });
    if let Some(map) = value.as_object_mut() {
        if is_graph_kind(&new.kind) {
            map.insert("graph_id".into(), serde_json::json!(new.graph_id));
        } else {
            map.insert("session_id".into(), serde_json::json!(new.session_id));
            map.insert("file_id".into(), serde_json::json!(new.file_id));
        }
        if let Some(id) = id {
            map.insert("id".into(), serde_json::json!(id));
        }
    }
    value.to_string()
}

/// Tell every subscribed device that a `workspace` exec waits for approval.
/// The payload names the approval id and nothing of the command.
pub fn notify_workspace_approval(db: &Database, canopy_dir: &Path, approval_id: &str) {
    let payload = serde_json::json!({
        "v": 1,
        "kind": KIND_WORKSPACE_APPROVAL,
        "title": "Workspace command needs approval",
        "body": "Approve or reject it in canopy.",
        "approval_id": approval_id,
    })
    .to_string();
    fan_out(db, canopy_dir, KIND_WORKSPACE_APPROVAL, payload);
}

/// Post one encrypted payload to every subscription whose device has `kind`
/// on, on a background thread.
fn fan_out(db: &Database, canopy_dir: &Path, kind: &str, payload: String) {
    let subscriptions = match db.list_push_subscriptions_for_kind(kind) {
        Ok(subscriptions) => subscriptions,
        Err(err) => {
            tracing::warn!("push: could not list subscriptions: {err:#}");
            return;
        }
    };
    if subscriptions.is_empty() {
        return;
    }
    let db = db.clone();
    let canopy_dir = canopy_dir.to_path_buf();
    std::thread::spawn(move || {
        let Some((client, vapid)) = push_sender(&canopy_dir) else {
            return;
        };
        deliver_to_all(&db, &client, &vapid, &payload, &subscriptions);
    });
}

/// The blocking client plus the VAPID key for one fan-out, or `None`
/// (already logged) when either cannot be built.
fn push_sender(canopy_dir: &Path) -> Option<(reqwest::blocking::Client, VapidKey)> {
    let vapid = match VapidKey::load_or_create(canopy_dir) {
        Ok(vapid) => vapid,
        Err(err) => {
            tracing::warn!("push: could not load the VAPID key: {err:#}");
            return None;
        }
    };
    let client = match push_client() {
        Ok(client) => client,
        Err(err) => {
            tracing::warn!("push: could not build the push client: {err:#}");
            return None;
        }
    };
    Some((client, vapid))
}

/// Sign the VAPID `Authorization` header for one endpoint, or `None`
/// (already logged) when it cannot be built.
fn signed_authorization(vapid: &VapidKey, endpoint: &str, device_id: &str) -> Option<String> {
    match crate::remote::push_send::vapid_authorization(
        vapid,
        endpoint,
        chrono::Utc::now().timestamp(),
    ) {
        Ok(authorization) => Some(authorization),
        Err(err) => {
            tracing::warn!("push: could not sign the VAPID token for device {device_id}: {err:#}");
            None
        }
    }
}

/// POST one payload to every subscription; a 404/410 deletes the row.
/// Failures name only the device id, never the endpoint or keys.
fn deliver_to_all(
    db: &Database,
    client: &reqwest::blocking::Client,
    vapid: &VapidKey,
    payload: &str,
    subscriptions: &[crate::db::push_subscriptions::PushSubscription],
) {
    for sub in subscriptions {
        deliver_to_one(db, client, vapid, payload, sub);
    }
}

/// Encrypt and POST one payload to one device.
fn deliver_to_one(
    db: &Database,
    client: &reqwest::blocking::Client,
    vapid: &VapidKey,
    payload: &str,
    sub: &crate::db::push_subscriptions::PushSubscription,
) {
    let body = match encrypt_for_subscription(payload.as_bytes(), &sub.p256dh, &sub.auth) {
        Ok(body) => body,
        Err(err) => {
            tracing::warn!(
                "push: could not encrypt for device {}: {err:#}",
                sub.device_id
            );
            return;
        }
    };
    let Some(authorization) = signed_authorization(vapid, &sub.endpoint, &sub.device_id) else {
        return;
    };
    match crate::remote::push_send::post_push(client, &sub.endpoint, &authorization, &body) {
        Ok(crate::remote::push_send::PostOutcome::Sent) => {}
        Ok(crate::remote::push_send::PostOutcome::Gone) => {
            if let Err(err) = db.delete_push_subscription(&sub.device_id) {
                tracing::warn!(
                    "push: could not delete the dead subscription of {}: {err:#}",
                    sub.device_id
                );
            }
        }
        Err(err) => {
            tracing::warn!("push: delivery to device {} failed: {err:#}", sub.device_id);
        }
    }
}

/// Confirm to one device that its subscription is on: a single
/// `push_enabled` notification to that device only, on a background
/// thread like the graph fan-out.
pub fn notify_device_enabled(db: &Database, canopy_dir: &Path, device_id: &str) {
    let payload = payload_json(
        KIND_ENABLED,
        "Push notifications on",
        "This device will be notified when graphs finish.",
        "",
    );
    let db = db.clone();
    let canopy_dir = canopy_dir.to_path_buf();
    let device_id = device_id.to_string();
    std::thread::spawn(move || {
        let vapid = match VapidKey::load_or_create(&canopy_dir) {
            Ok(vapid) => vapid,
            Err(err) => {
                tracing::warn!("push: could not load the VAPID key: {err:#}");
                return;
            }
        };
        let Ok(client) = push_client() else {
            tracing::warn!("push: could not build the push client");
            return;
        };
        if let Err(err) = deliver_to_device(&db, &vapid, &client, &device_id, payload.as_bytes()) {
            tracing::warn!("push: confirmation to device {device_id} failed: {err:#}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_carries_only_name_and_outcome() {
        let payload = payload_json(KIND_FAILED, "my-graph", "Failed · spec-x", "graph-1");
        let value: serde_json::Value = serde_json::from_str(&payload).expect("JSON");
        assert_eq!(value["v"], 1);
        assert_eq!(value["kind"], "graph_failed");
        assert_eq!(value["title"], "my-graph");
        assert_eq!(value["body"], "Failed · spec-x");
        assert_eq!(value["graph_id"], "graph-1");
        let keys: Vec<&str> = value
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys.len(),
            5,
            "payload must carry exactly five fields, got {keys:?}"
        );
    }

    #[test]
    fn only_the_four_graph_kinds_fan_out() {
        for kind in [KIND_COMPLETED, KIND_FAILED, KIND_BLOCKED, KIND_APPROVAL] {
            assert!(is_graph_kind(kind), "{kind} must fan out");
        }
        for kind in [
            KIND_ENABLED,
            "graph_started",
            "spec_completed",
            "",
            "graph_finished",
        ] {
            assert!(!is_graph_kind(kind), "{kind} must not fan out");
        }
    }

    #[test]
    fn graph_payload_carries_the_row_id_and_no_path() {
        let new = NewNotification {
            kind: KIND_COMPLETED.to_string(),
            title: "g".to_string(),
            body: "Completed · 1/1".to_string(),
            graph_id: Some("graph-1".to_string()),
            session_id: None,
            file_id: None,
        };
        let value: serde_json::Value =
            serde_json::from_str(&notification_payload(&new, Some(7))).expect("JSON");
        assert_eq!(value["id"], 7);
        assert_eq!(value["graph_id"], "graph-1");
        assert!(value.get("session_id").is_none());
    }

    #[test]
    fn a_kind_turned_off_is_still_stored_and_returned() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::new(&dir.path().join("test.db")).expect("database");
        db.upsert_push_subscription(&crate::db::push_subscriptions::PushSubscription {
            device_id: "laptop".to_string(),
            endpoint: "https://fcm.googleapis.com/x".to_string(),
            p256dh: vec![0x04; 65],
            auth: vec![0x07; 16],
        })
        .expect("subscribe");
        db.set_push_kinds("laptop", &[(KIND_FAILED.to_string(), false)])
            .expect("turn off");
        let new = NewNotification {
            kind: KIND_FAILED.to_string(),
            title: "g".to_string(),
            body: "Failed · spec-x".to_string(),
            graph_id: Some("graph-1".to_string()),
            session_id: None,
            file_id: None,
        };
        let stored = store_and_fan_out(&db, dir.path(), &new).expect("stored row");
        assert_eq!(stored.kind, KIND_FAILED);
        assert_eq!(
            db.list_notifications_page(None).expect("page").items.len(),
            1
        );
        assert!(
            !dir.path().join("remote").join("vapid_key").exists(),
            "no device has the kind on, so nothing is sent"
        );
    }

    #[test]
    fn no_subscriptions_means_no_key_and_no_thread() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Database::new(&dir.path().join("test.db")).expect("database");
        notify_graph(
            &db,
            dir.path(),
            KIND_COMPLETED,
            "g",
            "Completed · 1/1",
            "graph-1",
        );
        assert!(!dir.path().join("remote").join("vapid_key").exists());
    }
}
