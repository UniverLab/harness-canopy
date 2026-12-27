//! Listing of a project's maintenance proposals: approved plans waiting for
//! an operator's confirmation. Read-only. The CLI and the `intelligence_admin`
//! MCP action both render this view.

use anyhow::Result;
use chrono::{TimeZone, Utc};
use serde::Serialize;

use super::maintenance::{named_ids, op_tag};
use crate::db::intelligence::maintenance::RUN_PROPOSED;
use crate::db::Database;
use crate::domain::maintenance_plan::{op_rationale, MaintenancePlan};

/// One proposed run as an operator reads it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ProposalView {
    pub run_id: String,
    /// The run's `created_at` as RFC 3339 in UTC.
    pub created_at: String,
    pub operations: Vec<OperationView>,
}

/// One operation of a proposal: its kind, the titles of the nodes it names
/// and its rationale.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct OperationView {
    pub kind: String,
    pub titles: Vec<String>,
    pub rationale: String,
}

/// Every `proposed` run of `project_hash`, oldest first.
pub fn proposals_for(db: &Database, project_hash: &str) -> Result<Vec<ProposalView>> {
    let mut runs: Vec<_> = db
        .list_maintenance_runs(project_hash)?
        .into_iter()
        .filter(|run| run.status == RUN_PROPOSED)
        .collect();
    runs.reverse();
    runs.iter()
        .map(|run| {
            let plan: MaintenancePlan = serde_json::from_str(&run.plan_json)?;
            let operations = plan
                .operations
                .iter()
                .map(|op| {
                    Ok(OperationView {
                        kind: op_tag(op).to_string(),
                        titles: titles_of(db, &named_ids(op))?,
                        rationale: op_rationale(op).to_string(),
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(ProposalView {
                run_id: run.id.clone(),
                created_at: rfc3339(run.created_at),
                operations,
            })
        })
        .collect()
}

fn titles_of(db: &Database, ids: &[&str]) -> Result<Vec<String>> {
    ids.iter()
        .map(|id| {
            Ok(match db.get_intelligence_node(id)? {
                Some(node) => node.title,
                None => format!("(missing node {id})"),
            })
        })
        .collect()
}

fn rfc3339(secs: i64) -> String {
    Utc.timestamp_opt(secs, 0)
        .single()
        .map(|at| at.to_rfc3339())
        .unwrap_or_default()
}
