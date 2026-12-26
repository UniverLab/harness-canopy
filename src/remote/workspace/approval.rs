//! Owner approval for `workspace` `exec`.
//!
//! An `exec` without trust mode parks as a persistent approval and returns
//! its id. The caller retries with `approval_id` once the owner has approved;
//! an approval runs exactly one command, then it is spent.

use crate::db::workspace_approvals::WorkspaceApproval;
use crate::db::Database;

/// What the gate says about one `exec` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    /// The owner approved this exact command; it may run now.
    Run,
    /// Waiting on the owner. Carries the approval id to report.
    Pending(String),
}

/// Decide whether one `exec` may run, parking it when it may not.
///
/// With `approval_id`, the request must match the parked command and token
/// and be approved; approving it spends it. Without one, a new pending
/// approval is created.
pub fn gate(
    db: &Database,
    token: &str,
    project_hash: &str,
    command: &str,
    approval_id: Option<&str>,
    now: i64,
) -> Result<Gate, String> {
    let Some(id) = approval_id else {
        let id = uuid::Uuid::new_v4().to_string();
        let approval = WorkspaceApproval {
            approval_id: id.clone(),
            token_id: token.to_string(),
            project_hash: project_hash.to_string(),
            command: command.to_string(),
            status: "pending".to_string(),
        };
        db.insert_workspace_approval(&approval, now)
            .map_err(|err| err.to_string())?;
        return Ok(Gate::Pending(id));
    };
    let approval = db
        .get_workspace_approval(id)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| format!("no approval '{id}'"))?;
    if approval.token_id != token
        || approval.project_hash != project_hash
        || approval.command != command
    {
        return Err(format!("approval '{id}' does not match this command"));
    }
    match approval.status.as_str() {
        "approved" => spend(db, id, now),
        "pending" => Ok(Gate::Pending(id.to_string())),
        "rejected" => Err("the owner rejected this command".to_string()),
        _ => Err(format!("approval '{id}' was already used")),
    }
}

fn spend(db: &Database, id: &str, now: i64) -> Result<Gate, String> {
    let spent = db
        .transition_workspace_approval(id, "approved", "used", now)
        .map_err(|err| err.to_string())?;
    if spent {
        Ok(Gate::Run)
    } else {
        Err(format!("approval '{id}' was already used"))
    }
}

/// The owner's decision on a pending approval. Returns whether it changed.
pub fn decide(db: &Database, id: &str, approve: bool, now: i64) -> Result<bool, String> {
    let to = if approve { "approved" } else { "rejected" };
    db.transition_workspace_approval(id, "pending", to, now)
        .map_err(|err| err.to_string())
}
