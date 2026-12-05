//! Helper functions for spec handler tools — result builders and JSON formatters.

use crate::daemon::handler_formatting::internal_error;
use crate::daemon::handler_formatting::{build_id_result, build_json_result};
use crate::daemon::handler_run_exec::graph_run_blocker;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::graphs::{GraphRunStatus, GraphSpec};
use crate::domain::spec_type::{commit_message, SpecNaming};
use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;

/// SPECCODE: create response for `spec_edit create` — an untyped, unconventional
/// create succeeds but answers with a `warning` naming the consequence (no
/// code, no prebuilt commit message) instead of silently dropping the data.
/// A create without a workdir additionally carries a `warning_workdir` line:
/// the code was drawn from the empty-workdir counter, so it is not final
/// until a workdir is set.
pub(crate) fn spec_create_result(
    spec_id: &str,
    naming: &SpecNaming,
    no_workdir: bool,
) -> CallToolResult {
    const NO_WORKDIR_LINE: &str = "no workdir: the code comes from the empty-workdir counter; set a workdir before queueing so the code is final";
    if naming.spec_type.is_none() {
        let mut map = serde_json::Map::new();
        map.insert("spec_id".to_string(), serde_json::json!(spec_id));
        map.insert(
            "warning".to_string(),
            serde_json::json!(
                "Spec created without a type: it will have no code (e.g. FIX-7) and no commit \nmessage. Pass a Conventional Commits type (feat, fix, docs, style, refactor, perf, test, build, ci, chore, revert) or a conventional title like 'fix(tui): open F1 from inside a session'."
            ),
        );
        if no_workdir {
            map.insert(
                "warning_workdir".to_string(),
                serde_json::json!(NO_WORKDIR_LINE),
            );
        }
        build_json_result(&serde_json::Value::Object(map))
    } else if no_workdir {
        let mut map = serde_json::Map::new();
        map.insert("spec_id".to_string(), serde_json::json!(spec_id));
        map.insert(
            "warning_workdir".to_string(),
            serde_json::json!(NO_WORKDIR_LINE),
        );
        build_json_result(&serde_json::Value::Object(map))
    } else {
        build_id_result(spec_id, "spec_id")
    }
}

/// `intent` is capped at 500 characters: one human-approved sentence, not a
/// second description.
pub(crate) const MAX_SPEC_INTENT_CHARS: usize = 500;

/// The refusal the spec mandates while `spec_review.enabled` is true.
pub(crate) const INTENT_REQUIRED: &str = "intent is required while spec review is on: one human-approved sentence of what this spec must achieve";

/// Whether the built-in spec review is switched on in the effective config.
pub(crate) fn spec_review_enabled() -> Result<bool, McpError> {
    let dir = crate::daemon::helpers::data_dir()?;
    Ok(CanopyConfig::load(&dir).spec_review.enabled)
}

/// The effective review state for a spec: the owning graph's
/// `spec_review_mode` resolved against the global switch for bound specs,
/// the global switch itself for standalone specs (`None`) and unknown
/// graphs.
pub(crate) fn effective_spec_review_for_graph(
    db: &Database,
    graph_id: Option<&str>,
) -> Result<bool, McpError> {
    let global = spec_review_enabled()?;
    let Some(graph_id) = graph_id else {
        return Ok(global);
    };
    match db.get_graph(graph_id).map_err(internal_error)? {
        Some(graph) => Ok(graph.spec_review_mode.resolves_enabled(global)),
        None => Ok(global),
    }
}

/// Mark a spec dirty for review when `effective` is true, else
/// approved/no tier. Callers pass the owning graph's effective review state.
pub(crate) fn mark_spec_dirty_for_effective_review(
    db: &Database,
    spec_id: &str,
    effective: bool,
) -> Result<(), McpError> {
    if effective {
        db.mark_spec_unreviewed(spec_id).map_err(internal_error)?;
        crate::graph_engine::spec_review::wake_spec_review_worker();
    } else {
        db.mark_spec_review_approved_no_tier(spec_id)
            .map_err(internal_error)?;
    }
    Ok(())
}

/// Trim and size-check a caller-supplied intent. A blank value means "no
/// intent" (`None`); with the review on that is refused with the exact
/// message the spec pins.
pub(crate) fn normalize_spec_intent(
    intent: Option<&str>,
    review_enabled: bool,
) -> Result<Option<String>, String> {
    let intent = intent
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    if let Some(text) = &intent {
        if text.chars().count() > MAX_SPEC_INTENT_CHARS {
            return Err(format!(
                "intent must be at most {MAX_SPEC_INTENT_CHARS} characters"
            ));
        }
    }
    if review_enabled && intent.is_none() {
        return Err(INTENT_REQUIRED.to_string());
    }
    Ok(intent)
}

pub(crate) fn validate_at_least_one_bool(updates: &[bool], field_name: &str) -> Result<(), String> {
    if updates.iter().all(|&b| !b) {
        Err(format!(
            "{field_name} requires at least one field to update."
        ))
    } else {
        Ok(())
    }
}

