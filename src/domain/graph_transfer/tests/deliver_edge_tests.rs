//! A deliver node without an outgoing edge is a valid last node: it ends the
//! run there. Covers the shared validator and the export-then-validate round
//! trip through the document validator.
use super::*;
use super::{make_edge, make_graph, make_node};
use crate::domain::validation::{validate_graph_with_ensembles, GraphEdgeView, GraphNodeView};

/// A check node feeding a deliver node that has no outgoing edge.
fn kick_and_herald() -> (Graph, Vec<GraphNode>, Vec<GraphEdge>) {
    let lp = make_graph("deliver-last");
    let nodes = vec![
        make_node(
            "kick",
            "kick",
            GraphNodeKind::Check,
            serde_json::json!({"command": "true"}),
            1,
        ),
        make_node(
            "herald",
            "herald",
            GraphNodeKind::Deliver,
            serde_json::json!({
                "target_session_name": "orch",
                "prompt_template": "news for {{spec_name}}: {{previous_output}}",
            }),
            2,
        ),
    ];
    let edges = vec![make_edge(
        "e1",
        "kick",
        "herald",
        GraphEdgeCondition::Always,
    )];
    (lp, nodes, edges)
}

#[test]
fn export_of_deliver_without_outgoing_edge_validates() {
    let (lp, nodes, edges) = kick_and_herald();
    let doc = build_export_document(&lp, &nodes, &edges, &[]).unwrap();
    let value = serde_json::to_value(&doc).unwrap();
    let report = crate::daemon::graph_validate::validate_document_value(&value);
    assert_eq!(report["ok"], true, "got: {report}");
}

#[test]
fn validator_accepts_deliver_with_zero_outgoing_edges() {
    let kick_id = "kick".to_string();
    let deliver_id = "herald".to_string();
    let no_labels: Vec<String> = Vec::new();
    let nodes = [
        GraphNodeView {
            id: &kick_id,
            kind: GraphNodeKind::Check,
            route_labels: &no_labels,
        },
        GraphNodeView {
            id: &deliver_id,
            kind: GraphNodeKind::Deliver,
            route_labels: &no_labels,
        },
    ];
    let edges = [GraphEdgeView {
        from: &kick_id,
        to: &deliver_id,
        condition: &GraphEdgeCondition::Always,
    }];
    let result = validate_graph_with_ensembles(&nodes, &edges, &[]);
    assert!(result.is_ok(), "got: {result:?}");
}
