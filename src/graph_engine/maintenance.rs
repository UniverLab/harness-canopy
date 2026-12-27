//! Intelligence maintenance pipeline: plan, adversarial review, dry-run,
//! atomic execution. The project's active nodes are planned in batches, each
//! batch in its own prompts (see `maintenance_batches`). Every batch writes
//! one row in the run log; a rollback later moves an applied row to
//! `rolled_back`.
//!
//! A rejected plan writes its rejection row and changes no node or edge. The
//! planner and the reviewer run on the internal models configured for their
//! roles; the runner is injected so tests mock both.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use chrono::Utc;

use crate::db::intelligence::maintenance::{
    MaintenanceRunRecord, PROJECT_KIND, RUN_PROPOSED, RUN_REJECTED_DRY_RUN, RUN_REJECTED_REVIEW,
};
use crate::db::intelligence::telemetry::TelemetryDigest;
use crate::db::intelligence::IntelligenceNodeRecord;
use crate::db::Database;
use crate::domain::canopy_config::{CanopyConfig, Resolved, CAP_GARDENER, CAP_GARDENER_REVIEW};
use crate::domain::crews::CrewOverride;
use crate::domain::maintenance_plan::{
    op_rationale, parse_plan, CompactReplacement, MaintenanceOp, MaintenancePlan,
};
use crate::graph_engine::maintenance_batches::{
    check_clipped, clipped_ids, drop_cross_batch_ops, fit_reviewer, node_line, plan_batches,
    render_planner_prompt, FittedReview,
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

A node whose body ends with …[clipped] was shown cut; for it propose only archive, add_relation, or supersede with it as new_id, each with a rationale, and never use it in compact or as old_id of supersede.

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

/// What one batch's run ended as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceOutcome {
    pub run_id: String,
    pub status: String,
}

/// A project with at least one changed node runs anyway once this many
/// seconds (seven days) passed since its last run.
pub const MAINTENANCE_WEEKLY_FLOOR_SECS: i64 = 604_800;

/// Trigger: a run is due when at least `threshold` nodes of the project
/// changed since its last run (a threshold of zero counts as one), or when
/// one node changed and seven days passed since a run. `last_run_at == 0`
/// means the project never ran: only the volume counts then.
pub fn should_maintain(changed: u64, threshold: u32, now_secs: i64, last_run_at: i64) -> bool {
    let limit = u64::from(threshold.max(1));
    if changed >= limit {
        return true;
    }
    changed >= 1 && last_run_at != 0 && now_secs - last_run_at >= MAINTENANCE_WEEKLY_FLOOR_SECS
}

/// The model one maintenance capability runs on: a crew when set (its member
/// is picked per call), else the harness and model.
struct ModelTarget {
    harness: String,
    model: String,
    crew: String,
    crew_override: CrewOverride,
}

impl From<&Resolved> for ModelTarget {
    fn from(resolved: &Resolved) -> Self {
        Self {
            harness: resolved.harness.clone(),
            model: resolved.model.clone(),
            crew: resolved.crew.clone(),
            crew_override: resolved.crew_override.clone(),
        }
    }
}

/// What every batch of one run shares. The nodes and the telemetry are read
/// once, at the start, so no batch sees what an earlier batch recorded.
struct RunCtx<'a> {
    db: &'a Database,
    runner: &'a MaintenanceRunner,
    planner: ModelTarget,
    reviewer: ModelTarget,
    project_hash: &'a str,
    reason: &'a str,
    nodes: &'a [IntelligenceNodeRecord],
    project_ids: HashSet<&'a str>,
    digest: &'a TelemetryDigest,
}

