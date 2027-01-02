//! The `graph_watch` drawing: `reduce_drawing` keeps what the plate draws
//! and nothing else — no prompt, command, instruction, template, hook,
//! preset, description, timeout or crew text reaches the wire.

use std::collections::BTreeMap;

use serde_json::json;

use chrono::Utc;

use super::graphs::graph_row;
use super::test_db;
use crate::db::Database;
use crate::domain::graph_transfer::{
    GraphExportDocument, GraphExportEdge, GraphExportEnsemble, GraphExportEnsembleMember,
    GraphExportEnsembleTarget, GraphExportEntrySource, GraphExportNode, GraphExportPromptPreset,
};
use crate::domain::graphs::{
    Ensemble, EnsembleKind, EnsembleMember, GraphEdge, GraphNode, GraphStatus,
};
use crate::domain::graphs::{GraphEdgeCondition, GraphNodeKind};
use crate::sessions::graph_drawing::reduce_drawing;
use crate::sessions::graphs::{build_watch, graph_frame};

/// Every text the plate never draws carries this marker.
const SECRET: &str = "SECRET";

fn export_document() -> GraphExportDocument {
    let agent = GraphExportNode {
        name: "plan".to_string(),
        kind: GraphNodeKind::Agent,
        position: 0,
        config: json!({
            "platform": "claude",
            "model": "opus",
            "commit_rights": true,
            "prompt": format!("{SECRET} agent prompt"),
            "command": format!("{SECRET} command"),
            "instruction": format!("{SECRET} instruction"),
            "routes": [{"label": "ship", "prompt": format!("{SECRET} route prompt")}],
        }),
    };
    let check = GraphExportNode {
        name: "verify".to_string(),
        kind: GraphNodeKind::Check,
        position: 1,
        config: json!({"command": format!("{SECRET} check command")}),
    };
    let ensemble = GraphExportEnsemble {
        name: "crew-a".to_string(),
        kind: Some("cascade".to_string()),
        commit_rights: false,
        read_only: false,
        prompt_template: format!("{SECRET} template"),
        entry_from_node: GraphExportEnsembleTarget::Node("plan".to_string()),
        entry_condition: GraphEdgeCondition::Pass,
        extra_entry_sources: vec![GraphExportEntrySource {
            from_node: "verify".to_string(),
            condition: GraphEdgeCondition::Fail,
        }],
        on_pass_to: GraphExportEnsembleTarget::Node("verify".to_string()),
        on_fail_to: Some(GraphExportEnsembleTarget::Ensemble {
            ensemble: "crew-b".to_string(),
        }),
        min_pass: 1,
        timeout_minutes: 99,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        crew: Some(format!("{SECRET} crew")),
        members: vec![GraphExportEnsembleMember {
            platform: Some("claude".to_string()),
            model: Some("sonnet".to_string()),
            prompt_override: Some(format!("{SECRET} member prompt")),
            timeout_minutes: Some(7),
        }],
        mutex: vec![],
    };
    GraphExportDocument {
        format_version: 6,
        name: "plate".to_string(),
        description: Some(format!("{SECRET} description")),
        nodes: vec![agent, check],
        edges: vec![GraphExportEdge {
            from_node: "plan".to_string(),
            to_node: "verify".to_string(),
            condition: GraphEdgeCondition::Pass,
        }],
        ensembles: vec![ensemble],
        infra_node: Some("infra".to_string()),
        hooks: BTreeMap::new(),
        prompt_presets: vec![GraphExportPromptPreset {
            name: "preset".to_string(),
            content: format!("{SECRET} preset"),
        }],
        enabled: true,
        enable_at: None,
        expires_at: None,
        spec_review_mode: Default::default(),
        approval_mode: Default::default(),
    }
}

