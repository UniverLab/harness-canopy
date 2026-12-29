//! Consejero A2A del lab (`advisor_ask`): consejo con citas desde la
//! experiencia registrada, sin operaciones.
//!
//! Solo lectura: busca en Intelligence y lista propuestas confirmadas del
//! jardinero. Nunca escribe specs, nunca corre grafos, nunca toca repos.

use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::handler_alias::with_deprecation;
use crate::daemon::handler_validate::validate_non_empty;
use crate::daemon::helpers::error_result;
use crate::daemon::params::*;
use crate::daemon::params_extract::Parameters;
use crate::db::gardener_state::GardenerProposal;
use crate::db::intelligence::IntelligenceNodeRecord;
use crate::db::Database;
use crate::domain::advisor::{
    cite, is_operation_request, proposal_applies, question_terms, refusal_text,
    render_out_of_scope, ADVISOR_SCOPE_LAB, ADVISOR_SCOPE_OUT, ADVISOR_SYSTEM,
};
use crate::domain::help_relevance::relevant_nodes;
use axum::http::request::Parts;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;

const ADVISOR_SEARCH_LIMIT: usize = 10;
const ADVISOR_PROPOSAL_LIMIT: i64 = 20;
pub(crate) const ADVISOR_CITED_NODES: usize = 5;
const ADVISOR_EXCERPT_CHARS: usize = 300;

#[tool_router(router = tool_router_advisor, vis = "pub(crate)")]
impl TaskTriggerHandler {
    #[tool(
        name = "advisor_ask",
        description = "Deprecated alias: use `help` with lane `experience` instead. Ask the lab advisor for judgment counsel grounded in recorded Intelligence experience, with citations. Read-only: never writes specs, runs graphs, or touches repos."
    )]
    pub(crate) async fn advisor_ask(
        &self,
        Parameters(params): Parameters<AdvisorAskParams>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let result = self.advisor_ask_impl(params, parts).await?;
        Ok(with_deprecation(
            result,
            "advisor_ask",
            "`help` with lane `experience`",
        ))
    }

    /// The advisor's own body; the `advisor_ask` alias keeps its error
    /// mapping, so it does not route through `help`.
    pub(crate) async fn advisor_ask_impl(
        &self,
        params: AdvisorAskParams,
        parts: Option<Parts>,
    ) -> Result<CallToolResult, McpError> {
        self.record_harness_id(parts.as_ref());
        if let Err(e) = validate_non_empty(&params.question, "question") {
            return Ok(error_result(&e));
        }
        match advise(&self.db, &params.question, params.project_hash.as_deref()) {
            Ok(out) => Ok(success_json(&out)),
            Err(AdviseError::Refused(msg)) => Ok(error_result(&msg)),
            Err(AdviseError::Internal(msg)) => Err(McpError::internal_error(msg, None)),
        }
    }
}

/// Why `advise` returned no counsel: a refused operation request (a tool
/// error for the caller) or a failed evidence read (an internal error).
#[derive(Debug)]
pub(crate) enum AdviseError {
    Refused(String),
    Internal(String),
}

/// The advisor's counsel for one question, as the `advisor_ask` JSON. Shared
/// with the `help` tool's experience lane so both answer identically.
pub(crate) fn advise(
    db: &Database,
    question: &str,
    project_hash: Option<&str>,
) -> Result<serde_json::Value, AdviseError> {
    if is_operation_request(question) {
        return Err(AdviseError::Refused(refusal_text(question)));
    }
    let (nodes, proposals) = fetch_advisor_evidence(db, question, project_hash)
        .map_err(|e| AdviseError::Internal(e.to_string()))?;
    let terms = question_terms(question);
    let gardener = relevant_gardener(&proposals, &terms);

    if nodes.is_empty() && gardener.is_empty() {
        return Ok(serde_json::json!({
            "question": question,
            "scope": ADVISOR_SCOPE_OUT,
            "system": ADVISOR_SYSTEM,
            "advice": render_out_of_scope(question),
            "citations": [],
            "gardener": [],
        }));
    }
    Ok(compose_advice(question, &nodes, &gardener))
}

