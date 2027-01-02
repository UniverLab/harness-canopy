//! Part 34 of `endpoint_tests`: the consolidated `session` and `shelf` tools
//! and the deprecated aliases they replace. An alias answers exactly like its
//! action, plus one trailing deprecation block naming the new tool and action;
//! node runs may only use `graph_control` for `enqueue_idea`.
use super::*;
use crate::daemon::actions::ActionObject;
use crate::daemon::handler::{TaskTriggerHandler, NODE_TOOLS};
use crate::daemon::handler_session_tool::{SessionObject, ShelfObject};
use crate::daemon::params::{SessionDeleteFileParams, SessionListFilesParams, SessionListParams};
use crate::daemon::params_extract::Parameters;
use crate::sessions::HubEvent;
use crate::shared::sync_identity::{
    CANOPY_AGENT_ID_HEADER, CANOPY_GRAPH_ID_HEADER, CANOPY_NODE_ID_HEADER,
    CANOPY_NODE_RUN_ID_HEADER,
};
use serde_json::json;

fn action_object(value: &serde_json::Value) -> ActionObject {
    ActionObject(value.as_object().cloned().expect("object params"))
}

fn node_parts() -> axum::http::request::Parts {
    axum::http::Request::builder()
        .header(CANOPY_GRAPH_ID_HEADER, "graph-1")
        .header(CANOPY_NODE_ID_HEADER, "node-1")
        .header(CANOPY_NODE_RUN_ID_HEADER, "run-1")
        .body(())
        .expect("request")
        .into_parts()
        .0
}

#[tokio::test]
async fn session_list_alias_answers_like_the_action_plus_a_notice() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let alias = handler
        .session_list(Parameters(SessionListParams {
            session_id: None,
            limit: None,
        }))
        .await
        .unwrap();
    let action = handler
        .session(
            Parameters(SessionObject(action_object(&json!({"action": "list"})))),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert_eq!(raw_text(&alias), raw_text(&action));
    assert_eq!(alias.content.len(), 2, "alias carries one notice block");
    assert_eq!(action.content.len(), 1, "the action carries no notice");
    let notice = alias.content[1]
        .as_text()
        .expect("text notice")
        .text
        .clone();
    assert!(notice.contains("`session_list`"), "{notice}");
    assert!(notice.contains("`session` with action `list`"), "{notice}");
}

#[tokio::test]
async fn shelf_list_alias_answers_like_the_action_plus_a_notice() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let alias = handler
        .session_list_files(
            Parameters(SessionListFilesParams { session_id: None }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    let action = handler
        .shelf(
            Parameters(ShelfObject(action_object(&json!({"action": "list"})))),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert_eq!(raw_text(&alias), raw_text(&action));
    let notice = alias.content[1]
        .as_text()
        .expect("text notice")
        .text
        .clone();
    assert!(notice.contains("`shelf` with action `list`"), "{notice}");
}

#[tokio::test]
async fn session_and_shelf_refuse_an_unknown_action_with_the_action_table() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let session = handler
        .session(
            Parameters(SessionObject(action_object(&json!({"action": "bogus"})))),
            OptionalExtension(None),
        )
        .await;
    let err = session.expect_err("unknown session action must be refused");
    assert!(err.message.contains("handoff_save"), "{}", err.message);
    let shelf = handler
        .shelf(
            Parameters(ShelfObject(action_object(&json!({"action": "bogus"})))),
            OptionalExtension(None),
        )
        .await;
    let err = shelf.expect_err("unknown shelf action must be refused");
    assert!(err.message.contains("read"), "{}", err.message);
}

#[tokio::test]
async fn node_runs_may_only_use_graph_control_for_enqueue_idea() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let refused = handler
        .graph_control(
            Parameters(GraphControlObject(action_object(
                &json!({"action": "pause", "graph_id": "g"}),
            ))),
            OptionalExtension(Some(node_parts())),
        )
        .await
        .unwrap();
    assert!(is_err(&refused), "{}", text(&refused));
    assert!(
        raw_text(&refused).contains("may only use graph_control `enqueue_idea`"),
        "{}",
        raw_text(&refused)
    );

    let allowed = handler
        .graph_control(
            Parameters(GraphControlObject(action_object(
                &json!({"action": "enqueue_idea", "graph_id": "missing", "idea": "x"}),
            ))),
            OptionalExtension(Some(node_parts())),
        )
        .await
        .unwrap();
    assert!(
        !raw_text(&allowed).contains("may only use graph_control"),
        "enqueue_idea must pass the node gate: {}",
        raw_text(&allowed)
    );
}

#[test]
fn node_profile_lists_graph_control_and_not_the_deprecated_enqueue_alias() {
    assert!(NODE_TOOLS.contains(&"graph_control"));
    assert!(!NODE_TOOLS.contains(&"graph_enqueue_idea"));
}

/// Request parts carrying the caller session's identity header.
fn shelf_parts_with_identity(agent_id: &str) -> axum::http::request::Parts {
    axum::http::Request::builder()
        .header(CANOPY_AGENT_ID_HEADER, agent_id)
        .body(())
        .expect("request")
        .into_parts()
        .0
}

