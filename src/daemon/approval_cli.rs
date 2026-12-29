//! CLI handlers for `canopy approval` subcommands.
//!
//! Each verb calls the daemon's `approval` tool through
//! `daemon::cli_daemon::call_tool`, so the CLI and MCP paths are one code
//! path; the tool owns id resolution and every refusal text.

use anyhow::{anyhow, Result};
use clap::Subcommand;
use serde_json::{json, Value};

use crate::daemon::cli_daemon::call_tool;

/// The tool's status values that `--all` merges.
const ALL_STATUSES: [&str; 3] = ["pending", "approved", "rejected"];

#[derive(Subcommand)]
pub enum ApprovalAction {
    /// List approvals waiting for a decision, oldest first.
    List {
        /// Only this graph: a graph id, an unambiguous id prefix or an exact name.
        #[arg(long)]
        graph: Option<String>,
        /// List every status (pending, approved and rejected), not only pending.
        #[arg(long)]
        all: bool,
    },
    /// Show one approval with its full prompt and artifacts.
    Show {
        /// Approval ID (or unique prefix).
        approval_id: String,
    },
    /// Approve a pending approval and resume its graph.
    Approve {
        /// Approval ID (or unique prefix).
        approval_id: String,
        /// Note recorded on the decision.
        #[arg(long)]
        comment: Option<String>,
    },
    /// Reject a pending approval and resume its graph on the fail edge.
    Reject {
        /// Approval ID (or unique prefix).
        approval_id: String,
        /// Note recorded on the decision.
        #[arg(long)]
        comment: Option<String>,
    },
}

pub async fn handle_approval_action(
    action: ApprovalAction,
    port_override: Option<u16>,
) -> Result<()> {
    match action {
        ApprovalAction::List { graph, all } => list(port_override, graph.as_deref(), all),
        ApprovalAction::Show { approval_id } => {
            let text = call_tool(port_override, "approval", &show_arguments(&approval_id))?;
            println!("{text}");
            Ok(())
        }
        ApprovalAction::Approve {
            approval_id,
            comment,
        } => decide(port_override, "approve", &approval_id, comment.as_deref()),
        ApprovalAction::Reject {
            approval_id,
            comment,
        } => decide(port_override, "reject", &approval_id, comment.as_deref()),
    }
}

/// Arguments of one `approval` list call. `status` is omitted for the
/// tool's default (pending).
pub(crate) fn list_arguments(graph: Option<&str>, status: Option<&str>) -> Value {
    let mut args = json!({ "action": "list" });
    if let Some(object) = args.as_object_mut() {
        if let Some(graph) = graph {
            object.insert("graph_id".into(), json!(graph));
        }
        if let Some(status) = status {
            object.insert("status".into(), json!(status));
        }
    }
    args
}

/// Arguments of `approval get` for one approval id.
pub(crate) fn show_arguments(approval_id: &str) -> Value {
    json!({ "action": "get", "approval_id": approval_id })
}

/// Arguments of `approval approve` or `approval reject`.
pub(crate) fn decide_arguments(action: &str, approval_id: &str, comment: Option<&str>) -> Value {
    let mut args = json!({ "action": action, "approval_id": approval_id });
    if let (Some(comment), Some(object)) = (comment, args.as_object_mut()) {
        object.insert("comment".into(), json!(comment));
    }
    args
}

fn list(port_override: Option<u16>, graph: Option<&str>, all: bool) -> Result<()> {
    if !all {
        let text = call_tool(port_override, "approval", &list_arguments(graph, None))?;
        println!("{text}");
        return Ok(());
    }
    let mut merged: Vec<Value> = Vec::new();
    for status in ALL_STATUSES {
        let text = call_tool(
            port_override,
            "approval",
            &list_arguments(graph, Some(status)),
        )?;
        merged.extend(approvals_from(&text)?);
    }
    merged.sort_by(|a, b| {
        let key = |v: &Value| {
            (
                v["requested_at"].as_str().unwrap_or_default().to_string(),
                v["approval_id"].as_str().unwrap_or_default().to_string(),
            )
        };
        key(a).cmp(&key(b))
    });
    println!("{}", json!({ "approvals": merged }));
    Ok(())
}

/// The `approvals` array of one `approval list` response.
fn approvals_from(text: &str) -> Result<Vec<Value>> {
    let value: Value = serde_json::from_str(text)
        .map_err(|_| anyhow!("unexpected approval list response: {text}"))?;
    value["approvals"]
        .as_array()
        .cloned()
        .ok_or_else(|| anyhow!("unexpected approval list response: {text}"))
}

fn decide(
    port_override: Option<u16>,
    action: &str,
    approval_id: &str,
    comment: Option<&str>,
) -> Result<()> {
    let text = call_tool(
        port_override,
        "approval",
        &decide_arguments(action, approval_id, comment),
    )?;
    println!("{text}");
    Ok(())
}

#[cfg(test)]
#[path = "approval_cli_tests.rs"]
mod tests;
