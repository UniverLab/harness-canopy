//! CLI handlers for `canopy gardener run`.
//!
//! A manual pass always fires on demand, regardless of the volume and
//! interval counters — the counters only gate the background worker.
//! Reads the local database directly (like `canopy missions`) and never
//! requires the daemon.

use std::sync::Arc;

use anyhow::Result;
use clap::Subcommand;

use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::db_paths::database_path;
use crate::graph_engine::gardener;

#[derive(Subcommand, Debug)]
pub(crate) enum GardenerAction {
    /// Run one gardener pass now, regardless of the volume and interval counters.
    Run {
        /// Run even when `gardener.enabled` is false.
        #[arg(long)]
        force: bool,
    },
    /// Record confirmation of one proposal, authorizing its prune, merge or
    /// repair. Nothing is ever deleted without this recorded confirmation.
    Confirm {
        /// The proposal id from the `run` output.
        id: i64,
    },
}

pub(crate) async fn handle_gardener_action(action: GardenerAction) -> Result<()> {
    match action {
        GardenerAction::Run { force } => handle_gardener_run(force).await,
        GardenerAction::Confirm { id } => handle_gardener_confirm(id).await,
    }
}

async fn handle_gardener_run(force: bool) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let cfg = CanopyConfig::load(&data_dir);
    if !cfg.gardener.enabled && !force {
        anyhow::bail!(
            "gardener is disabled (gardener.enabled = false); pass --force to run once anyway"
        );
    }
    let db = Arc::new(Database::new_safe(&database_path(&data_dir), &data_dir)?);
    let now_secs = chrono::Utc::now().timestamp();
    let runner = cfg
        .gardener
        .is_active()
        .then(|| gardener::production_runner(Arc::clone(&db), cfg.clone()));
    let report = gardener::run_pass(&db, &cfg.gardener, runner, now_secs).await?;
    println!(
        "gardener pass: {} changed since last pass, {} proposals recorded",
        report.changed, report.proposals
    );
    if report.crew_reviewed {
        println!("crew review: {}", report.crew_output.unwrap_or_default());
    } else {
        println!("crew review skipped: no gardener crew or platform configured");
    }
    print_pending(&db)?;
    Ok(())
}

async fn handle_gardener_confirm(id: i64) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let db = Database::new_safe(&database_path(&data_dir), &data_dir)?;
    let Some(proposal) = db
        .list_unconfirmed_proposals()?
        .into_iter()
        .find(|proposal| proposal.id == id)
    else {
        println!("no pending gardener proposal with id {id}");
        return Ok(());
    };
    if db.confirm_gardener_proposal(id)? {
        println!(
            "confirmed {} proposal {} ({}): {}",
            proposal.kind,
            proposal.id,
            proposal.node_ids.join(", "),
            proposal.rationale
        );
    }
    Ok(())
}

fn print_pending(db: &Database) -> Result<()> {
    let recent = db.list_recent_proposals(20)?;
    let pending = recent.iter().filter(|p| !p.confirmed).count();
    println!("{pending} pending proposal(s):");
    for proposal in &recent {
        println!(
            "#{} {} [{}] ({}) [{}]: {}",
            proposal.id,
            proposal.kind,
            if proposal.confirmed {
                "confirmed"
            } else {
                "pending"
            },
            proposal.node_ids.join(", "),
            proposal.created_at,
            proposal.rationale
        );
    }
    Ok(())
}