/// Summary JSON for `spec list` / `spec get`.
pub(crate) fn spec_summary_json(spec: &GraphSpec, include_descriptions: bool) -> serde_json::Value {
    // SPECCODE: type/scope/code/commit_message are always surfaced (null
    // for a legacy spec with no type) — check nodes and agents build
    // deterministic commits from these.
    let spec_type = spec.spec_type.map(|t| serde_json::json!(t));
    let commit_message = spec
        .spec_type
        .map(|t| commit_message(t, spec.spec_scope.as_deref(), &spec.name));
    if include_descriptions {
        let mut obj = serde_json::json!({
            "id": spec.id,
            "graph_id": spec.graph_id,
            "name": spec.name,
            "description": spec.description,
            "intent": spec.intent,
            "workdir": spec.workdir,
            "position": spec.position,
            "parallelizable": spec.parallelizable,
            "status": spec.status.as_str(),
            "review_state": spec.review_state.as_str(),
            "review_tier": spec.review_tier.map(|t| t.as_str()),
            "review_findings": spec.review_findings,
            "type": spec_type,
            "scope": spec.spec_scope,
            "code": spec.spec_code,
            "commit_message": commit_message,
        });
        if let Some(via) = &spec.completed_via {
            obj["completed_via"] = serde_json::json!(via);
        }
        obj
    } else {
        serde_json::json!({
            "id": spec.id,
            "graph_id": spec.graph_id,
            "name": spec.name,
            "intent": spec.intent,
            "status": spec.status.as_str(),
            "review_state": spec.review_state.as_str(),
            "review_tier": spec.review_tier.map(|t| t.as_str()),
            "review_findings": spec.review_findings,
            "workdir": spec.workdir,
            "type": spec_type,
            "scope": spec.spec_scope,
            "code": spec.spec_code,
            "commit_message": commit_message,
        })
    }
}

pub(crate) struct SpecRunInfo {
    pub(crate) name: String,
    pub(crate) current_node: Option<String>,
    pub(crate) blocker: Option<String>,
    /// C19: how many separate graph executions this spec has failed with a
    /// genuine verdict — the persisted counter behind the cross-run attempt
    /// budget. Surfaced so an operator can see a spec approaching the limit
    /// before it actually blocks the graph, not just after.
    pub(crate) cross_run_attempts: i64,
    /// What the current run is waiting for, when it is `waiting` for named
    /// mutexes — one entry per resource with its current holder. Empty
    /// otherwise.
    pub(crate) waiting_for: Vec<crate::db::mutex_store::MutexWaitDetail>,
}

pub(crate) fn build_spec_run_info(
    db: &Database,
    spec: &GraphSpec,
) -> Result<SpecRunInfo, McpError> {
    let runs = db
        .list_graph_runs_for_spec(&spec.id)
        .map_err(internal_error)?;
    // A mutex-waiting run is the spec's current run exactly like a running
    // one — it is in flight, not history.
    let current_run = runs
        .iter()
        .rev()
        .find(|run| {
            matches!(
                run.status,
                GraphRunStatus::Running | GraphRunStatus::Waiting
            )
        })
        .or_else(|| runs.last());
    let current_node = current_run.map(|run| run.node_id.clone());
    let waiting_for = match current_run {
        Some(run) if run.status == GraphRunStatus::Waiting => db
            .get_graph_run_waiting_for(&run.id)
            .map_err(internal_error)?,
        _ => Vec::new(),
    };
    let blocker = runs.last().and_then(graph_run_blocker);
    let cross_run_attempts = db
        .get_graph_spec_cross_run_attempts(&spec.id)
        .map_err(internal_error)?;
    Ok(SpecRunInfo {
        name: spec.name.clone(),
        current_node,
        blocker,
        cross_run_attempts,
        waiting_for,
    })
}

/// Insert spec-review fields into a details JSON object.
pub(crate) fn insert_spec_review_detail_fields(out: &mut serde_json::Value, spec: &GraphSpec) {
    out["intent"] = serde_json::json!(spec.intent);
    out["review_state"] = serde_json::json!(spec.review_state.as_str());
    out["review_tier"] = serde_json::json!(spec.review_tier.map(|t| t.as_str()));
    out["review_findings"] = serde_json::json!(spec.review_findings);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intent_is_optional_and_trimmed_while_the_review_is_off() {
        assert_eq!(normalize_spec_intent(None, false).unwrap(), None);
        assert_eq!(normalize_spec_intent(Some("   "), false).unwrap(), None);
        assert_eq!(
            normalize_spec_intent(Some("  ship the field  "), false).unwrap(),
            Some("ship the field".to_string())
        );
    }

    #[test]
    fn review_on_rejects_an_empty_intent_with_the_pinned_message() {
        let error = normalize_spec_intent(None, true).unwrap_err();
        assert_eq!(error, INTENT_REQUIRED);
        assert_eq!(
            normalize_spec_intent(Some("  "), true).unwrap_err(),
            INTENT_REQUIRED
        );
        assert_eq!(
            normalize_spec_intent(Some("one sentence"), true).unwrap(),
            Some("one sentence".to_string())
        );
    }

    #[test]
    fn intent_over_five_hundred_characters_is_refused() {
        let long = "a".repeat(MAX_SPEC_INTENT_CHARS + 1);
        let error = normalize_spec_intent(Some(&long), false).unwrap_err();
        assert!(error.contains("500"), "{error}");
        let exact = "a".repeat(MAX_SPEC_INTENT_CHARS);
        assert!(normalize_spec_intent(Some(&exact), false).is_ok());
    }
}
