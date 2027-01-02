//! The reduced drawing a `graph_watch` answer carries: the part of a graph's
//! export document the Remote plate draws. Nothing the plate never shows —
//! prompt text, commands, instructions, templates, hooks, presets,
//! descriptions, ensemble timeouts or crews — is sent.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::domain::graph_transfer::{
    GraphExportDocument, GraphExportEnsemble, GraphExportEnsembleTarget, GraphExportEntrySource,
    GraphExportNode,
};
use crate::domain::graphs::{GraphEdgeCondition, GraphNodeKind};

/// The `document` of a `graph` answer: what the plate draws.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraphDrawing {
    pub format_version: i64,
    pub name: String,
    pub nodes: Vec<DrawingNode>,
    pub edges: Vec<DrawingEdge>,
    #[serde(default)]
    pub ensembles: Vec<DrawingEnsemble>,
    /// The name of the graph's infra node, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub infra_node: Option<String>,
}

/// One node: its config keeps only `platform`, `model`, `commit_rights`
/// and the routes' labels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrawingNode {
    pub name: String,
    pub kind: GraphNodeKind,
    pub position: i64,
    pub config: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrawingEdge {
    pub from_node: String,
    pub to_node: String,
    pub condition: GraphEdgeCondition,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrawingEnsemble {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub min_pass: i64,
    pub entry_from_node: GraphExportEnsembleTarget,
    pub entry_condition: GraphEdgeCondition,
    #[serde(default)]
    pub extra_entry_sources: Vec<GraphExportEntrySource>,
    pub on_pass_to: GraphExportEnsembleTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_fail_to: Option<GraphExportEnsembleTarget>,
    #[serde(default)]
    pub members: Vec<DrawingMember>,
}

/// An ensemble member as the plate draws it: its harness and model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrawingMember {
    pub platform: Option<String>,
    pub model: Option<String>,
}

/// Reduces a graph's export document to its drawing. The edge and ensemble
/// conditions and targets are the export's own closed values, never text.
pub(crate) fn reduce_drawing(document: &GraphExportDocument) -> GraphDrawing {
    GraphDrawing {
        format_version: document.format_version,
        name: document.name.clone(),
        nodes: document.nodes.iter().map(reduce_node).collect(),
        edges: document
            .edges
            .iter()
            .map(|edge| DrawingEdge {
                from_node: edge.from_node.clone(),
                to_node: edge.to_node.clone(),
                condition: edge.condition.clone(),
            })
            .collect(),
        ensembles: document.ensembles.iter().map(reduce_ensemble).collect(),
        infra_node: document.infra_node.clone(),
    }
}

fn reduce_node(node: &GraphExportNode) -> DrawingNode {
    DrawingNode {
        name: node.name.clone(),
        kind: node.kind,
        position: node.position,
        config: reduce_config(&node.config),
    }
}

/// Keeps `platform`, `model` and `commit_rights` when the node has them,
/// and `routes` reduced to `[{label}]`. Every other key is dropped.
fn reduce_config(config: &Value) -> Value {
    let mut kept = Map::new();
    let Some(source) = config.as_object() else {
        return Value::Object(kept);
    };
    for key in ["platform", "model", "commit_rights"] {
        if let Some(value) = source.get(key) {
            kept.insert(key.to_string(), value.clone());
        }
    }
    if let Some(routes) = source.get("routes").and_then(Value::as_array) {
        let labels = routes
            .iter()
            .map(|route| {
                let label = route.get("label").cloned().unwrap_or(Value::Null);
                serde_json::json!({ "label": label })
            })
            .collect();
        kept.insert("routes".to_string(), Value::Array(labels));
    }
    Value::Object(kept)
}

fn reduce_ensemble(ensemble: &GraphExportEnsemble) -> DrawingEnsemble {
    DrawingEnsemble {
        name: ensemble.name.clone(),
        kind: ensemble.kind.clone(),
        min_pass: ensemble.min_pass,
        entry_from_node: ensemble.entry_from_node.clone(),
        entry_condition: ensemble.entry_condition.clone(),
        extra_entry_sources: ensemble.extra_entry_sources.clone(),
        on_pass_to: ensemble.on_pass_to.clone(),
        on_fail_to: ensemble.on_fail_to.clone(),
        members: ensemble
            .members
            .iter()
            .map(|member| DrawingMember {
                platform: member.platform.clone(),
                model: member.model.clone(),
            })
            .collect(),
    }
}
