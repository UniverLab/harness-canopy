//! CLI handlers for `canopy intelligence maintain`,
//! `canopy intelligence maintenance-log`, `canopy intelligence rollback`,
//! `canopy intelligence refresh-light-cache`, and the proposal commands
//! `proposals`, `confirm` and `dismiss`.
//!
//! Both read and write the local database directly, like `canopy gardener`,
//! and never require the daemon. A manual `maintain` always runs, regardless
//! of the changed-nodes trigger or `maintenance.enabled`.

use std::sync::Arc;

use anyhow::Result;
use clap::Subcommand;

use crate::db::intelligence::maintenance::{MaintenanceRunRecord, RUN_PROPOSED};
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::db_paths::database_path;
use crate::domain::maintenance_plan::MaintenancePlan;
use crate::graph_engine::maintenance::{run_maintenance, MaintenanceOutcome};
use crate::graph_engine::maintenance_proposals::{proposals_for, ProposalView};
use crate::graph_engine::maintenance_runner::production_runner;

#[derive(Subcommand, Debug)]
pub(crate) enum IntelligenceAction {
    /// Run the maintenance pipeline now for one project: plan, adversarial
    /// review, dry-run, then atomic apply or a recorded rejection.
    Maintain {
        /// Project hash whose knowledge to maintain.
        #[arg(long)]
        project: String,
    },
    /// List maintenance runs of one project with their status and diff size.
    MaintenanceLog {
        /// Project hash whose run log to list.
        #[arg(long)]
        project: String,
    },
    /// Recompute the pinned light-scope ordering of one project now, without
    /// waiting for a gardener run.
    RefreshLightCache {
        /// Project hash whose light snapshot to recompute.
        #[arg(long)]
        project: String,
    },
    /// Undo one applied maintenance run completely. Refused when a later
    /// applied run of the same project touched the same nodes or edges.
    Rollback {
        /// Id of the maintenance run to roll back.
        run_id: String,
    },
    /// List the proposed maintenance runs of one project, with the nodes and
    /// rationale of each operation. Nothing is applied until `confirm`.
    Proposals {
        /// Project hash whose proposals to list.
        #[arg(long)]
        project: String,
    },
    /// Apply a proposed maintenance run. The stored plan is dry-run against
    /// the live graph first; a run whose named nodes changed is rejected.
    Confirm {
        /// Id of the proposed maintenance run to apply.
        run_id: String,
    },
    /// Dismiss a proposed maintenance run without applying it.
    Dismiss {
        /// Id of the proposed maintenance run to dismiss.
        run_id: String,
    },
}

pub(crate) async fn handle_intelligence_action(action: IntelligenceAction) -> Result<()> {
    match action {
        IntelligenceAction::Maintain { project } => handle_maintain(&project).await,
        IntelligenceAction::MaintenanceLog { project } => handle_maintenance_log(&project),
        IntelligenceAction::Rollback { run_id } => handle_rollback(&run_id),
        IntelligenceAction::RefreshLightCache { project } => handle_refresh_light_cache(&project),
        IntelligenceAction::Proposals { project } => handle_proposals(&project),
        IntelligenceAction::Confirm { run_id } => handle_confirm(&run_id),
        IntelligenceAction::Dismiss { run_id } => handle_dismiss(&run_id),
    }
}

fn handle_proposals(project: &str) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let db = Database::new_safe(&database_path(&data_dir), &data_dir)?;
    let proposals = proposals_for(&db, project)?;
    if proposals.is_empty() {
        println!("no proposed maintenance runs for project {project}");
    }
    for proposal in &proposals {
        print!("{}", format_proposal(proposal));
    }
    Ok(())
}

fn handle_confirm(run_id: &str) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let db = Database::new_safe(&database_path(&data_dir), &data_dir)?;
    db.maintenance_confirm(run_id, chrono::Utc::now().timestamp())?;
    println!("applied maintenance run {run_id}");
    Ok(())
}

