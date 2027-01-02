//! The `graph_control` `pause` reason at the handler: a reason over 500
//! characters is refused before anything pauses, and an accepted reason is
//! echoed at the end of the reply.
use super::part05_tests::insert_running_graph_with_node;
use super::{queue_raw_text, queue_test_handler};
use crate::daemon::params::GraphPauseParams;
use crate::domain::graphs::GraphStatus;

fn pause_params(
    graph_id: &str,
    interrupt: Option<bool>,
    reason: Option<String>,
) -> GraphPauseParams {
    GraphPauseParams {
        graph_id: graph_id.to_string(),
        interrupt,
        reason,
    }
}

#[tokio::test]
async fn pause_refuses_a_501_character_reason_and_pauses_nothing() {
    let (dir, db, handler) = queue_test_handler();
    let stored = dir.path().to_string_lossy().to_string();
    insert_running_graph_with_node(&db, "graph-long", &stored);

    let refused = handler
        .graph_pause_impl(pause_params(
            "graph-long",
            Some(true),
            Some("x".repeat(501)),
        ))
        .await
        .unwrap();

    assert!(refused.is_error.unwrap_or(false));
    assert_eq!(
        queue_raw_text(&refused),
        "reason must be at most 500 characters."
    );
    assert_eq!(
        db.get_graph("graph-long").unwrap().unwrap().status,
        GraphStatus::Running,
        "a refused reason pauses nothing"
    );
}

#[tokio::test]
async fn interrupting_pause_reply_ends_with_the_reason() {
    let (dir, db, handler) = queue_test_handler();
    let stored = dir.path().to_string_lossy().to_string();
    insert_running_graph_with_node(&db, "graph-reason", &stored);

    let reply = handler
        .graph_pause_impl(pause_params(
            "graph-reason",
            Some(true),
            Some("  shift ended  ".to_string()),
        ))
        .await
        .unwrap();

    assert!(!reply.is_error.unwrap_or(false), "{:?}", reply.content);
    assert!(
        queue_raw_text(&reply).ends_with(" Reason: shift ended"),
        "reply: {}",
        queue_raw_text(&reply)
    );
}

#[tokio::test]
async fn pause_without_reason_keeps_the_plain_reply() {
    let (dir, db, handler) = queue_test_handler();
    let stored = dir.path().to_string_lossy().to_string();
    insert_running_graph_with_node(&db, "graph-plain", &stored);

    let reply = handler
        .graph_pause_impl(pause_params(
            "graph-plain",
            Some(true),
            Some("   ".to_string()),
        ))
        .await
        .unwrap();

    assert_eq!(
        queue_raw_text(&reply),
        "Graph 'graph-plain' paused (running node interrupted)."
    );
}