/// Register an interactive session row so the identity header resolves to it.
fn insert_shelf_session(db: &Database, id: &str, dir: &tempfile::TempDir) {
    db.insert_interactive_session(
        id,
        id,
        "claude",
        &dir.path().to_string_lossy(),
        None,
        None,
        "interactive",
        None,
    )
    .unwrap();
}

/// Store bytes directly on a shelf and return the stored item.
fn store_shelf_bytes(
    handler: &TaskTriggerHandler,
    session_id: Option<&str>,
    name: &str,
) -> crate::sessions::protocol::ShelfItem {
    handler
        .shelf
        .insert_bytes(
            b"shelf-delete fixture",
            name.to_string(),
            session_id,
            None,
            "test",
        )
        .expect("fixture lands on the shelf")
}

/// Call `session_delete_file_impl` directly with the given identity.
async fn delete_shelf(
    handler: &TaskTriggerHandler,
    file_id: &str,
    parts: Option<axum::http::request::Parts>,
) -> CallToolResult {
    handler
        .session_delete_file_impl(
            SessionDeleteFileParams {
                file_id: file_id.to_string(),
            },
            parts,
        )
        .await
        .unwrap()
}

/// A caller deletes its own file through the `shelf` `delete` action: the
/// row and the bytes are gone and one `ShelfRemoved` is broadcast. A second
/// file deleted through the consolidated `shelf` tool proves the dispatch
/// wiring reaches the same body.
#[tokio::test]
async fn shelf_delete_removes_own_file_and_broadcasts_removal() {
    let (dir, db, handler) = endpoint_test_handler();
    insert_shelf_session(&db, "me", &dir);
    let item = store_shelf_bytes(&handler, Some("me"), "mine.md");
    let path = handler.shelf.path_for(&item.file_id).expect("shelf path");
    assert!(path.is_file(), "bytes exist before the delete");
    // Attach after the insert so the `shelf_added` event is not on the bus.
    let (tx, mut rx) = tokio::sync::broadcast::channel(16);
    handler.shelf.attach_bus(tx);

    let result = delete_shelf(
        &handler,
        &item.file_id,
        Some(shelf_parts_with_identity("me")),
    )
    .await;
    assert!(!is_err(&result), "{}", text(&result));
    let body: serde_json::Value =
        serde_json::from_str(&raw_text(&result)).expect("delete answers JSON");
    assert_eq!(body["deleted"], true);
    assert_eq!(body["file_id"], item.file_id.as_str());
    assert!(
        db.get_shelf_file(&item.file_id).unwrap().is_none(),
        "the row is gone"
    );
    assert!(!path.exists(), "the bytes are gone");
    match rx.try_recv() {
        Ok(HubEvent::ShelfRemoved { file_id }) => assert_eq!(file_id, item.file_id),
        Ok(other) => panic!("expected ShelfRemoved, got {other:?}"),
        Err(e) => panic!("expected ShelfRemoved, got {e}"),
    }

    let via_tool = store_shelf_bytes(&handler, Some("me"), "also-mine.md");
    let dispatched = handler
        .shelf(
            Parameters(ShelfObject(action_object(&json!({
                "action": "delete",
                "file_id": via_tool.file_id,
            })))),
            OptionalExtension(Some(shelf_parts_with_identity("me"))),
        )
        .await
        .unwrap();
    assert!(!is_err(&dispatched), "{}", text(&dispatched));
    assert!(
        db.get_shelf_file(&via_tool.file_id).unwrap().is_none(),
        "dispatch deletes the same way"
    );
}

/// Another session's file — and the host shelf's file while the caller has
/// a session — are refused, left intact, and emit nothing. An anonymous
/// caller is refused another session's file the same way.
#[tokio::test]
async fn shelf_delete_refuses_files_of_other_sessions_and_the_host() {
    let (dir, db, handler) = endpoint_test_handler();
    insert_shelf_session(&db, "me", &dir);
    insert_shelf_session(&db, "other", &dir);
    let other_item = store_shelf_bytes(&handler, Some("other"), "theirs.md");
    let host_item = store_shelf_bytes(&handler, None, "host.md");
    let (tx, mut rx) = tokio::sync::broadcast::channel(16);
    handler.shelf.attach_bus(tx);

    for item in [&other_item, &host_item] {
        let result = delete_shelf(
            &handler,
            &item.file_id,
            Some(shelf_parts_with_identity("me")),
        )
        .await;
        assert!(is_err(&result), "{}", text(&result));
        assert!(
            text(&result).contains("belongs to another session"),
            "refusal names the cause: {}",
            text(&result)
        );
        assert!(
            db.get_shelf_file(&item.file_id).unwrap().is_some(),
            "the refused row stays"
        );
        assert!(
            handler
                .shelf
                .path_for(&item.file_id)
                .is_some_and(|path| path.is_file()),
            "the refused bytes stay"
        );
    }
    assert!(rx.try_recv().is_err(), "refusals emit no event");

    let _anon = AgentIdVar::clear();
    let refused = delete_shelf(&handler, &other_item.file_id, None).await;
    assert!(is_err(&refused), "{}", text(&refused));
    assert!(
        text(&refused).contains("belongs to another session"),
        "anonymous refusal names the cause: {}",
        text(&refused)
    );
    assert!(
        db.get_shelf_file(&other_item.file_id).unwrap().is_some(),
        "the refused row stays"
    );
    assert!(rx.try_recv().is_err(), "refusals emit no event");
}

