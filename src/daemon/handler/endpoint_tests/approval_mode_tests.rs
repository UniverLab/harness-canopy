//! `approval_mode` round trip through the graph surfaces: create, update,
//! `graph get`, export and import. Absent in a document means `gate`, and an
//! unknown value is refused at create and update.
use super::*;
use crate::daemon::params::{GraphGetParams, GraphUpdateParams};
use crate::domain::graphs::ApprovalMode;

fn create_params(workdir: &str, approval_mode: Option<&str>) -> GraphCreateParams {
    GraphCreateParams {
        name: "Mode Graph".to_string(),
        description: None,
        workdir: workdir.to_string(),
        trigger: None,
        trigger_prompt: None,
        infra_node_id: None,
        allow_dirty_start: false,
        approval_mode: approval_mode.map(str::to_string),
        require_spec_type: false,
        spec_review_mode: Default::default(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

fn update_mode_params(graph_id: &str, approval_mode: &str) -> GraphUpdateParams {
    GraphUpdateParams {
        approval_mode: Some(approval_mode.to_string()),
        graph_id: graph_id.to_string(),
        name: None,
        description: None,
        workdir: None,
        trigger: None,
        trigger_prompt: None,
        on_completed: None,
        hooks: None,
        infra_node_id: None,
        allow_dirty_start: None,
        require_spec_type: None,
        spec_review_mode: None,
        enabled: None,
        enable_at: None,
        expires_at: None,
    }
}

async fn graph_get_mode(handler: &TaskTriggerHandler, graph_id: &str) -> String {
    let got = call_graph_action(
        handler,
        "graph",
        "get",
        params_id(GraphGetParams {
            graph_id: graph_id.to_string(),
            compact: None,
            node_id: None,
            ensemble: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&got), "{}", text(&got));
    let value: serde_json::Value = serde_json::from_str(&raw_text(&got)).unwrap();
    value["approval_mode"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn approval_mode_round_trips_through_create_update_get_export_and_import() {
    let (dir, db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();

    let created = call_graph_action(
        &handler,
        "graph_edit",
        "create",
        params_id(create_params(&workdir, Some("queue"))),
    )
    .await
    .unwrap();
    assert!(!is_err(&created), "{}", text(&created));
    let graph_id = extract_id(&created, "graph_id");
    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().approval_mode,
        ApprovalMode::Queue
    );
    assert_eq!(graph_get_mode(&handler, &graph_id).await, "queue");

    let updated = call_graph_action(
        &handler,
        "graph_edit",
        "update",
        params_id(update_mode_params(&graph_id, "gate")),
    )
    .await
    .unwrap();
    assert!(!is_err(&updated), "{}", text(&updated));
    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().approval_mode,
        ApprovalMode::Gate
    );
    assert_eq!(graph_get_mode(&handler, &graph_id).await, "gate");

    call_graph_action(
        &handler,
        "graph_edit",
        "update",
        params_id(update_mode_params(&graph_id, "queue")),
    )
    .await
    .unwrap();

    let exported = call_graph_action(
        &handler,
        "graph",
        "export",
        params_id(GraphExportParams {
            graph_id: graph_id.clone(),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&exported), "{}", text(&exported));
    let mut doc: serde_json::Value = serde_json::from_str(&raw_text(&exported)).unwrap();
    assert_eq!(doc["approval_mode"], "queue");

    let imported = call_graph_action(
        &handler,
        "graph_edit",
        "import",
        params_id(GraphImportParams {
            document: doc.clone(),
            workdir: workdir.clone(),
            name: Some("Imported Mode Graph".to_string()),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&imported), "{}", text(&imported));
    let new_id = extract_id(&imported, "graph_id");
    assert_eq!(
        db.get_graph(&new_id).unwrap().unwrap().approval_mode,
        ApprovalMode::Queue,
        "import keeps the document's approval_mode"
    );

    // A document without the field (an older export) imports as `gate`.
    doc.as_object_mut().unwrap().remove("approval_mode");
    let legacy = call_graph_action(
        &handler,
        "graph_edit",
        "import",
        params_id(GraphImportParams {
            document: doc,
            workdir,
            name: Some("Legacy Mode Graph".to_string()),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&legacy), "{}", text(&legacy));
    let legacy_id = extract_id(&legacy, "graph_id");
    assert_eq!(
        db.get_graph(&legacy_id).unwrap().unwrap().approval_mode,
        ApprovalMode::Gate,
        "a document without approval_mode imports as gate"
    );
}

#[tokio::test]
async fn unknown_approval_mode_is_refused_at_create_and_update() {
    let (dir, db, handler) = endpoint_test_handler();
    let workdir = dir.path().to_string_lossy().to_string();

    let refused = call_graph_action(
        &handler,
        "graph_edit",
        "create",
        params_id(create_params(&workdir, Some("parallel"))),
    )
    .await
    .unwrap();
    assert!(is_err(&refused), "{}", text(&refused));
    assert!(
        text(&refused).contains("approval_mode must be 'gate' or 'queue'."),
        "{}",
        text(&refused)
    );
    assert!(db.list_graphs(None, true).unwrap().is_empty());

    let created = call_graph_action(
        &handler,
        "graph_edit",
        "create",
        params_id(create_params(&workdir, None)),
    )
    .await
    .unwrap();
    let graph_id = extract_id(&created, "graph_id");
    let refused_update = call_graph_action(
        &handler,
        "graph_edit",
        "update",
        params_id(update_mode_params(&graph_id, "Queue")),
    )
    .await
    .unwrap();
    assert!(is_err(&refused_update), "{}", text(&refused_update));
    assert_eq!(
        db.get_graph(&graph_id).unwrap().unwrap().approval_mode,
        ApprovalMode::Gate,
        "a refused update leaves the stored mode unchanged"
    );
}