/// Run the pipeline for one project, one batch at a time, and record every
/// batch. Empty for a project with no active node. The project's trigger
/// state is recorded once the run ends, whatever its outcome; the node
/// watermark is read before the first model call, so a node written during
/// the run counts as changed for the next one.
pub async fn run_maintenance(
    db: &Database,
    cfg: &CanopyConfig,
    runner: &MaintenanceRunner,
    project_hash: &str,
    reason: &str,
) -> Result<Vec<MaintenanceOutcome>> {
    let seen = db.project_max_touched(project_hash)?;
    let result = run_project_batches(db, cfg, runner, project_hash, reason).await;
    let recorded = db.set_maintenance_state(project_hash, Utc::now().timestamp(), seen);
    let outcomes = result?;
    recorded?;
    Ok(outcomes)
}

async fn run_project_batches(
    db: &Database,
    cfg: &CanopyConfig,
    runner: &MaintenanceRunner,
    project_hash: &str,
    reason: &str,
) -> Result<Vec<MaintenanceOutcome>> {
    let nodes = project_nodes(db, project_hash)?;
    let digest = planning_digest(db, project_hash);
    let batches = plan_batches(&nodes, &digest);
    if batches.is_empty() {
        return Ok(Vec::new());
    }
    let planner = cfg.resolve_internal_model(CAP_GARDENER);
    let reviewer = cfg.resolve_internal_model(CAP_GARDENER_REVIEW);
    let ctx = RunCtx {
        db,
        runner,
        planner: ModelTarget::from(&planner),
        reviewer: ModelTarget::from(&reviewer),
        project_hash,
        reason,
        nodes: &nodes,
        project_ids: nodes
            .iter()
            .filter(|node| node.kind != PROJECT_KIND)
            .map(|node| node.id.as_str())
            .collect(),
        digest: &digest,
    };
    let mut outcomes = Vec::with_capacity(batches.len());
    for batch in &batches {
        outcomes.push(run_batch(&ctx, batch).await?);
    }
    Ok(outcomes)
}

/// One batch of the pipeline: planner, parse, drop, dry run, clipped check,
/// reviewer, then execution of an approved plan. Every outcome except a
/// database error is recorded as this batch's run row.
async fn run_batch(
    ctx: &RunCtx<'_>,
    batch: &[IntelligenceNodeRecord],
) -> Result<MaintenanceOutcome> {
    let db = ctx.db;
    let prompt = render_planner_prompt(batch, ctx.digest);
    let planner_out = match call_model(ctx.db, ctx.runner, &ctx.planner, prompt).await {
        Ok(out) => out,
        Err(e) => {
            let run = new_run(ctx.project_hash, ctx.reason, "");
            let notes = format!("planner failed: {e}");
            return reject(db, run, RUN_REJECTED_DRY_RUN, "", &notes);
        }
    };
    let run = new_run(ctx.project_hash, ctx.reason, &planner_out);
    let plan = match parse_plan(&planner_out) {
        Ok(plan) => plan,
        Err(_) if is_empty_plan(&planner_out) => {
            return reject(
                db,
                run,
                RUN_REJECTED_DRY_RUN,
                "",
                "no operation left to review",
            );
        }
        Err(e) => return reject(db, run, RUN_REJECTED_DRY_RUN, "", &e.to_string()),
    };
    let batch_ids: HashSet<&str> = batch.iter().map(|node| node.id.as_str()).collect();
    let (plan, mut notes) = drop_cross_batch_ops(&plan, &batch_ids, &ctx.project_ids);
    if plan.operations.is_empty() {
        let text = notes_with(&notes, "no operation left to review");
        return reject(db, run, RUN_REJECTED_DRY_RUN, "", &text);
    }
    if let Err(e) = db.maintenance_dry_run(ctx.project_hash, &plan) {
        return reject(
            db,
            run,
            RUN_REJECTED_DRY_RUN,
            "",
            &notes_with(&notes, &e.to_string()),
        );
    }
    if let Err(e) = check_clipped(&plan, &clipped_ids(batch)) {
        return reject(
            db,
            run,
            RUN_REJECTED_DRY_RUN,
            "",
            &notes_with(&notes, &e.to_string()),
        );
    }
    let Some(fitted) = fit_reviewer(&plan, ctx.nodes) else {
        let text = notes_with(&notes, "operation too large to review");
        return reject(db, run, RUN_REJECTED_DRY_RUN, "", &text);
    };
    let FittedReview {
        plan,
        notes: fit_notes,
        prompt,
    } = fitted;
    notes.extend(fit_notes);
    let review_out = match call_model(ctx.db, ctx.runner, &ctx.reviewer, prompt).await {
        Ok(out) => out,
        Err(e) => {
            let text = notes_with(&notes, &format!("reviewer failed: {e}"));
            return reject(db, run, RUN_REJECTED_DRY_RUN, "", &text);
        }
    };
    let verdict = read_review(&review_out);
    if !verdict.approved {
        let text = notes_with(&notes, &verdict.notes);
        return reject(db, run, RUN_REJECTED_REVIEW, &verdict.verdict, &text);
    }
    let kept = join_notes(notes.iter().map(String::as_str));
    execute_approved(db, run, &plan, &verdict.verdict, &kept)
}

