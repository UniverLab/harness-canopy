//! Part 34 of `endpoint_tests`: the consolidated `session` and `shelf` tools
//! and the deprecated aliases they replace. An alias answers exactly like its
//! action, plus one trailing deprecation block naming the new tool and action;
//! node runs may only use `graph_control` for `enqueue_idea`.
use super::*;
use crate::daemon::actions::ActionObject;
use crate::daemon::handler::{TaskTriggerHandler, NODE_TOOLS};
use crate::daemon::handler_session_tool::{SessionObject, ShelfObject};
use crate::daemon::params::{SessionListFilesParams, SessionListParams};
use crate::daemon::params_extract::Parameters;
use crate::shared::sync_identity::{
    CANOPY_GRAPH_ID_HEADER, CANOPY_NODE_ID_HEADER, CANOPY_NODE_RUN_ID_HEADER,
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
