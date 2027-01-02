//! `canopy approval` verbs: each builds the matching `approval` tool call.
use super::*;

#[test]
fn list_defaults_to_the_tool_default_status_and_passes_the_graph() {
    assert_eq!(
        list_arguments(None, None),
        serde_json::json!({"action": "list"})
    );
    assert_eq!(
        list_arguments(Some("Alpha"), None),
        serde_json::json!({"action": "list", "graph_id": "Alpha"})
    );
}

#[test]
fn list_all_asks_for_each_status_explicitly() {
    assert_eq!(
        list_arguments(Some("g1"), Some("approved")),
        serde_json::json!({"action": "list", "graph_id": "g1", "status": "approved"})
    );
    assert_eq!(ALL_STATUSES, ["pending", "approved", "rejected"]);
}

#[test]
fn show_passes_the_id_unchanged() {
    assert_eq!(
        show_arguments("abc123"),
        serde_json::json!({"action": "get", "approval_id": "abc123"})
    );
}

#[test]
fn approve_and_reject_carry_the_comment_only_when_given() {
    assert_eq!(
        decide_arguments("approve", "abc", None),
        serde_json::json!({"action": "approve", "approval_id": "abc"})
    );
    assert_eq!(
        decide_arguments("reject", "abc", Some("needs work")),
        serde_json::json!({"action": "reject", "approval_id": "abc", "comment": "needs work"})
    );
}

#[test]
fn merged_listing_reads_each_response_and_rejects_other_text() {
    let items = approvals_from(r#"{"approvals":[{"approval_id":"x"}]}"#).unwrap();
    assert_eq!(items.len(), 1);
    assert!(approvals_from("not json").is_err());
    assert!(approvals_from(r#"{"error":"nope"}"#).is_err());
}