/// Run one model call. A crew target picks its first available member, the
/// same way the gardener does; a harness target runs as configured.
async fn call_model(
    db: &Database,
    runner: &MaintenanceRunner,
    target: &ModelTarget,
    prompt: String,
) -> Result<String> {
    let crew = target.crew.trim();
    if crew.is_empty() {
        return runner(target.harness.clone(), target.model.clone(), prompt).await;
    }
    let Some((platform, model, _)) = db.resolve_crew_pair(crew, None, &target.crew_override)?
    else {
        return Err(anyhow!("maintenance crew '{crew}' has no available member"));
    };
    runner(platform, model.unwrap_or_default(), prompt).await
}

/// Dry-run an approved plan and record it as `proposed`. Nothing is applied
/// here: the operator confirms the proposal, and the confirmation applies it.
fn execute_approved(
    db: &Database,
    run: MaintenanceRunRecord,
    plan: &MaintenancePlan,
    verdict: &str,
    notes: &str,
) -> Result<MaintenanceOutcome> {
    let run = MaintenanceRunRecord {
        plan_json: serde_json::to_string(plan)?,
        verdict: verdict.to_string(),
        review_notes: notes.to_string(),
        ..run
    };
    if let Err(e) = db.maintenance_dry_run(&run.project_hash, plan) {
        let failure = e.to_string();
        let text = join_notes([run.review_notes.as_str(), failure.as_str()]);
        return reject(db, run, RUN_REJECTED_DRY_RUN, verdict, &text);
    }
    let proposed = MaintenanceRunRecord {
        status: RUN_PROPOSED.to_string(),
        ..run
    };
    db.record_maintenance_run(&proposed)?;
    Ok(MaintenanceOutcome {
        run_id: proposed.id,
        status: RUN_PROPOSED.to_string(),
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

/// True when the planner output is a well-formed plan with no operation.
fn is_empty_plan(planner_out: &str) -> bool {
    serde_json::from_str::<MaintenancePlan>(planner_out.trim())
        .is_ok_and(|plan| plan.operations.is_empty())
}

/// The notes so far, then one more line. Empty lines are skipped.
fn notes_with(notes: &[String], last: &str) -> String {
    join_notes(
        notes
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(last)),
    )
}

fn join_notes<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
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
pub(super) fn build_reviewer_prompt(
    plan: &MaintenancePlan,
    nodes: &[IntelligenceNodeRecord],
) -> String {
    let mut prompt = format!(
        "{REVIEWER_PROMPT}\nPlan:\n{}\nOperations:\n",
        serde_json::to_string(plan).unwrap_or_default()
    );
    prompt.push_str(&named_node_blocks(plan, nodes));
    prompt
}

/// One group per operation in plan order: its header, then a line for each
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

pub(super) fn op_tag(op: &MaintenanceOp) -> &'static str {
    match op {
        MaintenanceOp::Compact { .. } => "compact",
        MaintenanceOp::Supersede { .. } => "supersede",
        MaintenanceOp::Archive { .. } => "archive",
        MaintenanceOp::AddRelation { .. } => "add_relation",
    }
}

/// The node ids an operation names, in the order it names them.
pub(super) fn named_ids(op: &MaintenanceOp) -> Vec<&str> {
    match op {
        MaintenanceOp::Compact { source_ids, .. } => {
            source_ids.iter().map(String::as_str).collect()
        }
        MaintenanceOp::Supersede { old_id, new_id, .. } => vec![old_id.as_str(), new_id.as_str()],
        MaintenanceOp::Archive { id, .. } => vec![id.as_str()],
        MaintenanceOp::AddRelation { from_id, to_id, .. } => vec![from_id.as_str(), to_id.as_str()],
    }
}

/// A named node's line, or a line saying the id is not in this project.
fn node_block(id: &str, nodes: &[IntelligenceNodeRecord]) -> String {
    match nodes.iter().find(|node| node.id == id) {
        Some(node) if node.kind == PROJECT_KIND => {
            format!("  Node {} [project]: body not shown\n", node.id)
        }
        Some(node) => format!("  {}", node_line(node)),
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

/// Run every project that is due by [`should_maintain`] on what changed since
/// its last run. Projects that are not due get no model call. Without a
/// configured planner and reviewer nothing runs and nothing is recorded. A
/// project whose run fails is logged and the next project still runs.
pub async fn run_due_maintenance(
    db: &Database,
    cfg: &CanopyConfig,
    runner: &MaintenanceRunner,
) -> Result<Vec<MaintenanceOutcome>> {
    if !cfg.maintenance.enabled {
        return Ok(Vec::new());
    }
    if !internal_models_active(cfg) {
        tracing::debug!("maintenance skipped: planner or reviewer model is not configured");
        return Ok(Vec::new());
    }
    let mut outcomes = Vec::new();
    for project in db.maintenance_projects()? {
        outcomes.extend(run_if_due(db, cfg, runner, &project).await);
    }
    Ok(outcomes)
}

/// One project's pass of [`run_due_maintenance`]. A failure is logged with
/// the project hash and yields no outcomes, so the caller moves on.
async fn run_if_due(
    db: &Database,
    cfg: &CanopyConfig,
    runner: &MaintenanceRunner,
    project: &str,
) -> Vec<MaintenanceOutcome> {
    let reason = match project_due(db, cfg, project) {
        Ok(Some(reason)) => reason,
        Ok(None) => return Vec::new(),
        Err(e) => {
            tracing::warn!("maintenance project {project}: {e:#}");
            return Vec::new();
        }
    };
    match run_maintenance(db, cfg, runner, project, &reason).await {
        Ok(outcomes) => outcomes,
        Err(e) => {
            tracing::warn!("maintenance project {project}: {e:#}");
            Vec::new()
        }
    }
}

/// True when both the planner and the reviewer resolve to an active target.
fn internal_models_active(cfg: &CanopyConfig) -> bool {
    cfg.resolve_internal_model(CAP_GARDENER).active
        && cfg.resolve_internal_model(CAP_GARDENER_REVIEW).active
}

/// The trigger reason when the project is due, `None` when it is not.
fn project_due(db: &Database, cfg: &CanopyConfig, project: &str) -> Result<Option<String>> {
    let state = db.get_maintenance_state(project)?;
    let changed = db.count_project_changed_since(project, state.seen_touched_at)?;
    let now = Utc::now().timestamp();
    let due = should_maintain(
        changed,
        cfg.maintenance.volume_threshold,
        now,
        state.last_run_at,
    );
    Ok(due.then(|| format!("changed: {changed} nodes since the last run")))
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
