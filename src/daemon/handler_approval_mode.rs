//! Per-graph `approval_mode` parsing, split out so `handler_graphs` and
//! `handler_graph_updates` stay within the file-size gate.

use rmcp::model::CallToolResult;

use crate::daemon::helpers::error_result;
use crate::domain::approval_mode::ApprovalMode;

/// Strict parse of the `approval_mode` create/update param. `None`
/// (absent) means leave unchanged on update and the default (`gate`) on
/// create; anything other than `gate` or `queue` is refused.
pub(crate) fn parse_approval_mode_param(
    raw: Option<&str>,
) -> Result<Option<ApprovalMode>, CallToolResult> {
    let Some(value) = raw else {
        return Ok(None);
    };
    ApprovalMode::parse(value)
        .map(Some)
        .ok_or_else(|| error_result("approval_mode must be 'gate' or 'queue'."))
}

#[cfg(test)]
mod tests {
    use super::parse_approval_mode_param;
    use crate::domain::approval_mode::ApprovalMode;

    #[test]
    fn absent_means_unchanged_and_known_values_parse() {
        assert_eq!(parse_approval_mode_param(None).ok(), Some(None));
        assert_eq!(
            parse_approval_mode_param(Some("queue")).ok(),
            Some(Some(ApprovalMode::Queue))
        );
        assert_eq!(
            parse_approval_mode_param(Some("gate")).ok(),
            Some(Some(ApprovalMode::Gate))
        );
    }

    #[test]
    fn unknown_value_is_refused_with_the_documented_message() {
        let refusal = parse_approval_mode_param(Some("Queue")).expect_err("refused");
        let text = format!("{refusal:?}");
        assert!(
            text.contains("approval_mode must be 'gate' or 'queue'."),
            "refusal names the allowed values: {text}"
        );
    }
}
