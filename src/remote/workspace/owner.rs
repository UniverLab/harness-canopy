//! The owner's side of the `workspace` tool: `canopy remote mcp workspace`.
//!
//! `approve` and `reject` decide one parked `exec`. `trust` opens a
//! time-boxed window in which a token's `exec` runs without asking, and
//! `untrust` closes it early. Every decision is logged by the functions it
//! calls.

use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use clap::Subcommand;

use super::approval;
use super::trust;
use crate::db::Database;

/// `canopy remote mcp workspace …`
#[derive(Subcommand, Debug)]
pub enum OwnerAction {
    /// Approve one parked `exec` by its approval id. It runs once.
    Approve {
        /// The `approval_id` the tool returned as `pending_approval`.
        approval_id: String,
    },
    /// Reject one parked `exec` by its approval id.
    Reject {
        /// The `approval_id` the tool returned as `pending_approval`.
        approval_id: String,
    },
    /// Turn trust mode on for a token in one registered project, for a
    /// limited time. Capped at four hours and at the token's expiry.
    Trust {
        /// The public id of the token.
        token_id: String,
        /// Path of the registered project the window applies to.
        #[arg(long)]
        project: String,
        /// Minutes the window stays open (at most 240).
        #[arg(long)]
        minutes: u64,
    },
    /// End trust mode for a token in one registered project.
    Untrust {
        /// The public id of the token.
        token_id: String,
        /// Path of the registered project.
        #[arg(long)]
        project: String,
    },
}

/// Run one owner action against the live database.
pub fn handle(db: &Database, action: OwnerAction, now: DateTime<Utc>) -> Result<()> {
    match action {
        OwnerAction::Approve { approval_id } => decide(db, &approval_id, true, now),
        OwnerAction::Reject { approval_id } => decide(db, &approval_id, false, now),
        OwnerAction::Trust {
            token_id,
            project,
            minutes,
        } => set_trust(db, &token_id, &project, minutes, now),
        OwnerAction::Untrust { token_id, project } => clear_trust(db, &token_id, &project),
    }
}

fn decide(db: &Database, approval_id: &str, approve: bool, now: DateTime<Utc>) -> Result<()> {
    let changed =
        approval::decide(db, approval_id, approve, now.timestamp()).map_err(anyhow::Error::msg)?;
    if !changed {
        bail!("no pending workspace approval with id {approval_id}");
    }
    let word = if approve { "approved" } else { "rejected" };
    println!("{word} {approval_id}");
    Ok(())
}

fn set_trust(
    db: &Database,
    token_id: &str,
    project_path: &str,
    minutes: u64,
    now: DateTime<Utc>,
) -> Result<()> {
    let token = active_token(db, token_id)?;
    let project = registered_project(db, project_path)?;
    let expires = trust::token_expiry(token.expires_at.as_deref());
    let Some(until) = trust::window_end(now.timestamp(), minutes, expires) else {
        bail!("nothing to trust: the token expires too soon or the window is empty");
    };
    trust::start(db, token_id, &project, until).map_err(anyhow::Error::msg)?;
    println!("trust mode on for {token_id} until unix time {until}");
    Ok(())
}

fn clear_trust(db: &Database, token_id: &str, project_path: &str) -> Result<()> {
    let project = registered_project(db, project_path)?;
    let removed = trust::end(db, token_id, &project).map_err(anyhow::Error::msg)?;
    if !removed {
        bail!("trust mode was not on for {token_id} in that project");
    }
    println!("trust mode off for {token_id}");
    Ok(())
}

fn active_token(
    db: &Database,
    token_id: &str,
) -> Result<crate::db::remote_mcp_tokens::RemoteMcpToken> {
    match db.get_remote_mcp_token(token_id)? {
        Some(token) if token.revoked_at.is_none() => Ok(token),
        _ => bail!("no active Remote MCP token with id {token_id}"),
    }
}

fn registered_project(db: &Database, path: &str) -> Result<crate::domain::project::Project> {
    let found = db.get_project_by_path(std::path::Path::new(path))?;
    found.ok_or_else(|| anyhow::anyhow!("project {path} is not registered"))
}
