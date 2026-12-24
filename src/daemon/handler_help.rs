//! The `help` tool: one read-only entry for questions about Canopy. The docs
//! lane answers from the embedded documentation (deterministic, with an
//! optional model synthesis); the experience lane delegates judgment to the
//! advisor. It never operates anything.

use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::handler_advisor::{advise, success_json, AdviseError};
use crate::daemon::handler_validate::validate_non_empty;
use crate::daemon::help_docs::{embedded_sections, select_excerpts, Excerpt};
use crate::daemon::help_model::synthesize;
use crate::daemon::helpers::{data_dir, error_result};
use crate::daemon::params::*;
use crate::daemon::params_extract::Parameters;
use crate::db::Database;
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
    match pick_lane(&params.question, params.lane.as_deref())? {
        Lane::Docs => Ok(docs_answer(cfg, runner, params).await),
        Lane::Experience => experience_answer(db, params),
    }
}

async fn docs_answer(cfg: &CanopyConfig, runner: &MaintenanceRunner, params: &HelpParams) -> Value {
    let terms = docs_terms(&params.question, params.topic.as_deref());
    let excerpts = select_excerpts(&terms, embedded_sections());
    let answer = synthesize(cfg, &params.question, &excerpts, runner).await;
    json!({
        "lane": Lane::Docs.as_str(),
        "answer": answer,
        "model_used": answer.is_some(),
        "excerpts": excerpts.iter().map(excerpt_json).collect::<Vec<Value>>(),
        "sources": excerpts.iter().map(|e| e.source.clone()).collect::<Vec<String>>(),
    })
}

fn excerpt_json(excerpt: &Excerpt) -> Value {
    json!({"source": excerpt.source, "text": excerpt.text})
}

/// Delegates to the advisor and tags its output with the lane. The advisor
/// output itself is unchanged, so `help` and `advisor_ask` agree.
fn experience_answer(db: &Database, params: &HelpParams) -> Result<Value, String> {
    let mut out = advise(db, &params.question, params.project_hash.as_deref())
        .map_err(AdviseError::into_message)?;
    if let Some(map) = out.as_object_mut() {
        map.insert("lane".to_string(), json!(Lane::Experience.as_str()));
    }
    Ok(out)
}

#[cfg(test)]
#[path = "handler_help_tests.rs"]
mod handler_help_tests;
