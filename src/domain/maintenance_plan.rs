//! Typed Intelligence maintenance plan.
//!
//! The planner emits a JSON document with one list of operations. The
//! schema allows exactly four operations: compact, supersede, archive and
//! add-relation. There is deliberately no delete operation: the gardener
//! never removes a row, it only changes lifecycle or adds edges.

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

/// A node the compact operation creates from several session summaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactReplacement {
    /// `fact` or `pattern`.
    pub kind: String,
    pub title: String,
    pub body: String,
}

/// One maintenance operation, each carrying its rationale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum MaintenanceOp {
    /// Fold several session summaries into one new fact or pattern node.
    /// Sources become archived and each is linked to the replacement.
    Compact {
        source_ids: Vec<String>,
        replacement: CompactReplacement,
        rationale: String,
    },
    /// Replace an old node by a newer one.
    Supersede {
        old_id: String,
        new_id: String,
        rationale: String,
    },
    /// Take a node out of default reads without a replacement.
    Archive { id: String, rationale: String },
    /// Add a missing relation between two existing nodes.
    AddRelation {
        from_id: String,
        to_id: String,
        relation: String,
        rationale: String,
    },
}

/// A whole maintenance plan: the ordered operations of one run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaintenancePlan {
    pub operations: Vec<MaintenanceOp>,
}

/// Relations an add-relation operation may write. `superseded_by` is
/// excluded: only the supersede operation may create it.
pub const PLAN_RELATIONS: &[&str] = &[
    "supersedes",
    "contradicts",
    "evidence_for",
    "depends_on",
    "extends",
    "part_of",
];

/// Kinds a compact replacement may take.
const COMPACT_KINDS: &[&str] = &["fact", "pattern"];

/// Parse and shape-check a planner's JSON output. Unknown fields and
/// unknown operations are errors, as is an empty plan or an operation with
/// a blank rationale or id.
pub fn parse_plan(text: &str) -> Result<MaintenancePlan> {
    let plan: MaintenancePlan = serde_json::from_str(text.trim())
        .map_err(|e| anyhow::anyhow!("maintenance plan is not valid: {e}"))?;
    validate_plan_shape(&plan)?;
    Ok(plan)
}

/// Shape checks that do not need the database: the dry-run checks existence,
/// project and cycles.
pub fn validate_plan_shape(plan: &MaintenancePlan) -> Result<()> {
    if plan.operations.is_empty() {
        bail!("maintenance plan has no operations");
    }
    for op in &plan.operations {
        validate_op_shape(op)?;
    }
    Ok(())
}

fn validate_op_shape(op: &MaintenanceOp) -> Result<()> {
    if op_rationale(op).trim().is_empty() {
        bail!("maintenance operation has an empty rationale");
    }
    match op {
        MaintenanceOp::Compact {
            source_ids,
            replacement,
            ..
        } => {
            if source_ids.len() < 2 {
                bail!("compact needs at least two source nodes");
            }
            ensure_ids(source_ids)?;
            if !COMPACT_KINDS.contains(&replacement.kind.as_str()) {
                bail!(
                    "compact replacement kind '{}' is not fact or pattern",
                    replacement.kind
                );
            }
            if replacement.title.trim().is_empty() || replacement.body.trim().is_empty() {
                bail!("compact replacement needs a title and a body");
            }
        }
        MaintenanceOp::Supersede { old_id, new_id, .. } => {
            ensure_ids(&[old_id.clone(), new_id.clone()])?;
        }
        MaintenanceOp::Archive { id, .. } => ensure_ids(std::slice::from_ref(id))?,
        MaintenanceOp::AddRelation {
            from_id,
            to_id,
            relation,
            ..
        } => {
            ensure_ids(&[from_id.clone(), to_id.clone()])?;
            if !PLAN_RELATIONS.contains(&relation.as_str()) {
                bail!("add_relation relation '{relation}' is not allowed");
            }
        }
    }
    Ok(())
}

fn ensure_ids(ids: &[String]) -> Result<()> {
    if ids.iter().any(|id| id.trim().is_empty()) {
        bail!("maintenance operation has an empty node id");
    }
    Ok(())
}

/// Rationale of any operation.
pub fn op_rationale(op: &MaintenanceOp) -> &str {
    match op {
        MaintenanceOp::Compact { rationale, .. }
        | MaintenanceOp::Supersede { rationale, .. }
        | MaintenanceOp::Archive { rationale, .. }
        | MaintenanceOp::AddRelation { rationale, .. } => rationale,
    }
}

/// Every node id a plan refers to, in first-seen order, without repeats.
pub fn referenced_ids(plan: &MaintenancePlan) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |id: &str| {
        if !out.iter().any(|known| known == id) {
            out.push(id.to_string());
        }
    };
    for op in &plan.operations {
        match op {
            MaintenanceOp::Compact { source_ids, .. } => {
                source_ids.iter().for_each(|id| push(id));
            }
            MaintenanceOp::Supersede { old_id, new_id, .. } => {
                push(old_id);
                push(new_id);
            }
            MaintenanceOp::Archive { id, .. } => push(id),
            MaintenanceOp::AddRelation { from_id, to_id, .. } => {
                push(from_id);
                push(to_id);
            }
        }
    }
    out
}
