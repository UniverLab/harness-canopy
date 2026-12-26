//! Per-graph `spec_review_mode` parsing and application, split out so
//! `handler_graphs` and `handler_graph_updates` stay within the size gate.
//! Behaviour: strict parse, reviewer-usability refusal for `enabled`, and
//! pending-spec approval when the effective state becomes `false`.

use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;

use crate::daemon::handler_formatting::internal_error;
use crate::daemon::handler_specs_helpers::spec_review_enabled;
use crate::daemon::helpers::{data_dir, error_result};
use crate::db::Database;
use crate::domain::graphs::GraphSpecReviewMode;

/// Strict parse of the `spec_review_mode` param. `None` (absent)
/// means leave unchanged; anything else must be exactly `inherit`,
/// `enabled` or `disabled`.
pub(crate) fn parse_spec_review_mode_param(
    raw: Option<&str>,
) -> Result<Option<GraphSpecReviewMode>, CallToolResult> {
    let Some(value) = raw else {
        return Ok(None);
    };
    GraphSpecReviewMode::parse(value).map(Some).ok_or_else(|| {
        error_result(&format!(
            "Invalid spec_review_mode '{value}': must be one of \"inherit\", \"enabled\", \"disabled\"."
        ))
    })
}

/// Refuse `enabled` while the reviewer cannot run: the same platform /
/// registry / roster check `config set spec_review.enabled true` applies,
/// so specs on this graph can never stall in `unreviewed`. The review
/// crew override is validated too — an invalid override fails here,
/// before any review runs with it.
pub(crate) fn refuse_unusable_reviewer_for_enabled_mode(
    db: &Database,
) -> Result<(), CallToolResult> {
    let dir = data_dir().map_err(|error| error_result(&error.to_string()))?;
    crate::daemon::handler_settings::validate_spec_review_write(
        db,
        &dir,
        "spec_review.enabled",
        &toml_edit::Value::from(true),
    )
    .map_err(|error| error_result(&error.to_string()))?;
    let config = crate::domain::canopy_config::CanopyConfig::load(&dir);
    crate::daemon::handler_validate::validate_consumer_crew_override(
        db,
        "spec_review",
        &config.spec_review.crew,
        &config.spec_review.crew_override,
    )
    .map_err(|error| error_result(&error))
}

/// Parse the `spec_review_mode` create/update param and pre-validate it:
/// strict parse plus the reviewer-usability refusal for `enabled`.
/// `None` means leave unchanged (update) or the default (create).
pub(crate) fn parse_and_check_spec_review_mode_param(
    db: &Database,
    raw: Option<&str>,
) -> Result<Option<GraphSpecReviewMode>, CallToolResult> {
    let mode = parse_spec_review_mode_param(raw)?;
    if mode == Some(GraphSpecReviewMode::Enabled) {
        refuse_unusable_reviewer_for_enabled_mode(db)?;
    }
    Ok(mode)
}

/// Persist a parsed `spec_review_mode` change and approve previously queued
/// specs when the graph's effective review state becomes `false`.
pub(crate) fn apply_spec_review_mode_update(
    db: &Database,
    graph_id: &str,
    mode: GraphSpecReviewMode,
) -> Result<(), McpError> {
    db.update_graph_spec_review_mode(graph_id, mode)
        .map_err(internal_error)?;
    let global = spec_review_enabled()?;
    if !mode.resolves_enabled(global) {
        db.approve_pending_spec_reviews_for_graph(graph_id)
            .map_err(internal_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_spec_review_mode_param;
    use crate::domain::graphs::GraphSpecReviewMode;

    #[test]
    fn explicit_blank_and_padded_modes_are_rejected() {
        for raw in ["", " ", " enabled"] {
            let error = parse_spec_review_mode_param(Some(raw)).unwrap_err();
            let text = format!("{error:?}");
            assert!(text.contains("inherit"), "{text}");
            assert!(text.contains("enabled"), "{text}");
            assert!(text.contains("disabled"), "{text}");
        }
        assert_eq!(parse_spec_review_mode_param(None).unwrap(), None);
        assert_eq!(
            parse_spec_review_mode_param(Some("enabled")).unwrap(),
            Some(GraphSpecReviewMode::Enabled)
        );
    }
}
