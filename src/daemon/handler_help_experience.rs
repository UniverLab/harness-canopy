//! The `help` tool's experience lane: the advisor's evidence, answered with
//! the passage of each node that matches the question. The answer carries
//! no internal prompt. Read-only.

use crate::daemon::handler_advisor::{
    fetch_advisor_evidence, gardener_line, refusal_message, relevant_gardener, ADVISOR_CITED_NODES,
};
use crate::daemon::params::HelpParams;
use crate::db::gardener_state::GardenerProposal;
use crate::db::intelligence::IntelligenceNodeRecord;
use crate::db::Database;
use crate::domain::advisor::{
    cite, is_operation_request, question_terms, ADVISOR_SCOPE_LAB, ADVISOR_SCOPE_OUT,
};
use crate::domain::help::experience_terms;
use crate::domain::help_passage::{best_passage, min_matches};
use serde_json::{json, Value};

/// The one line the answer gives when no node matches the question.
pub(crate) const NO_MATCH_LINE: &str = "Nada en Intelligence coincide con la pregunta.";

/// Answers one judgment question for the experience lane. An operation
/// request is refused with the advisor's message.
pub(crate) fn experience_answer(db: &Database, params: &HelpParams) -> Result<Value, String> {
    let question = params.question.as_str();
    if is_operation_request(question) {
        return Err(refusal_message());
    }
    let (nodes, proposals) = fetch_advisor_evidence(db, question, params.project_hash.as_deref())
        .map_err(|e| e.to_string())?;
    let passages = matching_passages(&nodes, &experience_terms(question));
    let gardener = relevant_gardener(&proposals, &question_terms(question));
    if passages.is_empty() && gardener.is_empty() {
        return Ok(json!({
            "question": question,
            "scope": ADVISOR_SCOPE_OUT,
            "advice": NO_MATCH_LINE,
            "citations": [],
            "gardener": [],
        }));
    }
    Ok(compose(question, &passages, &gardener))
}

/// The best passage of each node that shares enough distinct terms with the
/// question, in search order, at most `ADVISOR_CITED_NODES`.
fn matching_passages<'a>(
    nodes: &'a [IntelligenceNodeRecord],
    terms: &[String],
) -> Vec<(&'a IntelligenceNodeRecord, String)> {
    let needed = min_matches(terms);
    nodes
        .iter()
        .filter_map(|node| {
            let (text, matches) = best_passage(&node.body, terms);
            (matches >= needed).then_some((node, text))
        })
        .take(ADVISOR_CITED_NODES)
        .collect()
}

fn compose(
    question: &str,
    passages: &[(&IntelligenceNodeRecord, String)],
    gardener: &[&GardenerProposal],
) -> Value {
    let mut lines: Vec<String> = passages
        .iter()
        .map(|(node, text)| format!("- {} {}: {}", node.title, cite(&node.title, &node.id), text))
        .collect();
    lines.extend(gardener.iter().map(|p| gardener_line(p)));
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