/// A caller with no session row (the host shelf) deletes a host file and
/// broadcasts the removal.
#[tokio::test]
async fn shelf_delete_host_file_with_unmapped_identity() {
    let (_dir, db, handler) = endpoint_test_handler();
    let item = store_shelf_bytes(&handler, None, "host.md");
    let (tx, mut rx) = tokio::sync::broadcast::channel(16);
    handler.shelf.attach_bus(tx);

    let _ghost = AgentIdVar::set("ghost");
    let result = delete_shelf(&handler, &item.file_id, None).await;
    assert!(!is_err(&result), "{}", text(&result));
    assert!(
        db.get_shelf_file(&item.file_id).unwrap().is_none(),
        "the host row is gone"
    );
    match rx.try_recv() {
        Ok(HubEvent::ShelfRemoved { file_id }) => assert_eq!(file_id, item.file_id),
        Ok(other) => panic!("expected ShelfRemoved, got {other:?}"),
        Err(e) => panic!("expected ShelfRemoved, got {e}"),
    }
}

/// Unknown, malformed and empty ids are refused as missing and emit nothing.
#[tokio::test]
async fn shelf_delete_unknown_or_malformed_ids_are_refused_without_an_event() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let (tx, mut rx) = tokio::sync::broadcast::channel(16);
    handler.shelf.attach_bus(tx);

    for file_id in ["ffffffffffffffff", "not-an-id!!", "", "   "] {
        let result = delete_shelf(&handler, file_id, None).await;
        assert!(is_err(&result), "id {file_id:?}: {}", text(&result));
        assert!(
            text(&result).contains("no shelf file"),
            "id {file_id:?} names the miss: {}",
            text(&result)
        );
    }
    assert!(rx.try_recv().is_err(), "misses emit no event");
}

/// `delete` takes only `file_id`: an extra `session_id` is refused before
/// anything is touched.
#[tokio::test]
async fn shelf_delete_refuses_an_undeclared_session_id() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let err = handler
        .shelf(
            Parameters(ShelfObject(action_object(&json!({
                "action": "delete",
                "file_id": "ffffffffffffffff",
                "session_id": "me",
            })))),
            OptionalExtension(None),
        )
        .await
        .expect_err("an undeclared session_id must be refused");
    assert!(err.message.contains("delete"), "{}", err.message);
}

fn parts_with_only(name: &str) -> axum::http::request::Parts {
    axum::http::Request::builder()
        .header(name, "x-1")
        .body(())
        .expect("request")
        .into_parts()
        .0
}

async fn pause_refusal(
    handler: &TaskTriggerHandler,
    parts: Option<axum::http::request::Parts>,
) -> String {
    let result = handler
        .graph_control(
            Parameters(GraphControlObject(action_object(
                &json!({"action": "pause", "graph_id": "g"}),
            ))),
            OptionalExtension(parts),
        )
        .await
        .unwrap();
    raw_text(&result)
}

#[tokio::test]
async fn any_one_node_header_alone_refuses_graph_control_pause() {
    for header in [
        CANOPY_GRAPH_ID_HEADER,
        CANOPY_NODE_ID_HEADER,
        CANOPY_NODE_RUN_ID_HEADER,
    ] {
        let (_dir, _db, handler) = endpoint_test_handler();
        let text = pause_refusal(&handler, Some(parts_with_only(header))).await;
        assert!(
            text.contains("may only use graph_control `enqueue_idea`"),
            "header {header} alone must refuse: {text}"
        );
    }
}

#[tokio::test]
async fn node_identity_in_the_environment_refuses_stdio_calls() {
    use crate::shared::sync_identity::{
        CANOPY_GRAPH_ID_ENV, CANOPY_NODE_ID_ENV, CANOPY_NODE_RUN_ID_ENV,
    };
    // Build the handler first: its setup clears the identity variables.
    let (_dir, _db, handler) = endpoint_test_handler();
    let plain = pause_refusal(&handler, None).await;
    assert!(
        !plain.contains("may only use graph_control"),
        "no identity anywhere must not refuse: {plain}"
    );
    for var in [
        CANOPY_GRAPH_ID_ENV,
        CANOPY_NODE_ID_ENV,
        CANOPY_NODE_RUN_ID_ENV,
    ] {
        std::env::set_var(var, "env-1");
    }
    let stdio = pause_refusal(&handler, None).await;
    crate::shared::sync_identity::clear_identity_env_for_tests();
    assert!(
        stdio.contains("may only use graph_control `enqueue_idea`"),
        "environment identity must refuse on the stdio path: {stdio}"
    );
}