/// Inteligencia que respalda la pregunta: nodos que la búsqueda encuentra
/// más las propuestas recientes del jardinero (solo lectura).
pub(crate) fn fetch_advisor_evidence(
    db: &Database,
    question: &str,
    project_hash: Option<&str>,
) -> anyhow::Result<(Vec<IntelligenceNodeRecord>, Vec<GardenerProposal>)> {
    let found = match project_hash {
        Some(hash) => {
            db.search_intelligence_nodes_scoped(
                question,
                None,
                ADVISOR_SEARCH_LIMIT,
                &[hash.to_string()],
            )?
            .results
        }
        None => {
            db.search_intelligence_nodes(question, None, ADVISOR_SEARCH_LIMIT)?
                .results
        }
    };
    let nodes = relevant_nodes(found, question);
    let proposals = db.list_recent_proposals(ADVISOR_PROPOSAL_LIMIT)?;
    Ok((nodes, proposals))
}

/// Propuestas confirmadas de poda o fusión que respaldan la pregunta.
/// El jardinero registra las podas como `duplicate` (nodos que comparten
/// título y cuerpo) y las fusiones como `merge`; `prune` se acepta por
/// compatibilidad con propuestas sembradas a mano.
pub(crate) fn relevant_gardener<'a>(
    proposals: &'a [GardenerProposal],
    terms: &[String],
) -> Vec<&'a GardenerProposal> {
    proposals
        .iter()
        .filter(|p| {
            p.confirmed && (p.kind == "prune" || p.kind == "duplicate" || p.kind == "merge")
        })
        .filter(|p| proposal_applies(&p.rationale, &p.node_ids, terms))
        .collect()
}

fn excerpt(body: &str) -> String {
    let kept: String = body.chars().take(ADVISOR_EXCERPT_CHARS).collect();
    if body.chars().count() > ADVISOR_EXCERPT_CHARS {
        format!("{kept}…")
    } else {
        kept
    }
}

/// One line of the advice for a confirmed gardener proposal, in Spanish or
/// English.
pub(crate) fn gardener_line(proposal: &GardenerProposal, spanish: bool) -> String {
    let merged = proposal.kind == "merge";
    if spanish {
        let action = if merged { "fusionó" } else { "podó" };
        format!(
            "- El jardinero {} (propuesta #{} confirmada): {}",
            action, proposal.id, proposal.rationale
        )
    } else {
        let action = if merged { "merged" } else { "pruned" };
        format!(
            "- The gardener {} (confirmed proposal #{}): {}",
            action, proposal.id, proposal.rationale
        )
    }
}

/// Consejo con citas `[titulo:id]` y sección del jardinero cuando aplica.
fn compose_advice(
    question: &str,
    nodes: &[IntelligenceNodeRecord],
    gardener: &[&GardenerProposal],
) -> serde_json::Value {
    let mut lines = Vec::new();
    for node in nodes.iter().take(ADVISOR_CITED_NODES) {
        lines.push(format!(
            "- {} {}: {}",
            node.title,
            cite(&node.title, &node.id),
            excerpt(&node.body)
        ));
    }
    lines.extend(
        gardener
            .iter()
            .map(|proposal| gardener_line(proposal, true)),
    );
    let citations: Vec<serde_json::Value> = nodes
        .iter()
        .take(ADVISOR_CITED_NODES)
        .map(|node| serde_json::json!({"title": node.title, "id": node.id, "kind": node.kind}))
        .collect();
    let gardener_json: Vec<serde_json::Value> = gardener
        .iter()
        .map(|p| serde_json::json!({"kind": p.kind, "id": p.id, "rationale": p.rationale}))
        .collect();
    serde_json::json!({
        "question": question,
        "scope": ADVISOR_SCOPE_LAB,
        "system": ADVISOR_SYSTEM,
        "advice": lines.join("\n"),
        "citations": citations,
        "gardener": gardener_json,
    })
}

pub(crate) fn success_json(value: &serde_json::Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(
        serde_json::to_string_pretty(value).unwrap_or_default(),
    )])
}

#[cfg(test)]
#[path = "handler_advisor_tests.rs"]
mod handler_advisor_tests;
