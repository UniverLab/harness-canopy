use super::{expected_path, GraphShape};
use crate::domain::graphs::{GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind};
use chrono::{DateTime, Utc};
use serde_json::json;
use std::collections::HashMap;

fn node(id: &str, kind: GraphNodeKind, position: i64) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: None,
        graph_id: Some("g".to_string()),
        name: id.to_string(),
        kind,
        config: json!({}),
        position,
        created_at: DateTime::<Utc>::from_timestamp(0, 0).expect("epoch"),
    }
}

fn router(id: &str, position: i64, config: serde_json::Value) -> GraphNode {
    let mut node = node(id, GraphNodeKind::Router, position);
    node.config = config;
    node
}

fn edge(id: &str, from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: None,
        graph_id: Some("g".to_string()),
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition,
    }
}

fn pass(id: &str, from: &str, to: &str) -> GraphEdge {
    edge(id, from, to, GraphEdgeCondition::Pass)
}

fn mk_shape(nodes: Vec<GraphNode>, edges: Vec<GraphEdge>) -> GraphShape {
    GraphShape {
        nodes,
        edges,
        ensemble_collapses: HashMap::new(),
    }
}

fn path_of(shape: &GraphShape, chosen: &[(&str, &str)]) -> Vec<String> {
    let chosen: HashMap<String, String> = chosen
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    expected_path(shape, &chosen)
}

fn agent_chain(ids: &[&str]) -> (Vec<GraphNode>, Vec<GraphEdge>) {
    let nodes = ids
        .iter()
        .enumerate()
        .map(|(i, id)| node(id, GraphNodeKind::Agent, i as i64))
        .collect();
    let edges = ids
        .windows(2)
        .enumerate()
        .map(|(i, pair)| pass(&format!("e{i}"), pair[0], pair[1]))
        .collect();
    (nodes, edges)
}

#[test]
fn straight_chain_follows_pass_and_always_edges() {
    let (nodes, mut edges) = agent_chain(&["a", "b", "c"]);
    edges[1].condition = GraphEdgeCondition::Always;
    let shape = mk_shape(nodes, edges);
    assert_eq!(path_of(&shape, &[]), vec!["a", "b", "c"]);
}

#[test]
fn fail_and_error_edges_are_never_followed() {
    let (nodes, mut edges) = agent_chain(&["a", "b", "c"]);
    edges.push(edge("f1", "a", "dead-fail", GraphEdgeCondition::Fail));
    edges.push(edge("e1", "a", "dead-error", GraphEdgeCondition::Error));
    let mut nodes = nodes;
    nodes.push(node("dead-fail", GraphNodeKind::Agent, 3));
    nodes.push(node("dead-error", GraphNodeKind::Agent, 4));
    nodes.push(node("dead-next", GraphNodeKind::Agent, 5));
    edges.push(pass("fx", "dead-fail", "dead-next"));
    let shape = mk_shape(nodes, edges);
    assert_eq!(path_of(&shape, &[]), vec!["a", "b", "c"]);
}

#[test]
fn ensemble_members_collapse_into_the_join() {
    let nodes = vec![
        node("entry", GraphNodeKind::Agent, 0),
        node("m1", GraphNodeKind::Agent, 1),
        node("m2", GraphNodeKind::Agent, 2),
        node("join", GraphNodeKind::Join, 3),
        node("next", GraphNodeKind::Agent, 4),
    ];
    let edges = vec![
        pass("e1", "entry", "m1"),
        pass("e2", "entry", "m2"),
        pass("e3", "m1", "join"),
        pass("e4", "m2", "join"),
        pass("e5", "join", "next"),
    ];
    let mut shape = mk_shape(nodes, edges);
    shape
        .ensemble_collapses
        .insert("m1".to_string(), "join".to_string());
    shape
        .ensemble_collapses
        .insert("m2".to_string(), "join".to_string());
    assert_eq!(path_of(&shape, &[]), vec!["entry", "join", "next"]);
}

#[test]
fn router_follows_longest_branch_until_route_is_chosen() {
    let nodes = vec![
        node("s", GraphNodeKind::Agent, 0),
        router("r", 1, json!({})),
        node("a", GraphNodeKind::Agent, 2),
        node("b1", GraphNodeKind::Agent, 3),
        node("b2", GraphNodeKind::Agent, 4),
        node("z", GraphNodeKind::Agent, 5),
    ];
    let edges = vec![
        pass("e0", "s", "r"),
        edge(
            "r-short",
            "r",
            "a",
            GraphEdgeCondition::Route("short".into()),
        ),
        edge(
            "r-long",
            "r",
            "b1",
            GraphEdgeCondition::Route("long".into()),
        ),
        pass("e1", "a", "z"),
        pass("e2", "b1", "b2"),
        pass("e3", "b2", "z"),
    ];
    let shape = mk_shape(nodes, edges);
    // Unchosen: the "long" branch has the longest remaining path.
    assert_eq!(path_of(&shape, &[]), vec!["s", "r", "b1", "b2", "z"]);
    // Chosen: only the selected route is followed.
    assert_eq!(path_of(&shape, &[("r", "short")]), vec!["s", "r", "a", "z"]);
}

#[test]
fn structured_router_all_to_join_counts_each_branch_node_once() {
    let nodes = vec![
        node("s", GraphNodeKind::Agent, 0),
        router("r", 1, json!({"decider": "deterministic", "fanout": "all"})),
        node("b1", GraphNodeKind::Agent, 2),
        node("b2a", GraphNodeKind::Agent, 3),
        node("b2b", GraphNodeKind::Agent, 4),
        node("join", GraphNodeKind::Join, 5),
        node("n", GraphNodeKind::Agent, 6),
    ];
    let edges = vec![
        pass("e0", "s", "r"),
        edge("r-x", "r", "b1", GraphEdgeCondition::Route("x".into())),
        edge("r-y", "r", "b2a", GraphEdgeCondition::Route("y".into())),
        pass("e1", "b1", "join"),
        pass("e2", "b2a", "b2b"),
        pass("e3", "b2b", "join"),
        pass("e4", "join", "n"),
    ];
    let shape = mk_shape(nodes, edges);
    assert_eq!(
        path_of(&shape, &[]),
        vec!["s", "r", "b1", "b2a", "b2b", "join", "n"]
    );
    // A chosen route narrows the block to that branch only.
    assert_eq!(
        path_of(&shape, &[("r", "x")]),
        vec!["s", "r", "b1", "join", "n"]
    );
}

#[test]
fn pass_edge_cycle_is_cut_at_the_first_repeat() {
    let (nodes, edges) = agent_chain(&["a", "b", "c"]);
    let mut edges = edges;
    edges.push(pass("back", "c", "a"));
    let shape = mk_shape(nodes, edges);
    assert_eq!(path_of(&shape, &[]), vec!["a", "b", "c"]);
}

#[test]
fn empty_graph_has_no_path() {
    let shape = mk_shape(Vec::new(), Vec::new());
    assert!(path_of(&shape, &[]).is_empty());
}
