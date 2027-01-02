//! Records one query event per Intelligence read (search, get_context and
//! graph walk). Recording is best effort: a failure logs a warning and never
//! fails the read that triggered it.
//!
//! Handlers call one of the `record_*` helpers with the response's nodes, so
//! a hit is always a node that was actually returned.

use std::sync::Arc;

use chrono::Utc;

use crate::db::intelligence::telemetry::QueryEvent;
use crate::db::intelligence::{IntelligenceGraphWalk, IntelligenceNodeRecord};
use crate::db::Database;

/// Tool label recorded for graph walks: the admin tool's walk action.
const WALK_TOOL: &str = "intelligence_admin walk";

/// Record a `intelligence_search` read. `project_hash` is empty when the
/// search ran unscoped.
pub(crate) fn record_search(
    db: &Database,
    project_hash: &str,
    query: &str,
    results: &[IntelligenceNodeRecord],
) {
    let ids = node_ids(results.iter());
    let event = QueryEvent {
        project_hash: project_hash.to_string(),
        tool: "intelligence_search".to_string(),
        query_text: query.to_string(),
        seed_nodes: ids.clone(),
        hit_count: ids.len(),
        visited_nodes: ids,
        traversed_edges: Vec::new(),
    };
    record_or_warn(db, &event);
}

/// Record an `intelligence_get_context` read: the knowledge rows it returned,
/// root and traversed alike. `scope` is stored as the query text.
pub(crate) fn record_context(
    db: &Database,
    project_hash: Option<&str>,
    scope: &str,
    generic: &[IntelligenceNodeRecord],
    project_rows: &[(IntelligenceNodeRecord, String, Option<String>)],
) {
    let ids = node_ids(
        generic
            .iter()
            .chain(project_rows.iter().map(|(node, _, _)| node)),
    );
    let event = QueryEvent {
        project_hash: project_hash.unwrap_or_default().to_string(),
        tool: "intelligence_get_context".to_string(),
        query_text: scope.to_string(),
        seed_nodes: Vec::new(),
        hit_count: ids.len(),
        visited_nodes: ids,
        traversed_edges: Vec::new(),
    };
    record_or_warn(db, &event);
}

/// Record a graph walk: the root is the seed, every returned node is visited,
/// and each traversed edge is stored as `from>relation>to`.
pub(crate) fn record_walk(db: &Database, graph: &IntelligenceGraphWalk) {
    // The walk's `nodes` already include the root.
    let visited = node_ids(graph.nodes.iter());
    let event = QueryEvent {
        project_hash: graph.root.project_hash.clone().unwrap_or_default(),
        tool: WALK_TOOL.to_string(),
        query_text: graph.root.id.clone(),
        seed_nodes: vec![graph.root.id.clone()],
        hit_count: visited.len(),
        visited_nodes: visited,
        traversed_edges: graph
            .edges
            .iter()
            .map(|e| format!("{}>{}>{}", e.from_node_id, e.relation, e.to_node_id))
            .collect(),
    };
    record_or_warn(db, &event);
}

/// Delete events older than 30 days. Runs on the health routine's poll.
pub(crate) async fn prune_query_events(db: Arc<Database>) {
    match tokio::task::spawn_blocking(move || db.purge_query_events(Utc::now().timestamp())).await {
        Ok(Ok(count)) if count > 0 => {
            tracing::info!(
                "intelligence query telemetry: purged {count} event(s) older than 30 days"
            );
        }
        Ok(Err(e)) => tracing::warn!("intelligence query telemetry purge: {e:#}"),
        Err(e) => tracing::warn!("intelligence query telemetry purge: task panicked: {e}"),
        _ => {}
    }
}

fn node_ids<'a>(nodes: impl Iterator<Item = &'a IntelligenceNodeRecord>) -> Vec<String> {
    nodes.map(|node| node.id.clone()).collect()
}

fn record_or_warn(db: &Database, event: &QueryEvent) {
    if let Err(e) = db.record_query_event(event, Utc::now().timestamp()) {
        tracing::warn!("intelligence query telemetry: {e:#}");
    }
}

#[cfg(test)]
#[path = "intel_telemetry_tests.rs"]
mod tests;
