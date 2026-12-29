//! Tests for the experience lane's relevance rule: shared meaning words,
//! the half-and-two threshold, and the BM25 order of relevant nodes.
use super::*;

const REVIEWER_QUESTION: &str = "Should the reviewer use the same model as the implementer?";

fn node(id: &str, title: &str, body: &str) -> IntelligenceNodeRecord {
    IntelligenceNodeRecord {
        id: id.to_string(),
        kind: "decision".to_string(),
        status: "active".to_string(),
        lifecycle: "active".to_string(),
        title: title.to_string(),
        body: body.to_string(),
        metadata: None,
        project_hash: None,
        session_id: None,
        created_at: 0,
        updated_at: 0,
    }
}

fn ids(nodes: &[IntelligenceNodeRecord]) -> Vec<&str> {
    nodes.iter().map(|n| n.id.as_str()).collect()
}

#[test]
fn a_node_sharing_one_common_word_is_not_relevant() {
    let nodes = vec![node(
        "cli",
        "Command line model",
        "The command-line model parses flags.",
    )];
    let kept = relevant_nodes(nodes, REVIEWER_QUESTION);
    assert!(kept.is_empty(), "{:?}", ids(&kept));
}

#[test]
fn a_question_with_one_meaning_word_has_no_relevant_node() {
    let nodes = vec![node("quota", "Quota", "The quota is capped.")];
    let kept = relevant_nodes(nodes, "Quota?");
    assert!(kept.is_empty(), "{:?}", ids(&kept));
}

#[test]
fn a_node_covering_the_question_is_kept_and_a_stronger_one_comes_first() {
    let nodes = vec![
        node(
            "weak",
            "Notes",
            "The reviewer uses the same model as the implementer.",
        ),
        node(
            "strong",
            "Reviewer model same as implementer",
            "The reviewer uses the same model as the implementer.",
        ),
        node(
            "cli",
            "Command line model",
            "The command-line model parses flags.",
        ),
    ];
    let kept = relevant_nodes(nodes, REVIEWER_QUESTION);
    assert_eq!(ids(&kept), vec!["strong", "weak"]);
}
