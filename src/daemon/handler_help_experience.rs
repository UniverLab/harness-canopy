//! The `help` tool's experience lane: the Intelligence nodes that answer the
//! question, each with its best passage, and the gardener's confirmed
//! proposals. The answer carries no internal prompt. Read-only.

use crate::daemon::handler_advisor::{
    fetch_advisor_evidence, gardener_line, relevant_gardener, ADVISOR_CITED_NODES,
};
use crate::daemon::params::HelpParams;
use crate::db::gardener_state::GardenerProposal;
use crate::db::intelligence::IntelligenceNodeRecord;
use crate::db::Database;
use crate::domain::advisor::{
    cite, is_operation_request, question_is_spanish, question_terms, refusal_text,
    ADVISOR_SCOPE_LAB,
};
use crate::domain::help::experience_terms;
use crate::domain::help_passage::best_passage;
use serde_json::{json, Value};

/// Answers one judgment question for the experience lane. `Ok(None)` when no
/// relevant node or gardener proposal answers it, so the caller falls back to
/// the docs lane. An operation request is refused with the advisor's message
/// before any search.
pub(crate) fn experience_answer(
    db: &Database,
    params: &HelpParams,
) -> Result<Option<Value>, String> {
    let question = params.question.as_str();
    if is_operation_request(question) {
        return Err(refusal_text(question));
    }
    let (nodes, proposals) = fetch_advisor_evidence(db, question, params.project_hash.as_deref())
        .map_err(|e| e.to_string())?;
    let passages = matching_passages(nodes, &experience_terms(question));
    let gardener = relevant_gardener(&proposals, &question_terms(question));
    if passages.is_empty() && gardener.is_empty() {
        return Ok(None);
    }
    Ok(Some(compose(question, &passages, &gardener)))
}

/// The best passage of each relevant node, in rank order, at most
/// `ADVISOR_CITED_NODES`.
fn matching_passages(
    nodes: Vec<IntelligenceNodeRecord>,
    terms: &[String],
) -> Vec<(IntelligenceNodeRecord, String)> {
    nodes
        .into_iter()
        .take(ADVISOR_CITED_NODES)
        .map(|node| {
            let (text, _) = best_passage(&node.body, terms);
            (node, text)
        })
        .collect()
}

fn compose(
    question: &str,
    passages: &[(IntelligenceNodeRecord, String)],
    gardener: &[&GardenerProposal],
) -> Value {
    let spanish = question_is_spanish(question);
    let mut lines: Vec<String> = passages
        .iter()
        .map(|(node, text)| format!("- {} {}: {}", node.title, cite(&node.title, &node.id), text))
        .collect();
    lines.extend(gardener.iter().map(|p| gardener_line(p, spanish)));
    let citations: Vec<Value> = passages
        .iter()
        .map(|(node, _)| json!({"title": node.title, "id": node.id, "kind": node.kind}))
        .collect();
    let gardener_json: Vec<Value> = gardener
        .iter()
        .map(|p| json!({"kind": p.kind, "id": p.id, "rationale": p.rationale}))
        .collect();
    json!({
        "question": question,
        "scope": ADVISOR_SCOPE_LAB,
        "advice": lines.join("\n"),
        "citations": citations,
        "gardener": gardener_json,
    })
}
