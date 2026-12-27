//! CLI handlers for `canopy gardener`. The gardener's own proposals are
//! retired: `run` runs the Intelligence maintenance pipeline for every
//! project, and `confirm` only points at the maintenance proposals.
//! Reads the local database directly (like `canopy missions`) and never
//! requires the daemon.

use std::sync::Arc;

use anyhow::Result;
use clap::Subcommand;

use crate::daemon::maintenance_cli::print_outcomes;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::db_paths::database_path;
use crate::graph_engine::maintenance::{run_maintenance, MaintenanceOutcome, MaintenanceRunner};
use crate::graph_engine::maintenance_runner::production_runner;

#[derive(Subcommand, Debug)]
pub(crate) enum GardenerAction {
    /// Run the Intelligence maintenance pass now for every project, regardless
    /// of the trigger and of any setting.
    Run {
        /// Accepted and ignored: a manual run always fires.
        #[arg(long)]
        force: bool,
    },
    /// Retired: the gardener's proposals are never applied. Use
    /// `canopy intelligence confirm` on a maintenance proposal instead.
    Confirm {
        /// The id a former gardener proposal had.
        id: i64,
    },
}

pub(crate) async fn handle_gardener_action(action: GardenerAction) -> Result<()> {
    match action {
        GardenerAction::Run { force: _ } => handle_gardener_run().await,
        GardenerAction::Confirm { id } => confirm_retired(id),
    }
}

async fn handle_gardener_run() -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let cfg = CanopyConfig::load(&data_dir);
    let db = Arc::new(Database::new_safe(&database_path(&data_dir), &data_dir)?);
    let runner = production_runner(cfg.clone());
    for (project, outcomes) in run_all_projects(&db, &cfg, &runner).await? {
        print_outcomes(&db, &project, &outcomes)?;
    }
    Ok(())
}

/// One maintenance run per project from `maintenance_projects()`, in that
/// order. Each entry is the project hash and the outcomes of its run.
pub(crate) async fn run_all_projects(
    db: &Database,
    cfg: &CanopyConfig,
    runner: &MaintenanceRunner,
) -> Result<Vec<(String, Vec<MaintenanceOutcome>)>> {
    let mut runs = Vec::new();
    for project in db.maintenance_projects()? {
        let outcomes =
            run_maintenance(db, cfg, runner, &project, "manual: canopy gardener run").await?;
        runs.push((project, outcomes));
    }
    Ok(runs)
}

/// `confirm` applies nothing: the gardener's proposals are retired, and no
/// legacy id is mapped onto a maintenance run.
pub(crate) fn confirm_retired(id: i64) -> Result<()> {
    anyhow::bail!(
        "gardener proposal {id} is retired: the gardener's own proposals are retired and never applied anything; list the maintenance proposals with `canopy intelligence proposals --project <hash>` and confirm one with `canopy intelligence confirm <run_id>`"
    )
}
