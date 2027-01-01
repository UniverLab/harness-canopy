//! Shelf review over the remote bridge: a guest who sends any review
//! frame gets `forbidden` and the review rows stay untouched, while the
//! paired owner device marks seen, comments, deletes comments and decides,
//! each recorded under the device's origin. Guests also receive listings
//! with none of the review state.

use std::sync::Arc;

use serde_json::Value;

use super::RemoteBridge;
use crate::db::Database;
use crate::remote::trust::Grant;
use crate::sessions::outbound::{self, ConnRx};
use crate::sessions::protocol::{
    shelf_comment_delete_frame, shelf_comment_frame, shelf_comments_frame, shelf_decide_frame,
    shelf_seen_frame, ERR_FORBIDDEN,
};
use crate::sessions::ws::SessionsState;
use crate::sessions::SessionHub;

struct Fixture {
    _dir: tempfile::TempDir,
    state: Arc<SessionsState>,
    db: Arc<Database>,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("database"));
    let hub = SessionHub::with_broadcast_capacity(Arc::clone(&db), "test-host".to_string(), 256);
    let state = SessionsState::for_test(hub, "token".to_string());
    Fixture {
        _dir: dir,
        state,
        db,
    }
}

fn guest_bridge(fixture: &Fixture) -> RemoteBridge {
    RemoteBridge::with_grant(
        Arc::clone(&fixture.state),
        Grant::All { write: true },
        false,
    )
}

fn owner_bridge(fixture: &Fixture) -> RemoteBridge {
    let mut bridge = RemoteBridge::new(Arc::clone(&fixture.state));
    bridge.set_owner(true);
    bridge
}

fn insert_file(fixture: &Fixture, session: &str, name: &str) -> String {
    fixture
        .state
        .shelf
        .insert_bytes(
            format!("bytes of {name}").as_bytes(),
            name.to_string(),
            Some(session),
            None,
            "agent",
        )
        .expect("insert")
        .file_id
}

/// Send one frame and collect every answer frame, parsed. Review writes
/// answer from spawned tasks, so wait for the first frame before draining.
async fn ask(bridge: &mut RemoteBridge, wire: &str) -> Vec<Value> {
    let (out_tx, mut out_rx) = outbound::channel();
    bridge.handle_text(wire, &out_tx).await;
    let first = tokio::time::timeout(std::time::Duration::from_secs(5), out_rx.recv())
        .await
        .expect("an answer arrives")
        .expect("channel open");
    let mut parsed = vec![serde_json::from_str(&first).expect("frames are JSON")];
    parsed.extend(drain(&mut out_rx));
    parsed
}

fn drain(out_rx: &mut ConnRx) -> Vec<Value> {
    let mut parsed = Vec::new();
    while let Ok(frame) = out_rx.try_recv() {
        parsed.push(serde_json::from_str(&frame).expect("frames are JSON"));
    }
    parsed
}

fn only(frames: &[Value]) -> &Value {
    assert_eq!(frames.len(), 1, "exactly one answer: {frames:?}");
    &frames[0]
}

/// A guest who sends any review frame gets `forbidden`, and nothing is
/// recorded: no seen mark, no comment, no decision.
#[test]
fn guest_review_frames_are_forbidden_and_change_nothing() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let fixture = fixture();
        let file_id = insert_file(&fixture, "sess", "a.png");
        let mut guest = guest_bridge(&fixture);
        let frames = [
            shelf_seen_frame("r1", &file_id),
            shelf_comment_frame("r2", &file_id, "guest note", None),
            shelf_comment_delete_frame("r3", &file_id, 1),
            shelf_comments_frame("r4", &file_id),
            shelf_decide_frame("r5", &file_id, Some("approved")),
        ];
        for wire in &frames {
            let answers = ask(&mut guest, wire).await;
            let answer = only(&answers);
            assert_eq!(
                answer.get("t"),
                Some(&Value::String("error".to_string())),
                "{answer}"
            );
            assert_eq!(
                answer.get("code"),
                Some(&Value::String(ERR_FORBIDDEN.to_string())),
                "{answer}"
            );
        }
        assert_eq!(fixture.db.shelf_seen_at(&file_id).unwrap(), None);
        assert!(fixture.db.list_shelf_comments(&file_id).unwrap().is_empty());
        assert_eq!(fixture.db.shelf_decision(&file_id).unwrap(), None);
    });
}

