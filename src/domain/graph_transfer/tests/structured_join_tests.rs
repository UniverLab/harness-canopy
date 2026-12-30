//! `Router(deterministic, all)` + structured `Join` export/import round
//! trip: the paired block survives export and re-imports cleanly.
use super::*;
use tempfile::tempdir;

fn parallel_doc() -> GraphExportDocument {
    GraphExportDocument {
        prompt_presets: Vec::new(),
        format_version: 1,
        name: "parallel-doc".to_string(),
        description: None,
        nodes: vec![
            GraphExportNode {
                name: "fanout".to_string(),
                kind: GraphNodeKind::Router,
                position: 1,
                config: serde_json::json!({
                    "decider": "deterministic",
                    "fanout": "all",
                    "routes": [{"label": "a"}, {"label": "b"}],
                }),
            },
            GraphExportNode {
                name: "branch-a".to_string(),
                kind: GraphNodeKind::Check,
                position: 2,
                config: serde_json::json!({"command": "true"}),
            },
            GraphExportNode {
                name: "branch-b".to_string(),
                kind: GraphNodeKind::Check,
                position: 3,
                config: serde_json::json!({"command": "true"}),
            },
            GraphExportNode {
                name: "converge".to_string(),
                kind: GraphNodeKind::Join,
                position: 4,
                config: serde_json::json!({"policy": "all"}),
            },
            GraphExportNode {
                name: "done".to_string(),
                kind: GraphNodeKind::Check,
                position: 5,
                config: serde_json::json!({"command": "true"}),
            },
        ],
        edges: vec![
            GraphExportEdge {
                from_node: "fanout".to_string(),
                to_node: "branch-a".to_string(),
                condition: GraphEdgeCondition::Route("a".to_string()),
            },
            GraphExportEdge {
                from_node: "fanout".to_string(),
                to_node: "branch-b".to_string(),
                condition: GraphEdgeCondition::Route("b".to_string()),
            },
            GraphExportEdge {
                from_node: "branch-a".to_string(),
                to_node: "converge".to_string(),
                condition: GraphEdgeCondition::Always,
            },
            GraphExportEdge {
                from_node: "branch-b".to_string(),
                to_node: "converge".to_string(),
                condition: GraphEdgeCondition::Always,
            },
            GraphExportEdge {
                from_node: "converge".to_string(),
                to_node: "done".to_string(),
                condition: GraphEdgeCondition::Always,
            },
        ],
        ensembles: vec![],
        infra_node: None,
        hooks: Default::default(),
        enabled: true,
        enable_at: None,
        expires_at: None,
        spec_review_mode: Default::default(),
        approval_mode: Default::default(),
    }
}

#[test]
fn import_accepts_paired_router_all_plus_join() {
    let dir = tempdir().unwrap();
    let plan = build_import_plan_with_prompts(&parallel_doc(), "new-graph", dir.path()).unwrap();
    assert_eq!(plan.nodes.len(), 5);
    assert_eq!(plan.edges.len(), 5);
    let join = plan
        .nodes
        .iter()
        .find(|node| node.kind == GraphNodeKind::Join)
        .expect("join survives import");
    assert_eq!(join.config, serde_json::json!({"policy": "all"}));
}

#[test]
fn export_import_round_trip_preserves_parallel_block() {
    let dir = tempdir().unwrap();
    let plan = build_import_plan_with_prompts(&parallel_doc(), "graph-1", dir.path()).unwrap();
    let lp = make_graph("round-trip");
    let exported = build_export_document(&lp, &plan.nodes, &plan.edges, &[]).unwrap();
    let router = exported
        .nodes
        .iter()
        .find(|node| node.kind == GraphNodeKind::Router)
        .expect("router survives export");
    assert_eq!(router.config["fanout"], serde_json::json!("all"));
    let join = exported
        .nodes
        .iter()
        .find(|node| node.kind == GraphNodeKind::Join)
        .expect("join survives export");
    assert_eq!(join.config, serde_json::json!({"policy": "all"}));
    // And the exported document re-imports cleanly.
    let dir2 = tempdir().unwrap();
    let plan2 = build_import_plan_with_prompts(&exported, "graph-2", dir2.path()).unwrap();
    assert_eq!(plan2.nodes.len(), 5);
}

#[test]
fn import_refuses_orphan_join_once_edges_exist() {
    let mut doc = parallel_doc();
    doc.nodes.retain(|node| node.name != "fanout");
    doc.edges.retain(|edge| edge.from_node != "fanout");
    let dir = tempdir().unwrap();
    let err = build_import_plan_with_prompts(&doc, "new-graph", dir.path()).unwrap_err();
    assert!(err.contains("not paired"), "{err}");
}
