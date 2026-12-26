//! Intelligence maintenance pipeline: plan, adversarial review, dry-run,
//! atomic execution. Every run leaves one row in the run log; a rollback
//! later moves an applied row to `rolled_back`.
//!
//! A rejected plan writes its rejection row and returns before any node or
//! edge changes. The planner and the reviewer run on the internal models
//! configured for their roles; the runner is injected so tests mock both.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::Result;
use chrono::Utc;

use crate::db::intelligence::maintenance::{
    MaintenanceRunRecord, PROJECT_KIND, RUN_APPLIED, RUN_REJECTED_DRY_RUN, RUN_REJECTED_REVIEW,
};
use crate::db::intelligence::telemetry::TelemetryDigest;
use crate::db::intelligence::IntelligenceNodeRecord;
use crate::db::Database;
use crate::domain::canopy_config::{
    CanopyConfig, ROLE_ADVERSARIAL_REVIEWER, ROLE_INTELLIGENCE_PRUNER,
};
use crate::domain::maintenance_plan::{
    op_rationale, parse_plan, CompactReplacement, MaintenanceOp, MaintenancePlan,
};
use crate::graph_engine::maintenance_review::read_review;
use crate::graph_engine::maintenance_runner::production_runner;

pub const PLANNER_PROMPT: &str = r#"You are the intelligence pruner for a knowledge base.

Below are the project's active nodes. Propose a maintenance plan. You may
compact several session summaries into one new fact or pattern, supersede an
old node by a replacement, archive a node, or add a missing relation. Never
delete. Give every operation a rationale.

The telemetry block is read-only evidence of how the nodes were read over the
last 30 days. Propose an add_relation for a co-accessed pair that has no
direct edge, and an archive for a dead node nobody has read in that window. Archive a node as dead only when the Dead nodes list below names it.

Return exactly one JSON object and nothing else:
{"operations":[{"op":"compact","source_ids":["..."],"replacement":{"kind":"fact"|"pattern","title":"...","body":"..."},"rationale":"..."},{"op":"supersede","old_id":"...","new_id":"...","rationale":"..."},{"op":"archive","id":"...","rationale":"..."},{"op":"add_relation","from_id":"...","to_id":"...","relation":"supersedes"|"contradicts"|"evidence_for"|"depends_on"|"extends"|"part_of","rationale":"..."}]}
"#;

pub const REVIEWER_PROMPT: &str = r#"You are the adversarial reviewer for an intelligence maintenance plan.

Below are the plan and the bodies of the nodes it refers to. Challenge every
operation: name any that destroys information a reader would keep, any merge
of nodes that differ in meaning, and any missing safeguard. Approve only a
plan you cannot fault.

Return exactly one JSON object and nothing else:
{"verdict":"approved"|"rejected","findings":[{"severity":"high"|"medium"|"low","text":"..."}]}
"#;

/// Runs one prompt on a platform and model: `(platform, model, prompt)`.
pub type MaintenanceRunner = Arc<
    dyn Fn(String, String, String) -> Pin<Box<dyn Future<Output = Result<String>> + Send>>
        + Send
        + Sync,
>;

/// What one run ended as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceOutcome {
    pub run_id: String,
    pub status: String,
}

/// Volume trigger: a run is due when active session summaries or active
/// nodes reach the threshold. A threshold of zero counts as one.
pub fn should_maintain(active_sessions: u64, active_nodes: u64, threshold: u32) -> bool {
    let limit = u64::from(threshold.max(1));
    active_sessions >= limit || active_nodes >= limit
}

/// Run the whole pipeline for one project and record the outcome.
pub async fn run_maintenance(
    db: &Database,
    cfg: &CanopyConfig,
    runner: &MaintenanceRunner,
    project_hash: &str,
    reason: &str,
) -> Result<MaintenanceOutcome> {
    let planner = cfg.resolve_internal_model(ROLE_INTELLIGENCE_PRUNER);
    let reviewer = cfg.resolve_internal_model(ROLE_ADVERSARIAL_REVIEWER);
    let nodes = project_nodes(db, project_hash)?;
    let digest = planning_digest(db, project_hash);
    let planner_out = runner(
        planner.harness.clone(),
        planner.model.clone(),
        build_planner_prompt(&nodes, &digest),
    )
    .await?;
    let run = new_run(project_hash, reason, &planner_out);
    let plan = match parse_plan(&planner_out) {
        Ok(plan) => plan,
        Err(e) => return reject(db, run, RUN_REJECTED_DRY_RUN, "", &e.to_string()),
    };
    let review_out = runner(
        reviewer.harness.clone(),
        reviewer.model.clone(),
        build_reviewer_prompt(&plan, &nodes),
    )
    .await?;
    let verdict = read_review(&review_out);
    if !verdict.approved {
        return reject(
            db,
            run,
            RUN_REJECTED_REVIEW,
            &verdict.verdict,
            &verdict.notes,
        );
    }
    execute_approved(db, run, &plan, &verdict.verdict)
}

