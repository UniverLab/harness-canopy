//! Batching for the maintenance pipeline. A project's active nodes are split
//! into batches so that every planner and reviewer prompt fits one
//! command-line argument, and every node body or title a model sees is cut to
//! a fixed size. A clipped node is never changed in the store.

use std::collections::HashSet;

use anyhow::{bail, Result};

use super::maintenance::{build_reviewer_prompt, named_ids, telemetry_block, PLANNER_PROMPT};
use crate::db::intelligence::maintenance::PROJECT_KIND;
use crate::db::intelligence::telemetry::TelemetryDigest;
use crate::db::intelligence::IntelligenceNodeRecord;
use crate::domain::maintenance_plan::{MaintenanceOp, MaintenancePlan};

/// Most bytes one planner or reviewer prompt may hold. Linux caps one
/// command-line argument at 131072 bytes, so this stays below it.
pub const PROMPT_BYTE_LIMIT: usize = 100_000;
/// Characters of one node body shown to a model, before the clip mark.
pub const NODE_BODY_CLIP: usize = 4_000;
/// Characters of one node title shown to a model, the ellipsis included.
pub const NODE_TITLE_CLIP: usize = 200;

const BODY_CLIP_MARK: &str = "…[clipped]";
const TITLE_ELLIPSIS: char = '…';
const EMPTY_BODY: &str = "(empty)";

/// The title as a model may see it: at most `NODE_TITLE_CLIP` characters.
fn clip_title(title: &str) -> String {
    if title.chars().count() <= NODE_TITLE_CLIP {
        return title.to_string();
    }
    let mut out: String = title.chars().take(NODE_TITLE_CLIP - 1).collect();
    out.push(TITLE_ELLIPSIS);
    out
}

/// True when a body is longer than `NODE_BODY_CLIP` characters and so is
/// shown cut.
pub(super) fn body_is_clipped(body: &str) -> bool {
    body.chars().count() > NODE_BODY_CLIP
}

/// The body as a model may see it: cut and marked when it is too long.
fn clip_body(body: &str) -> String {
    if !body_is_clipped(body) {
        return body.to_string();
    }
    let mut out: String = body.chars().take(NODE_BODY_CLIP).collect();
    out.push_str(BODY_CLIP_MARK);
    out
}

/// One node as a prompt line: `- <id> [<kind>] <title>: <body>`, newline
/// terminated. Tags and metadata are not printed; the stored node is not
/// changed.
pub(super) fn node_line(node: &IntelligenceNodeRecord) -> String {
    let body = if node.body.trim().is_empty() {
        EMPTY_BODY.to_string()
    } else {
        clip_body(&node.body)
    };
    format!(
        "- {} [{}] {}: {}\n",
        node.id,
        node.kind,
        clip_title(&node.title),
        body
    )
}

/// The telemetry restricted to the ids of one batch: a co-access pair counts
/// only when both of its ids are in the batch.
pub(super) fn restrict_digest(digest: &TelemetryDigest, ids: &HashSet<&str>) -> TelemetryDigest {
    TelemetryDigest {
        project_hash: digest.project_hash.clone(),
        top_queried: digest
            .top_queried
            .iter()
            .filter(|hit| ids.contains(hit.node_id.as_str()))
            .cloned()
            .collect(),
        co_access: digest
            .co_access
            .iter()
            .filter(|pair| ids.contains(pair.first.as_str()) && ids.contains(pair.second.as_str()))
            .cloned()
            .collect(),
        dead_nodes: digest
            .dead_nodes
            .iter()
            .filter(|id| ids.contains(id.as_str()))
            .cloned()
            .collect(),
        window_complete: digest.window_complete,
    }
}

/// The full planner prompt for one batch: instructions, its node lines, and
/// the telemetry of its own node ids. Project nodes are never shown.
pub(super) fn render_planner_prompt(
    batch: &[IntelligenceNodeRecord],
    digest: &TelemetryDigest,
) -> String {
    let mut prompt = format!("{PLANNER_PROMPT}\nActive nodes:\n");
    let shown: Vec<&IntelligenceNodeRecord> = batch
        .iter()
        .filter(|node| node.kind != PROJECT_KIND)
        .collect();
    for node in &shown {
        prompt.push_str(&node_line(node));
    }
    let ids: HashSet<&str> = shown.iter().map(|node| node.id.as_str()).collect();
    prompt.push_str(&telemetry_block(&restrict_digest(digest, &ids)));
    prompt
}

