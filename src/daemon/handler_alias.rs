//! Deprecated-alias support for the consolidated MCP surface.
//!
//! Each tool merged into a consolidated tool (`session`, `shelf`, `help`,
//! `graph_control`) keeps its old name for one version as a hidden alias:
//! same parameters, same behaviour, plus a deprecation notice that names the
//! new tool and action. The notice is appended as an extra text block so the
//! original result block keeps its exact shape.

use rmcp::model::{CallToolResult, ContentBlock};

/// Append the deprecation notice for `old_tool` to an alias's result.
/// `replacement` names the new tool and action, e.g.
/// ``"`session` with action `list`"``.
pub(crate) fn with_deprecation(
    mut result: CallToolResult,
    old_tool: &str,
    replacement: &str,
) -> CallToolResult {
    result.content.push(ContentBlock::text(format!(
        "DEPRECATED: `{old_tool}` is deprecated and will be removed in the next version. Call {replacement} instead."
    )));
    result
}
