//! Node-profile tool coverage: `graph_control` carries the idea hand-off;
//! `graph_enqueue_idea` is its deprecated alias.
use super::*;
use crate::daemon::params::GraphEnqueueIdeaToolParams;
use crate::daemon::params_extract::Parameters;

fn seed_idea_graph(db: &Database, id: &str, status: GraphStatus, archived: bool) -> String {
    let mut graph = cb30_test_graph(id, status);
    graph.archived = archived;
    db.insert_graph(&graph).unwrap();
    db.insert_graph_node(&GraphNode {
        id: format!("{id}-node"),
        spec_id: None,
        graph_id: Some(id.to_string()),
        name: format!("{id}-node"),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    id.to_string()
}

fn enqueue_params(
    graph_id: &str,
    idea: &str,
    title: Option<&str>,
) -> Parameters<GraphEnqueueIdeaToolParams> {
    Parameters(GraphEnqueueIdeaToolParams {
        graph_id: graph_id.to_string(),
        idea: idea.to_string(),
        title: title.map(str::to_string),
    })
}

#[tokio::test]
async fn graph_enqueue_idea_queues_by_id_and_unambiguous_prefix() {
    let (_dir, db, handler) = queue_test_handler();
    let graph_id = seed_idea_graph(&db, "idea-target", GraphStatus::Paused, false);

    let by_id = handler
        .graph_enqueue_idea(enqueue_params(&graph_id, "first idea", Some("First")))
        .await
        .unwrap();
    assert!(
        queue_raw_text(&by_id).contains("Queued idea"),
        "full-id enqueue must queue: {by_id:?}"
    );

    let prefix = &graph_id[..8];
    let by_prefix = handler
        .graph_enqueue_idea(enqueue_params(prefix, "second idea", None))
        .await
        .unwrap();
    assert!(
        queue_raw_text(&by_prefix).contains("Queued idea"),
        "prefix enqueue must queue: {by_prefix:?}"
    );

    let ideas = db.list_graph_ideas(&graph_id, None).unwrap();
    assert_eq!(ideas.len(), 2);
    assert_eq!(ideas[0].idea, "first idea");
    assert_eq!(ideas[0].title.as_deref(), Some("First"));
    assert_eq!(ideas[1].idea, "second idea");
    assert_eq!(ideas[1].title, None);
}

#[tokio::test]
async fn graph_enqueue_idea_refuses_blank_archived_bound_and_unknown() {
    let (_dir, db, handler) = queue_test_handler();
    let paused = seed_idea_graph(&db, "idea-paused", GraphStatus::Paused, false);
    let archived = seed_idea_graph(&db, "idea-archived", GraphStatus::Paused, true);
    let bound = seed_idea_graph(&db, "idea-bound", GraphStatus::Paused, false);
    db.insert_graph_spec(&named_spec(
        "spec-bound",
        Some(&bound),
        "Bound work",
        1,
        GraphSpecStatus::Pending,
    ))
    .unwrap();

    let blank = handler
        .graph_enqueue_idea(enqueue_params(&paused, "   ", None))
        .await
        .unwrap();
    assert!(queue_is_err(&blank), "blank idea must fail: {blank:?}");
    assert!(queue_raw_text(&blank).contains("must not be blank"));

    let archived_result = handler
        .graph_enqueue_idea(enqueue_params(&archived, "archived idea", None))
        .await
        .unwrap();
    assert!(
        queue_is_err(&archived_result),
        "archived must fail: {archived_result:?}"
    );
    assert!(queue_raw_text(&archived_result).contains("archived"));

    let bound_result = handler
        .graph_enqueue_idea(enqueue_params(&bound, "bound idea", None))
        .await
        .unwrap();
    assert!(
        queue_is_err(&bound_result),
        "bound specs must fail: {bound_result:?}"
    );
    assert!(queue_raw_text(&bound_result).contains("bound specs"));

    let unknown = handler
        .graph_enqueue_idea(enqueue_params("idea-missing", "unknown idea", None))
        .await
        .unwrap();
    assert!(
        queue_is_err(&unknown),
        "unknown graph must fail: {unknown:?}"
    );
    assert!(queue_raw_text(&unknown).contains("not found"));
}

#[test]
fn graph_enqueue_idea_schema_has_exactly_three_properties() {
    let tools = TaskTriggerHandler::tool_router().list_all();
    let tool = tools
        .iter()
        .find(|tool| tool.name.as_ref() == "graph_enqueue_idea")
        .expect("graph_enqueue_idea must be registered");
    let properties = tool
        .input_schema
        .get("properties")
        .and_then(serde_json::Value::as_object)
        .expect("graph_enqueue_idea schema must declare properties");
    let names: std::collections::BTreeSet<&str> = properties.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        ["graph_id", "idea", "title"].into_iter().collect(),
        "graph_enqueue_idea must expose exactly graph_id, idea, title"
    );
}

#[test]
fn node_tool_list_includes_graph_control_not_the_enqueue_alias() {
    let names: std::collections::BTreeSet<String> = super::node_tool_list()
        .into_iter()
        .map(|tool| tool.name.to_string())
        .collect();
    assert!(names.contains("graph_control"));
    assert!(!names.contains("graph_enqueue_idea"));
    assert_eq!(names.len(), super::NODE_TOOLS.len());
}
