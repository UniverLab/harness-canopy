//! CLI handlers for `canopy intelligence maintain`,
//! `canopy intelligence maintenance-log`, `canopy intelligence rollback` and
//! `canopy intelligence refresh-light-cache`.
//!
//! Both read and write the local database directly, like `canopy gardener`,
//! and never require the daemon. A manual `maintain` always runs, regardless
//! of the changed-nodes trigger or `maintenance.enabled`.

use std::sync::Arc;

use anyhow::Result;
use clap::Subcommand;

use crate::db::intelligence::maintenance::MaintenanceRunRecord;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::db_paths::database_path;
use crate::graph_engine::maintenance::run_maintenance;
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
}

pub(crate) async fn handle_intelligence_action(action: IntelligenceAction) -> Result<()> {
    match action {
        IntelligenceAction::Maintain { project } => handle_maintain(&project).await,
        IntelligenceAction::MaintenanceLog { project } => handle_maintenance_log(&project),
        IntelligenceAction::Rollback { run_id } => handle_rollback(&run_id),
        IntelligenceAction::RefreshLightCache { project } => handle_refresh_light_cache(&project),
    }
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
    if outcomes.is_empty() {
        println!("no active nodes for project {project}");
    }
    for outcome in &outcomes {
        println!("maintenance run {}: {}", outcome.run_id, outcome.status);
    }
    Ok(())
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
