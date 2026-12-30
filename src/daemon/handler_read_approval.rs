//! `graph get`/`graph list` JSON for the per-graph spec-review override,
//! `approval_mode` and parked items. Split out of `handler_read` to keep it
//! under the file-size cap.

use crate::daemon::handler_formatting::internal_error;
use crate::db::Database;
use crate::domain::graphs::Graph;
use rmcp::ErrorData as McpError;

/// Surface the per-graph spec-review override: the stored `spec_review_mode`
/// plus `spec_review_effective`, the mode resolved against the current
/// global `spec_review.enabled`.
pub(crate) fn set_spec_review_json(out: &mut serde_json::Value, lp: &Graph) {
    out["spec_review_mode"] = serde_json::json!(lp.spec_review_mode.as_str());
    out["approval_mode"] = serde_json::json!(lp.approval_mode.as_str());
    let dir =
        crate::daemon::helpers::data_dir().unwrap_or_else(|_| crate::domain::prompts::canopy_dir());
    let global = crate::domain::canopy_config::CanopyConfig::load(&dir)
        .spec_review
        .is_active();
    out["spec_review_effective"] = serde_json::json!(lp.spec_review_mode.resolves_enabled(global));
}

/// The graph's parked items (ideas and bound specs held at an approval node
/// in `queue` mode), so `graph get` and `graph list` can show them.
pub(crate) fn set_parked_items_json(
    db: &Database,
    out: &mut serde_json::Value,
    lp: &Graph,
) -> Result<(), McpError> {
    out["parked_items"] =
        serde_json::json!(db.count_parked_items(&lp.id).map_err(internal_error)?);
    Ok(())
}