/// Dry-run then execute an approved plan. A failure at either step writes a
/// `rejected_dry_run` row; the execute transaction rolls back on error.
fn execute_approved(
    db: &Database,
    run: MaintenanceRunRecord,
    plan: &MaintenancePlan,
    verdict: &str,
) -> Result<MaintenanceOutcome> {
    let run = MaintenanceRunRecord {
        plan_json: serde_json::to_string(plan)?,
        verdict: verdict.to_string(),
        ..run
    };
    if let Err(e) = db.maintenance_dry_run(&run.project_hash, plan) {
        return reject(db, run, RUN_REJECTED_DRY_RUN, verdict, &e.to_string());
    }
    if let Err(e) = db.maintenance_execute(&run, plan) {
        let notes = format!("execution rolled back: {e}");
        return reject(db, run, RUN_REJECTED_DRY_RUN, verdict, &notes);
    }
    refresh_snapshot_after_run(db, &run.project_hash);
    Ok(MaintenanceOutcome {
        run_id: run.id,
        status: RUN_APPLIED.to_string(),
    })
}

/// Record a rejection with no graph mutation and return its outcome.
fn reject(
    db: &Database,
    run: MaintenanceRunRecord,
    status: &str,
    verdict: &str,
    notes: &str,
) -> Result<MaintenanceOutcome> {
    let run = MaintenanceRunRecord {
        status: status.to_string(),
        verdict: verdict.to_string(),
        review_notes: notes.to_string(),
        ..run
    };
    db.record_maintenance_run(&run)?;
    Ok(MaintenanceOutcome {
        run_id: run.id,
        status: run.status,
    })
}

fn new_run(project_hash: &str, reason: &str, planner_out: &str) -> MaintenanceRunRecord {
    MaintenanceRunRecord {
        id: uuid::Uuid::new_v4().to_string(),
        project_hash: project_hash.to_string(),
        trigger_reason: reason.to_string(),
        status: String::new(),
        plan_json: planner_out.to_string(),
        verdict: String::new(),
        review_notes: String::new(),
        diff_json: "[]".to_string(),
        pre_image_json: "[]".to_string(),
        created_at: Utc::now().timestamp(),
        rolled_back_at: None,
    }
}

/// Read-only: the project's active nodes, newest first.
fn project_nodes(db: &Database, project_hash: &str) -> Result<Vec<IntelligenceNodeRecord>> {
    db.list_project_active_nodes(project_hash)
}

fn build_planner_prompt(nodes: &[IntelligenceNodeRecord], digest: &TelemetryDigest) -> String {
    let mut prompt = format!("{PLANNER_PROMPT}\nActive nodes:\n");
    for node in nodes.iter().filter(|n| n.kind != PROJECT_KIND) {
        prompt.push_str(&format!(
            "- {} [{}] {}: {}\n",
            node.id, node.kind, node.title, node.body
        ));
    }
    prompt.push_str(&telemetry_block(digest));
    prompt
}

/// Read-only telemetry for the planner. A failed read is logged and the plan
/// is made without it, so telemetry can never block maintenance.
fn planning_digest(db: &Database, project_hash: &str) -> TelemetryDigest {
    db.telemetry_digest(project_hash, Utc::now().timestamp())
        .unwrap_or_else(|e| {
            tracing::warn!("maintenance telemetry digest: {e:#}");
            TelemetryDigest {
                project_hash: project_hash.to_string(),
                ..TelemetryDigest::default()
            }
        })
}

/// Pins the new ordering after an applied run. The run is already committed,
/// so a failed refresh is logged and the previous snapshot stays in place.
fn refresh_snapshot_after_run(db: &Database, project_hash: &str) {
    if let Err(e) = db.refresh_light_snapshot(project_hash, Utc::now().timestamp()) {
        tracing::warn!("light snapshot refresh after maintenance: {e:#}");
    }
}

/// Printed in place of the dead-node ids while telemetry is too short.
const NO_DEAD_EVIDENCE_LINE: &str =
    "No dead-node evidence yet: telemetry covers less than 30 days.";

pub(super) fn telemetry_block(digest: &TelemetryDigest) -> String {
    let mut block = String::from("Telemetry (read-only, last 30 days):\n");
    block.push_str("Most queried nodes:\n");
    for hit in &digest.top_queried {
        block.push_str(&format!("- {} hits={}\n", hit.node_id, hit.hits));
    }
    block.push_str("Co-accessed without a direct edge:\n");
    for pair in &digest.co_access {
        block.push_str(&format!(
            "- {} + {} queries={}\n",
            pair.first, pair.second, pair.queries
        ));
    }
    block.push_str("Dead nodes (no hit in 30 days):\n");
    if !digest.window_complete {
        block.push_str(NO_DEAD_EVIDENCE_LINE);
        block.push('\n');
    }
    for id in &digest.dead_nodes {
        block.push_str(&format!("- {id}\n"));
    }
    block
}

