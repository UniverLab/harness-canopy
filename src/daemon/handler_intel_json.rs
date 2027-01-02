//! JSON builders and replacement lookups for the Intelligence read tools.
//! Moved verbatim out of `handler_intel.rs` to keep that file under the
//! line budget; `handler_intel` re-exports every item, so callers' paths
//! are unchanged.

/// Replacement pointers for the superseded nodes among `nodes`: node id to
/// the id of the node that replaces it. Feeds [`mark_inactive`].
pub(crate) fn replacement_map<'a>(
    db: &crate::db::Database,
    nodes: impl IntoIterator<Item = &'a crate::db::intelligence::IntelligenceNodeRecord>,
) -> std::collections::HashMap<String, String> {
    nodes
        .into_iter()
        .filter(|node| node.lifecycle == "superseded")
        .filter_map(|node| {
            db.intelligence_superseded_by(&node.id)
                .ok()
                .flatten()
                .map(|target| (node.id.clone(), target))
        })
        .collect()
}

/// Adds `lifecycle` to an inactive node's JSON, plus `superseded_by` when
/// the replacement is known. Active nodes are left as they are, so default
/// output does not change.
pub(crate) fn mark_inactive(
    value: &mut serde_json::Value,
    node: &crate::db::intelligence::IntelligenceNodeRecord,
    replacements: &std::collections::HashMap<String, String>,
) {
    if node.lifecycle == "active" {
        return;
    }
    if let Some(obj) = value.as_object_mut() {
        obj.insert("lifecycle".to_string(), serde_json::json!(node.lifecycle));
        if let Some(target) = replacements.get(&node.id) {
            obj.insert("superseded_by".to_string(), serde_json::json!(target));
        }
    }
}

/// JSON rows for `nodes`, each marked by [`mark_inactive`].
pub(crate) fn nodes_json(
    nodes: &[crate::db::intelligence::IntelligenceNodeRecord],
    replacements: &std::collections::HashMap<String, String>,
) -> Vec<serde_json::Value> {
    nodes
        .iter()
        .map(|node| {
            let mut value = intelligence_node_json(node);
            mark_inactive(&mut value, node, replacements);
            value
        })
        .collect()
}

pub(crate) fn intelligence_node_json(
    node: &crate::db::intelligence::IntelligenceNodeRecord,
) -> serde_json::Value {
    serde_json::json!({
        "id": node.id,
        "kind": node.kind,
        "status": node.status,
        "title": node.title,
        "body": node.body,
        "metadata": node.metadata,
        "project_hash": node.project_hash,
        "session_id": node.session_id,
        "created_at": node.created_at,
        "updated_at": node.updated_at,
    })
}

/// Compact projection of an intelligence node for `intelligence_admin` `walk`:
/// `id`, `kind`, `title`, `created_at`, `updated_at` and `project_hash`,
/// omitting `body` and `metadata`. Uses the same field names as the rows
/// `intelligence_search` emits where the fields overlap — no second compact
/// shape for the same entity. The database layer keeps returning whole
/// nodes; this projection happens at the MCP boundary, where the budget
/// lives.
pub(crate) fn intelligence_node_compact_json(
    node: &crate::db::intelligence::IntelligenceNodeRecord,
) -> serde_json::Value {
    serde_json::json!({
        "id": node.id,
        "kind": node.kind,
        "title": node.title,
        "project_hash": node.project_hash,
        "created_at": node.created_at,
        "updated_at": node.updated_at,
    })
}

/// JSON for one `intelligence_upsert` duplicate candidate — id, kind,
/// title, project_hash and a short excerpt, never the full body. CB45.
pub(crate) fn intelligence_duplicate_candidate_json(
    candidate: &crate::db::intelligence::DuplicateCandidate,
) -> serde_json::Value {
    serde_json::json!({
        "id": candidate.id,
        "kind": candidate.kind,
        "title": candidate.title,
        "project_hash": candidate.project_hash,
        "excerpt": candidate.excerpt,
    })
}

pub(crate) fn intelligence_edge_json(
    edge: &crate::db::intelligence::IntelligenceEdgeRecord,
) -> serde_json::Value {
    serde_json::json!({
        "id": edge.id,
        "from_node_id": edge.from_node_id,
        "to_node_id": edge.to_node_id,
        "relation": edge.relation,
        "weight": edge.weight,
        "created_at": edge.created_at,
    })
}

pub(crate) fn activity_log_entry_json(
    entry: &crate::db::activity_log::ActivityLogEntry,
) -> serde_json::Value {
    serde_json::json!({
        "id": entry.id,
        "workdir": entry.workdir,
        "source": entry.source,
        "source_id": entry.source_id,
        "kind": entry.kind,
        "message": entry.message,
        "payload": entry.payload,
        "created_at": entry.created_at,
    })
}

/// Missing-project warnings for `intelligence_get_context`: `Some(array)`
/// when at least one project in scope is `missing_path`, `None` otherwise so
/// the key is omitted entirely on a healthy registry. A scoped request only
/// warns about its own project; an unscoped one warns about every missing
/// project. Read failures yield `None` — context must never fail because a
/// warning could not be built.
pub(crate) fn missing_project_warnings(
    db: &crate::db::Database,
    scoped_hash: Option<&str>,
) -> Option<serde_json::Value> {
    let projects = db.list_projects().ok()?;
    let mut warnings = Vec::new();
    for project in projects.iter().filter(|p| p.is_missing()) {
        if let Some(hash) = scoped_hash {
            if project.hash != hash {
                continue;
            }
        }
        let target = project
            .remap_candidate
            .clone()
            .unwrap_or_else(|| project.path.clone());
        warnings.push(serde_json::json!({
            "project_hash": project.hash,
            "path": project.path,
            "status": project.health_status,
            "remap_candidate": project.remap_candidate,
            "hint": format!(
                "project remap {} {target} re-keys without losing history",
                project.hash,
            ),
        }));
    }
    if warnings.is_empty() {
        None
    } else {
        Some(serde_json::Value::Array(warnings))
    }
}