#[test]
fn drawing_wire_text_carries_no_prompt_command_or_instruction() {
    let document = export_document();
    let text = serde_json::to_string(&reduce_drawing(&document)).unwrap();
    assert!(!text.contains(SECRET), "drawing leaked text: {text}");
    for key in ["prompt_presets", "hooks", "description", "prompt_template"] {
        assert!(!text.contains(key), "drawing carries {key}: {text}");
    }
}

#[test]
fn drawing_keeps_the_fields_the_plate_draws_equal_to_the_export() {
    let document = export_document();
    let drawing = reduce_drawing(&document);

    assert_eq!(drawing.format_version, document.format_version);
    assert_eq!(drawing.name, document.name);
    assert_eq!(drawing.infra_node.as_deref(), Some("infra"));

    assert_eq!(drawing.nodes.len(), 2);
    let node = &drawing.nodes[0];
    assert_eq!(node.name, "plan");
    assert_eq!(node.kind, GraphNodeKind::Agent);
    assert_eq!(node.position, 0);
    assert_eq!(
        node.config,
        json!({
            "platform": "claude",
            "model": "opus",
            "commit_rights": true,
            "routes": [{"label": "ship"}],
        })
    );
    assert_eq!(drawing.nodes[1].config, json!({}));

    assert_eq!(drawing.edges.len(), 1);
    assert_eq!(drawing.edges[0].from_node, "plan");
    assert_eq!(drawing.edges[0].to_node, "verify");
    assert_eq!(drawing.edges[0].condition, document.edges[0].condition);

    let ensemble = &drawing.ensembles[0];
    let source = &document.ensembles[0];
    assert_eq!(ensemble.name, source.name);
    assert_eq!(ensemble.kind, source.kind);
    assert_eq!(ensemble.min_pass, source.min_pass);
    assert_eq!(ensemble.entry_from_node, source.entry_from_node);
    assert_eq!(ensemble.entry_condition, source.entry_condition);
    assert_eq!(ensemble.extra_entry_sources, source.extra_entry_sources);
    assert_eq!(ensemble.on_pass_to, source.on_pass_to);
    assert_eq!(ensemble.on_fail_to, source.on_fail_to);
    assert_eq!(ensemble.members.len(), 1);
    assert_eq!(ensemble.members[0].platform.as_deref(), Some("claude"));
    assert_eq!(ensemble.members[0].model.as_deref(), Some("sonnet"));
}

#[test]
fn drawing_omits_infra_node_when_the_graph_has_none() {
    let mut document = export_document();
    document.infra_node = None;
    let value = serde_json::to_value(reduce_drawing(&document)).unwrap();
    assert!(value.get("infra_node").is_none(), "{value}");
}

fn graph_node(
    graph: &str,
    name: &str,
    kind: GraphNodeKind,
    position: i64,
    config: serde_json::Value,
) -> GraphNode {
    GraphNode {
        id: format!("{graph}-{name}"),
        spec_id: None,
        graph_id: Some(graph.to_string()),
        name: name.to_string(),
        kind,
        config,
        position,
        created_at: Utc::now(),
    }
}

fn graph_edge(graph: &str, from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: format!("{graph}-{from}->{to}"),
        spec_id: None,
        graph_id: Some(graph.to_string()),
        from_node: format!("{graph}-{from}"),
        to_node: format!("{graph}-{to}"),
        condition,
    }
}