/// The reviewer's prompt: the instructions, the plan, then only the nodes the
/// plan names, each shown under the operation that names it.
fn build_reviewer_prompt(plan: &MaintenancePlan, nodes: &[IntelligenceNodeRecord]) -> String {
    let mut prompt = format!(
        "{REVIEWER_PROMPT}\nPlan:\n{}\nOperations:\n",
        serde_json::to_string(plan).unwrap_or_default()
    );
    prompt.push_str(&named_node_blocks(plan, nodes));
    prompt
}

/// One group per operation in plan order: its header, then a block for each
/// node it names. A compact also shows the proposed replacement it creates.
fn named_node_blocks(plan: &MaintenancePlan, nodes: &[IntelligenceNodeRecord]) -> String {
    let mut out = String::new();
    for (i, op) in plan.operations.iter().enumerate() {
        out.push_str(&format!(
            "Operation {} ({}): {}\n",
            i + 1,
            op_tag(op),
            op_rationale(op)
        ));
        for id in named_ids(op) {
            out.push_str(&node_block(id, nodes));
        }
        if let MaintenanceOp::Compact { replacement, .. } = op {
            out.push_str(&proposed_block(replacement));
        }
    }
    out
}

fn op_tag(op: &MaintenanceOp) -> &'static str {
    match op {
        MaintenanceOp::Compact { .. } => "compact",
        MaintenanceOp::Supersede { .. } => "supersede",
        MaintenanceOp::Archive { .. } => "archive",
        MaintenanceOp::AddRelation { .. } => "add_relation",
    }
}

/// The node ids an operation names, in the order it names them.
fn named_ids(op: &MaintenanceOp) -> Vec<&str> {
    match op {
        MaintenanceOp::Compact { source_ids, .. } => {
            source_ids.iter().map(String::as_str).collect()
        }
        MaintenanceOp::Supersede { old_id, new_id, .. } => vec![old_id.as_str(), new_id.as_str()],
        MaintenanceOp::Archive { id, .. } => vec![id.as_str()],
        MaintenanceOp::AddRelation { from_id, to_id, .. } => vec![from_id.as_str(), to_id.as_str()],
    }
}

/// A named node's block, or a line saying the id is not in this project.
fn node_block(id: &str, nodes: &[IntelligenceNodeRecord]) -> String {
    match nodes.iter().find(|node| node.id == id) {
        Some(node) if node.kind == PROJECT_KIND => {
            format!("  Node {} [project]: body not shown\n", node.id)
        }
        Some(node) => format!(
            "  Node {} [{}] {}\n  Body: {}\n",
            node.id,
            node.kind,
            node.title,
            body_text(&node.body)
        ),
        None => format!("  Node {id}: not found in this project\n"),
    }
}

fn proposed_block(replacement: &CompactReplacement) -> String {
    format!(
        "  Proposed new node [{}] {}\n  Body: {}\n",
        replacement.kind,
        replacement.title,
        body_text(&replacement.body)
    )
}

/// The body as stored, or `(empty)` when it has no visible text.
fn body_text(body: &str) -> &str {
    if body.trim().is_empty() {
        "(empty)"
    } else {
        body
    }
}

/// Run every project whose volume crosses the threshold. Projects below it
/// are skipped without any model call.
pub async fn run_due_maintenance(
    db: &Database,
    cfg: &CanopyConfig,
    runner: &MaintenanceRunner,
) -> Result<Vec<MaintenanceOutcome>> {
    if !cfg.maintenance.enabled {
        return Ok(Vec::new());
    }
    let mut outcomes = Vec::new();
    for project in db.maintenance_projects()? {
        let (sessions, nodes) = db.maintenance_volume(&project)?;
        if !should_maintain(sessions, nodes, cfg.maintenance.volume_threshold) {
            continue;
        }
        let reason = format!("volume: {sessions} session summaries, {nodes} active nodes");
        outcomes.push(run_maintenance(db, cfg, runner, &project, &reason).await?);
    }
    Ok(outcomes)
}

static MAINTENANCE_STARTED: std::sync::OnceLock<()> = std::sync::OnceLock::new();

/// Start the background trigger: wakes on every Intelligence write, like the
/// gardener, and at least once a day.
pub fn start_maintenance_worker(db: Arc<Database>) {
    if MAINTENANCE_STARTED.set(()).is_err() {
        return;
    }
    let notify = crate::db::gardener_state::gardener_touch_notify();
    crate::daemon::db_runtime::handle().spawn(async move {
        loop {
            let dir = crate::daemon::helpers::data_dir()
                .unwrap_or_else(|_| crate::domain::prompts::canopy_dir());
            let cfg = CanopyConfig::load(&dir);
            let runner = production_runner(cfg.clone());
            if let Err(e) = run_due_maintenance(&db, &cfg, &runner).await {
                tracing::warn!("maintenance worker: {e:#}");
            }
            tokio::select! {
                () = notify.notified() => {},
                () = tokio::time::sleep(std::time::Duration::from_secs(86_400)) => {},
            }
        }
    });
}