fn handle_dismiss(run_id: &str) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let db = Database::new_safe(&database_path(&data_dir), &data_dir)?;
    db.maintenance_dismiss(run_id)?;
    println!("dismissed maintenance run {run_id}");
    Ok(())
}

/// Text of one proposal: its run id and date, then one line per operation.
pub(crate) fn format_proposal(proposal: &ProposalView) -> String {
    let mut out = format!(
        "proposal {} ({}): {} operation(s)\n",
        proposal.run_id,
        proposal.created_at,
        proposal.operations.len()
    );
    for op in &proposal.operations {
        out.push_str(&format!(
            "  {}: {} -- {}\n",
            op.kind,
            op.titles.join(", "),
            op.rationale
        ));
    }
    out
}

fn handle_refresh_light_cache(project: &str) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let db = Database::new_safe(&database_path(&data_dir), &data_dir)?;
    let pinned = db.refresh_light_snapshot(project, chrono::Utc::now().timestamp())?;
    println!("refreshed light cache for project {project}: {pinned} node(s) pinned");
    Ok(())
}

async fn handle_maintain(project: &str) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let cfg = CanopyConfig::load(&data_dir);
    let db = Arc::new(Database::new_safe(&database_path(&data_dir), &data_dir)?);
    let runner = production_runner(cfg.clone());
    let outcomes = run_maintenance(
        &db,
        &cfg,
        &runner,
        project,
        "manual: canopy intelligence maintain",
    )
    .await?;
    print_outcomes(&db, project, &outcomes)
}

/// Print one line per run of `project`, as `intelligence maintain` does.
pub(crate) fn print_outcomes(
    db: &Database,
    project: &str,
    outcomes: &[MaintenanceOutcome],
) -> Result<()> {
    if outcomes.is_empty() {
        println!("no active nodes for project {project}");
    }
    for outcome in outcomes {
        if outcome.status == RUN_PROPOSED {
            println!(
                "proposed: {}, {} operation(s); confirm with canopy intelligence confirm {}",
                outcome.run_id,
                proposed_operation_count(db, project, &outcome.run_id)?,
                outcome.run_id
            );
        } else {
            println!("maintenance run {}: {}", outcome.run_id, outcome.status);
        }
    }
    Ok(())
}

fn proposed_operation_count(db: &Database, project: &str, run_id: &str) -> Result<usize> {
    let run = db
        .list_maintenance_runs(project)?
        .into_iter()
        .find(|run| run.id == run_id);
    let Some(run) = run else {
        return Ok(0);
    };
    let plan: MaintenancePlan = serde_json::from_str(&run.plan_json)?;
    Ok(plan.operations.len())
}

fn handle_maintenance_log(project: &str) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let db = Database::new_safe(&database_path(&data_dir), &data_dir)?;
    let runs = db.list_maintenance_runs(project)?;
    if runs.is_empty() {
        println!("no maintenance runs for project {project}");
        return Ok(());
    }
    for run in &runs {
        println!("{}", format_run_line(run));
    }
    Ok(())
}

fn handle_rollback(run_id: &str) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let db = Database::new_safe(&database_path(&data_dir), &data_dir)?;
    db.maintenance_rollback(run_id, chrono::Utc::now().timestamp())?;
    println!("rolled back maintenance run {run_id}");
    Ok(())
}

fn format_run_line(run: &MaintenanceRunRecord) -> String {
    let changes: Vec<String> = serde_json::from_str(&run.diff_json).unwrap_or_default();
    let rolled_back = run
        .rolled_back_at
        .map(|at| format!(" rolled back at {at}"))
        .unwrap_or_default();
    format!(
        "{} [{}] ({}) {} change(s): {}{}",
        run.id,
        run.status,
        run.created_at,
        changes.len(),
        run.trigger_reason,
        rolled_back
    )
}