/// The paired owner device writes the review with its origin (`remote`
/// without a paired label), and reads the comments back.
#[test]
fn owner_device_reviews_with_remote_origin() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let fixture = fixture();
        let file_id = insert_file(&fixture, "sess", "a.mp4");
        let mut owner = owner_bridge(&fixture);
        let seen = ask(&mut owner, &shelf_seen_frame("r1", &file_id)).await;
        assert_eq!(only(&seen).get("t"), Some(&Value::String("ok".to_string())));
        assert!(fixture.db.shelf_seen_at(&file_id).unwrap().is_some());

        let commented = ask(
            &mut owner,
            &shelf_comment_frame("r2", &file_id, "device note", None),
        )
        .await;
        let answer = only(&commented);
        assert_eq!(
            answer.get("t"),
            Some(&Value::String("shelf_comments".to_string())),
            "{answer}"
        );
        let comments = answer
            .get("comments")
            .and_then(Value::as_array)
            .expect("comments");
        assert_eq!(comments.len(), 1);
        assert_eq!(
            comments[0].get("origin"),
            Some(&Value::String("remote".to_string()))
        );
        assert_eq!(
            fixture.db.list_shelf_comments(&file_id).unwrap()[0].origin,
            "remote"
        );

        let listed = ask(&mut owner, &shelf_comments_frame("r3", &file_id)).await;
        assert_eq!(
            only(&listed).get("t"),
            Some(&Value::String("shelf_comments".to_string()))
        );

        let decided = ask(
            &mut owner,
            &shelf_decide_frame("r4", &file_id, Some("changes_requested")),
        )
        .await;
        assert_eq!(
            only(&decided).get("t"),
            Some(&Value::String("ok".to_string()))
        );
        let meta = fixture
            .db
            .shelf_decision_meta(&file_id)
            .unwrap()
            .expect("decision");
        assert_eq!(meta.decision, "changes_requested");
        assert_eq!(meta.origin, "remote");

        let deleted = ask(&mut owner, &shelf_comment_delete_frame("r5", &file_id, 1)).await;
        let answer = only(&deleted);
        assert_eq!(
            answer.get("t"),
            Some(&Value::String("shelf_comments".to_string())),
            "{answer}"
        );
        assert!(fixture.db.list_shelf_comments(&file_id).unwrap().is_empty());

        let cleared = ask(&mut owner, &shelf_decide_frame("r6", &file_id, None)).await;
        assert_eq!(
            only(&cleared).get("t"),
            Some(&Value::String("ok".to_string()))
        );
        assert_eq!(fixture.db.shelf_decision(&file_id).unwrap(), None);
    });
}

/// A paired device with a label records that label as the origin end to
/// end through the bridge (not the `"remote"` fallback): the comment row,
/// the `shelf_comments` answer frame and the decision row all carry it.
#[test]
fn labeled_device_origin_recorded_end_to_end() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let fixture = fixture();
        let file_id = insert_file(&fixture, "sess", "a.mp4");
        fixture
            .db
            .upsert_remote_device(&crate::db::remote_devices::RemoteDevice {
                id: "phone-dev-01".to_string(),
                spki: vec![1, 2, 3],
                label: "phone".to_string(),
                github_login: "owner".to_string(),
                paired_at: "2026-01-01T10:00:00Z".to_string(),
                last_seen: None,
            })
            .expect("pair device");
        let mut owner = owner_bridge(&fixture);
        owner.set_push_context("phone-dev-01", fixture._dir.path());

        let commented = ask(
            &mut owner,
            &shelf_comment_frame("r1", &file_id, "phone note", None),
        )
        .await;
        let answer = only(&commented);
        let comments = answer
            .get("comments")
            .and_then(Value::as_array)
            .expect("comments");
        assert_eq!(
            comments[0].get("origin"),
            Some(&Value::String("phone".to_string())),
            "{answer}"
        );
        assert_eq!(
            fixture.db.list_shelf_comments(&file_id).unwrap()[0].origin,
            "phone"
        );

        let decided = ask(
            &mut owner,
            &shelf_decide_frame("r2", &file_id, Some("approved")),
        )
        .await;
        assert_eq!(
            only(&decided).get("t"),
            Some(&Value::String("ok".to_string()))
        );
        let meta = fixture
            .db
            .shelf_decision_meta(&file_id)
            .unwrap()
            .expect("decision");
        assert_eq!(meta.origin, "phone");
    });
}