/// Splits the project's active nodes into batches, in the order given. A
/// batch grows until its rendered planner prompt would exceed
/// `PROMPT_BYTE_LIMIT`. Project nodes count as active: they ride in a batch
/// (so their ops are checked by the dry run) but are not rendered, so they
/// add no bytes. A batch holds at least one node, so a project with no active
/// node yields no batch.
pub(super) fn plan_batches(
    nodes: &[IntelligenceNodeRecord],
    digest: &TelemetryDigest,
) -> Vec<Vec<IntelligenceNodeRecord>> {
    let mut batches: Vec<Vec<IntelligenceNodeRecord>> = Vec::new();
    let mut current: Vec<IntelligenceNodeRecord> = Vec::new();
    for node in nodes {
        current.push(node.clone());
        if current.len() == 1 || fits(&current, digest) {
            continue;
        }
        let overflow = current.pop();
        batches.push(std::mem::take(&mut current));
        current.extend(overflow);
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

fn fits(batch: &[IntelligenceNodeRecord], digest: &TelemetryDigest) -> bool {
    render_planner_prompt(batch, digest).len() <= PROMPT_BYTE_LIMIT
}

/// Ids of the batch's nodes whose body is shown cut to the model.
pub(super) fn clipped_ids(batch: &[IntelligenceNodeRecord]) -> Vec<String> {
    batch
        .iter()
        .filter(|node| node.kind != PROJECT_KIND && body_is_clipped(&node.body))
        .map(|node| node.id.clone())
        .collect()
}

/// Rejects a plan that compacts a clipped node or supersedes it as `old_id`:
/// the model never read the whole body, so it cannot merge the node away.
pub(super) fn check_clipped(plan: &MaintenancePlan, clipped: &[String]) -> Result<()> {
    for op in &plan.operations {
        let offending = match op {
            MaintenanceOp::Compact { source_ids, .. } => source_ids
                .iter()
                .map(String::as_str)
                .find(|id| is_listed(clipped, id)),
            MaintenanceOp::Supersede { old_id, .. } if is_listed(clipped, old_id) => {
                Some(old_id.as_str())
            }
            _ => None,
        };
        if let Some(id) = offending {
            bail!(
                "node '{id}' was shown clipped: it cannot be a compact source or a supersede old_id"
            );
        }
    }
    Ok(())
}

fn is_listed(ids: &[String], id: &str) -> bool {
    ids.iter().any(|known| known == id)
}

/// Drops every operation that names a project node outside this batch, and
/// notes each drop. Ids that are not project nodes of this project (other
/// projects, missing ids, project nodes) stay, so the dry run rejects them.
pub(super) fn drop_cross_batch_ops(
    plan: &MaintenancePlan,
    batch_ids: &HashSet<&str>,
    project_ids: &HashSet<&str>,
) -> (MaintenancePlan, Vec<String>) {
    let mut kept = Vec::new();
    let mut notes = Vec::new();
    for (i, op) in plan.operations.iter().enumerate() {
        let outside = named_ids(op)
            .into_iter()
            .find(|id| project_ids.contains(id) && !batch_ids.contains(id));
        match outside {
            Some(id) => notes.push(format!(
                "dropped operation {}: node '{id}' is outside this batch",
                i + 1
            )),
            None => kept.push(op.clone()),
        }
    }
    (MaintenancePlan { operations: kept }, notes)
}

/// A plan whose reviewer prompt fits the limit, with the notes of the
/// operations dropped to fit it and the prompt itself.
#[derive(Debug)]
pub(super) struct FittedReview {
    pub plan: MaintenancePlan,
    pub notes: Vec<String>,
    pub prompt: String,
}

/// Drops operations from the end of the plan, each noted, until the reviewer
/// prompt fits. None when one operation alone is still too large to review.
pub(super) fn fit_reviewer(
    plan: &MaintenancePlan,
    nodes: &[IntelligenceNodeRecord],
) -> Option<FittedReview> {
    let mut plan = plan.clone();
    let mut notes = Vec::new();
    loop {
        let prompt = build_reviewer_prompt(&plan, nodes);
        if prompt.len() <= PROMPT_BYTE_LIMIT {
            return Some(FittedReview {
                plan,
                notes,
                prompt,
            });
        }
        if plan.operations.len() <= 1 {
            return None;
        }
        let index = plan.operations.len();
        plan.operations.pop();
        notes.push(format!(
            "dropped operation {index}: reviewer prompt over the size limit"
        ));
    }
}
