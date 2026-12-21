//! Part 18 of `endpoint_tests`: sandbox mode is removed, so every `sandbox`
//! MCP action (`list`, `get`, `land`, `discard`) returns the redirect to
//! the harness global instruction file instead of sandbox data.
use super::*;

use crate::domain::instruction_file::SANDBOX_REMOVED_REDIRECT;

async fn sandbox_text<P: serde::Serialize>(
    handler: &TaskTriggerHandler,
    action: &str,
    params: P,
) -> String {
    let result = call_resource_action(handler, "sandbox", action, params)
        .await
        .unwrap();
    assert!(
        is_err(&result),
        "sandbox {action} must error: {}",
        text(&result)
    );
    text(&result)
}

#[tokio::test]
async fn sandbox_list_errors_with_redirect() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let out = sandbox_text(
        &handler,
        "list",
        params_id(SandboxListParams {
            graph_id: None,
            status: None,
        }),
    )
    .await;
    assert!(out.contains(SANDBOX_REMOVED_REDIRECT), "{out}");
    assert!(out.contains("global-harness-pil"), "{out}");
}

#[tokio::test]
async fn sandbox_get_errors_with_redirect() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let out = sandbox_text(
        &handler,
        "get",
        params_id(SandboxIdParams {
            id: "nope".to_string(),
        }),
    )
    .await;
    assert!(out.contains(SANDBOX_REMOVED_REDIRECT), "{out}");
}

#[tokio::test]
async fn sandbox_land_errors_with_redirect() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let out = sandbox_text(
        &handler,
        "land",
        params_id(SandboxIdParams {
            id: "nope".to_string(),
        }),
    )
    .await;
    assert!(out.contains(SANDBOX_REMOVED_REDIRECT), "{out}");
}

#[tokio::test]
async fn sandbox_discard_errors_with_redirect() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let out = sandbox_text(
        &handler,
        "discard",
        params_id(SandboxDiscardParams {
            id: "nope".to_string(),
            force: None,
        }),
    )
    .await;
    assert!(out.contains(SANDBOX_REMOVED_REDIRECT), "{out}");
}
