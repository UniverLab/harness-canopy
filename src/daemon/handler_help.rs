//! The `help` tool: one read-only entry for questions about Canopy. The docs
//! lane answers from the embedded documentation (deterministic, with an
//! optional model synthesis); the experience lane delegates judgment to the
//! advisor. It never operates anything.

use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::handler_advisor::success_json;
use crate::daemon::handler_help_experience;
use crate::daemon::handler_validate::validate_non_empty;
use crate::daemon::help_docs::{select_passages, Excerpt};
use crate::daemon::help_model::{english_terms, synthesize};
use crate::daemon::help_suggest::{device_count_or_zero, remote_suggestion};
use crate::daemon::helpers::{data_dir, error_result};
use crate::daemon::params::*;
use crate::daemon::params_extract::Parameters;
use crate::db::Database;
use crate::domain::advisor::question_is_spanish;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::help::{docs_terms, pick_lane, Lane};
use crate::domain::prompts::canopy_dir;
use crate::graph_engine::maintenance::MaintenanceRunner;
use crate::graph_engine::maintenance_runner::production_runner;
use axum::http::request::Parts;
use rmcp::model::CallToolResult;
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;
use serde_json::{json, Value};

#[tool_router(router = tool_router_help, vis = "pub(crate)")]
impl TaskTriggerHandler {
    #[tool(
        name = "help",
        description = "Ask how Canopy works (tools, CLI, configuration, concepts) or for judgment (advice, trade-offs, lab experience). Docs questions get excerpts from the embedded documentation with their sources; judgment questions go to the lab advisor with citations. Read-only: never operates anything. Use get_tools for protocol and schema discovery instead."
    )]
    pub(crate) async fn help(
        &self,
        Parameters(params): Parameters<HelpParams>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        self.record_harness_id(parts.as_ref());
        let dir = data_dir().unwrap_or_else(|_| canopy_dir());
        let cfg = CanopyConfig::load(&dir);
        let runner = production_runner(cfg.clone());
        Ok(match answer_help(&self.db, &cfg, &runner, &params).await {
            Ok(out) => success_json(&out),
            Err(e) => error_result(&e),
        })
    }
}

/// Routes one `help` question to its lane and builds the answer JSON.
/// `cfg` and `runner` are injected so tests can drive the model path.
pub(crate) async fn answer_help(
    db: &Database,
    cfg: &CanopyConfig,
    runner: &MaintenanceRunner,
    params: &HelpParams,
) -> Result<Value, String> {
    validate_non_empty(&params.question, "question")?;
    let lane = pick_lane(&params.question, params.lane.as_deref())?;
    let (lane, mut out) = match lane {
        Lane::Docs => (Lane::Docs, docs_answer(db, cfg, runner, params).await),
        Lane::Experience => match experience_answer(db, params)? {
            Some(out) => (Lane::Experience, out),
            None => (Lane::Docs, docs_fallback(db, cfg, runner, params).await),
        },
    };
    let devices = device_count_or_zero(db.list_remote_devices());
    if let Some(tip) = remote_suggestion(&params.question, cfg, devices) {
        attach_suggestion(lane, &mut out, tip);
    }
    Ok(out)
}

/// The docs answer to an experience question that Intelligence does not
/// answer, with a note saying where the passages come from.
async fn docs_fallback(
    db: &Database,
    cfg: &CanopyConfig,
    runner: &MaintenanceRunner,
    params: &HelpParams,
) -> Value {
    let mut out = docs_answer(db, cfg, runner, params).await;
    if let Some(map) = out.as_object_mut() {
        let note = if question_is_spanish(&params.question) {
            FALLBACK_NOTE_ES
        } else {
            FALLBACK_NOTE_EN
        };
        map.insert("note".to_string(), json!(note));
    }
    out
}

/// The note on a docs answer when Intelligence has nothing on the question.
const FALLBACK_NOTE_EN: &str =
    "Intelligence has nothing on this question; the passages come from the documentation.";
const FALLBACK_NOTE_ES: &str =
    "Intelligence no tiene nada sobre esta pregunta; los pasajes vienen de la documentación.";

/// Adds the one tip to an answer: as a `suggestion` field, and at the end of
/// the text the lane answers with (`answer` for docs, `advice` for experience).
fn attach_suggestion(lane: Lane, out: &mut Value, tip: &str) {
    let Some(map) = out.as_object_mut() else {
        return;
    };
    map.insert("suggestion".to_string(), json!(tip));
    let (key, sep) = match lane {
        Lane::Docs => ("answer", "\n\n"),
        Lane::Experience => ("advice", "\n"),
    };
    let text = map.get(key).and_then(Value::as_str).unwrap_or("");
    let joined = match (lane, text.is_empty()) {
        (Lane::Docs, true) => None,
        (Lane::Experience, true) => Some(tip.to_string()),
        (_, false) => Some(format!("{text}{sep}{tip}")),
    };
    if let Some(joined) = joined {
        map.insert(key.to_string(), json!(joined));
    }
}

async fn docs_answer(
    db: &Database,
    cfg: &CanopyConfig,
    runner: &MaintenanceRunner,
    params: &HelpParams,
) -> Value {
    let mut terms = docs_terms(&params.question, params.topic.as_deref());
    for term in english_terms(db, cfg, &params.question, runner).await {
        if !terms.contains(&term) {
            terms.push(term);
        }
    }
    let excerpts = select_passages(&terms);
    if excerpts.is_empty() {
        return json!({
            "lane": Lane::Docs.as_str(),
            "answer": NOT_COVERED,
            "model_used": false,
            "excerpts": [],
            "sources": [],
        });
    }
    let answer = synthesize(db, cfg, &params.question, &excerpts, runner).await;
    json!({
        "lane": Lane::Docs.as_str(),
        "answer": answer,
        "model_used": answer.is_some(),
        "excerpts": excerpts.iter().map(excerpt_json).collect::<Vec<Value>>(),
        "sources": excerpts.iter().map(|e| e.source.clone()).collect::<Vec<String>>(),
    })
}

/// The docs lane's answer when no passage matches the question.
const NOT_COVERED: &str =
    "La documentación no cubre esta pregunta. / The documentation does not cover this question.";

fn excerpt_json(excerpt: &Excerpt) -> Value {
    json!({"source": excerpt.source, "text": excerpt.text})
}

/// Answers from the experience lane and tags the answer with the lane; `None`
/// when no node or proposal answers the question.
fn experience_answer(db: &Database, params: &HelpParams) -> Result<Option<Value>, String> {
    let Some(mut out) = handler_help_experience::experience_answer(db, params)? else {
        return Ok(None);
    };
    if let Some(map) = out.as_object_mut() {
        map.insert("lane".to_string(), json!(Lane::Experience.as_str()));
    }
    Ok(Some(out))
}

#[cfg(test)]
#[path = "handler_help_tests.rs"]
mod handler_help_tests;