/// A watched graph holding every text the plate never draws: an agent, a
/// router, an ensemble with members and a template, a description, and an
/// infra node.
fn seed_leaky_graph(db: &Database) {
    let mut graph = graph_row("g-leak", GraphStatus::Running, "/srv/work/leak");
    graph.description = Some(format!("{SECRET} graph description"));
    graph.infra_node_id = Some("g-leak-infra-node".to_string());
    db.insert_graph(&graph).unwrap();

    let g = "g-leak";
    let plan = graph_node(
        g,
        "plan",
        GraphNodeKind::Agent,
        0,
        json!({
            "platform": "claude", "model": "opus", "commit_rights": true,
            "prompt_template": format!("{SECRET} agent prompt"),
            "command": format!("{SECRET} command"),
            "instruction": format!("{SECRET} instruction"),
        }),
    );
    let pick = graph_node(
        g,
        "pick",
        GraphNodeKind::Router,
        1,
        json!({
            "routes": [{"label": "ship", "prompt": format!("{SECRET} route prompt")}],
        }),
    );
    let infra = graph_node(
        g,
        "infra-node",
        GraphNodeKind::Agent,
        2,
        json!({
            "prompt_template": format!("{SECRET} infra prompt"),
        }),
    );
    for node in [&plan, &pick, &infra] {
        db.insert_graph_node(node).unwrap();
    }
    let members = ["m1", "m2"];
    let member_nodes: Vec<GraphNode> = members
        .iter()
        .enumerate()
        .map(|(i, name)| {
            graph_node(
                g,
                name,
                GraphNodeKind::Agent,
                3 + i as i64,
                json!({
                    "prompt_template": format!("{SECRET} member prompt"),
                }),
            )
        })
        .collect();
    let join = graph_node(g, "quorum", GraphNodeKind::Join, 5, json!({}));
    let mut edges = vec![graph_edge(g, "plan", "pick", GraphEdgeCondition::Pass)];
    for member in members {
        edges.push(graph_edge(g, "plan", member, GraphEdgeCondition::Always));
        edges.push(graph_edge(g, member, "quorum", GraphEdgeCondition::Always));
    }
    edges.push(graph_edge(g, "quorum", "pick", GraphEdgeCondition::Pass));
    let ensemble = Ensemble {
        mutex: Vec::new(),
        commit_rights: false,
        read_only: false,
        id: "g-leak-ens".to_string(),
        spec_id: None,
        graph_id: Some(g.to_string()),
        name: "crew-a".to_string(),
        prompt_template: format!("{SECRET} template"),
        join_node_id: join.id.clone(),
        entry_from_node: plan.id,
        entry_condition: GraphEdgeCondition::Always,
        min_pass: 1,
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
        timeout_minutes: 30,
        infra_retry_limit: None,
        infra_crash_max_seconds: None,
        infra_backoff_seconds: None,
        on_pass_to: pick.id,
        on_fail_to: None,
        kind: EnsembleKind::Parallel,
        round_robin_index: None,
        created_at: Utc::now(),
        crew_id: None,
        crew_name: None,
        crew_version_applied: None,
    };
    let rows: Vec<EnsembleMember> = member_nodes
        .iter()
        .enumerate()
        .map(|(i, node)| EnsembleMember {
            ensemble_id: ensemble.id.clone(),
            node_id: node.id.clone(),
            position: i as i64,
            platform: "openrouter".to_string(),
            model: Some(format!("model-{i}")),
            prompt_override: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        })
        .collect();
    db.insert_ensemble_unit(&ensemble, &rows, &member_nodes, &join, &edges)
        .unwrap();
}

#[test]
fn watched_graph_frame_leaks_no_drawing_text_and_names_its_infra_node() {
    let (db, _dir) = test_db();
    seed_leaky_graph(&db);

    let Ok((drawing, state)) = build_watch(&db, "g-leak") else {
        panic!("graph_watch should start for a live graph");
    };
    let frame = graph_frame("h1", "g-leak", &drawing, &state);
    assert!(!frame.contains(SECRET), "graph frame leaked: {frame}");
    assert!(!frame.contains("prompt_template"), "{frame}");
    assert_eq!(drawing.infra_node.as_deref(), Some("infra-node"));
    assert!(
        drawing.nodes.iter().any(|node| node.name == "infra-node"),
        "the infra node is one of the drawn nodes"
    );
    assert_eq!(drawing.ensembles.len(), 1);
    assert_eq!(drawing.ensembles[0].members.len(), 2);
    assert_eq!(drawing.nodes[1].config["routes"][0]["label"], "ship");
}
