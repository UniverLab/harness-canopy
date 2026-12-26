//! Stale 2.x name scan (split from `src/daemon/doctor.rs`, pure move).
use std::collections::BTreeMap;

use crate::application::ports::AgentRepository;
use crate::db::Database;
use crate::domain::graphs::{
    EnsembleDetails, GraphCompletionHook, GraphHookEvent, GraphNode, GraphStatus,
};
use crate::domain::validation::{find_stale_2x_names, StaleNameHit};

/// CB68 FR3: aggregated result of scanning every non-archived graph's
/// node/ensemble prompts and hooks, and every scheduled agent's prompt, for a
/// stale 2.x `loop_<name>` tool name or the gone `canopy loop` CLI. Grouped
/// one entry per graph (not one per node) so doctor prints a readable line per
/// graph. Pure over an already-open `Database` — no printing — so tests can
/// assert on a fixture DB directly (stdout-fd capture is unreliable in CI; see
/// the `#[ignore]` notes on the `run_doctor_*` fixture tests below).
pub(crate) struct StaleNameReport {
    pub graphs: Vec<StaleGraphNames>,
    pub agents: Vec<StaleAgentNames>,
}

/// Distinct stale names found in one graph, with the total reference count
/// (hits, not distinct pairs) and the graph's current top-level status.
pub(crate) struct StaleGraphNames {
    pub graph_name: String,
    pub status: GraphStatus,
    pub ref_count: usize,
    pub names: Vec<StaleNameHit>,
}

/// Distinct stale names found in one scheduled agent's prompt.
pub(crate) struct StaleAgentNames {
    pub agent_id: String,
    pub ref_count: usize,
    pub names: Vec<StaleNameHit>,
}

/// Unique old→new pairs, preserving first-seen order. O(n²) but n < ~10.
fn distinct_hits(hits: Vec<StaleNameHit>) -> Vec<StaleNameHit> {
    let mut distinct: Vec<StaleNameHit> = Vec::new();
    for hit in hits {
        if !distinct.contains(&hit) {
            distinct.push(hit);
        }
    }
    distinct
}

pub(crate) fn find_stale_2x_name_hits(db: &Database) -> anyhow::Result<StaleNameReport> {
    let mut graphs = Vec::new();
    for graph in db.list_graphs(None, false)? {
        let Some(details) = db.get_graph_details(&graph.id)? else {
            continue;
        };
        let mut hits: Vec<StaleNameHit> = Vec::new();
        hits.extend(graph_node_hits(
            details
                .graph_nodes
                .iter()
                .chain(details.specs.iter().flat_map(|s| s.nodes.iter())),
        ));
        hits.extend(graph_hook_hits(&details.lp.hooks));
        let mut ensembles = db.list_ensembles_for_graph(&graph.id)?;
        for spec in &details.specs {
            ensembles.extend(db.list_ensembles_for_spec(&spec.spec.id)?);
        }
        hits.extend(graph_ensemble_hits(&ensembles));
        if !hits.is_empty() {
            graphs.push(StaleGraphNames {
                graph_name: graph.name,
                status: details.lp.status,
                ref_count: hits.len(),
                names: distinct_hits(hits),
            });
        }
    }

    let mut agents = Vec::new();
    for agent in db.list_agents()? {
        let hits = find_stale_2x_names(&agent.prompt);
        if !hits.is_empty() {
            agents.push(StaleAgentNames {
                agent_id: agent.id,
                ref_count: hits.len(),
                names: hits,
            });
        }
    }

    Ok(StaleNameReport { graphs, agents })
}

/// Stale-name hits in every node config of one graph: the top-level graph
/// nodes and each spec's nodes, `prompt_template` then `command`.
fn graph_node_hits<'a>(nodes: impl Iterator<Item = &'a GraphNode>) -> Vec<StaleNameHit> {
    let mut hits = Vec::new();
    for node in nodes {
        for field in ["prompt_template", "command"] {
            if let Some(text) = node.config.get(field).and_then(|v| v.as_str()) {
                hits.extend(find_stale_2x_names(text));
            }
        }
    }
    hits
}

/// Stale-name hits in one graph's hooks, each hook's prompt then its command.
pub(crate) fn graph_hook_hits(
    hooks: &BTreeMap<GraphHookEvent, Vec<GraphCompletionHook>>,
) -> Vec<StaleNameHit> {
    let mut hits = Vec::new();
    for hook_list in hooks.values() {
        for hook in hook_list {
            for text in [hook.prompt.as_deref(), hook.command.as_deref()]
                .into_iter()
                .flatten()
            {
                hits.extend(find_stale_2x_names(text));
            }
        }
    }
    hits
}

/// Stale-name hits in one graph's ensembles: the shared prompt first, then
/// each member's prompt override.
pub(crate) fn graph_ensemble_hits(ensembles: &[EnsembleDetails]) -> Vec<StaleNameHit> {
    let mut hits = Vec::new();
    for ens in ensembles {
        hits.extend(find_stale_2x_names(&ens.ensemble.prompt_template));
        for member in &ens.members {
            let Some(prompt_override) = &member.prompt_override else {
                continue;
            };
            hits.extend(find_stale_2x_names(prompt_override));
        }
    }
    hits
}

/// The stale-2.x-name section: one line per affected graph (not one per node),
/// one line per affected scheduled agent, then the remediation suggestion.
pub(crate) fn report_stale_names(db: &Database, issues: &mut Vec<String>) {
    let report = match find_stale_2x_name_hits(db) {
        Ok(r) => r,
        Err(e) => {
            println!(" \x1b[33m⚠\x1b[0m Could not scan for stale 2.x names: {e}");
            return;
        }
    };
    let graph_refs: usize = report.graphs.iter().map(|g| g.ref_count).sum();
    let agent_refs: usize = report.agents.iter().map(|a| a.ref_count).sum();
    let total = graph_refs + agent_refs;
    if total == 0 {
        super::success("Stale 2.x names: none found");
        return;
    }
    if report.graphs.is_empty() {
        // Only scheduled-agent prompts are stale (every affected graph is
        // already archived): a "0 graph(s)" header would read as a bug.
        println!(
            " \x1b[31m✗\x1b[0m Stale 2.x names ({} found in {} scheduled agent(s)):",
            total,
            report.agents.len()
        );
    } else if report.agents.is_empty() {
        println!(
            " \x1b[31m✗\x1b[0m Stale 2.x names ({} found in {} graph(s)):",
            total,
            report.graphs.len()
        );
    } else {
        println!(
            " \x1b[31m✗\x1b[0m Stale 2.x names ({} found in {} graph(s), {} in scheduled agent(s)):",
            total,
            report.graphs.len(),
            report.agents.len()
        );
    }
    for g in &report.graphs {
        println!(
            "     • {} ({}, {} refs): {}",
            g.graph_name,
            g.status.as_str(),
            g.ref_count,
            format_hits(&g.names)
        );
    }
    for a in &report.agents {
        println!(
            "     • scheduled agent '{}' ({} refs): {}",
            a.agent_id,
            a.ref_count,
            format_hits(&a.names)
        );
    }
    issues.push(stale_names_suggestion(&report, total));
}

fn format_hits(names: &[StaleNameHit]) -> String {
    names
        .iter()
        .map(|n| format!("{} → {}", n.old, n.new))
        .collect::<Vec<_>>()
        .join(", ")
}

/// CB93 FR4: when every affected graph is completed/failed, archiving is the
/// clean remediation (`graph_edit archive`, reversible with `graph_edit restore`); the
/// scan already skips archived graphs, so archiving actually clears the
/// report. Any graph in another status (or any scheduled agent) keeps the
/// edit-to-3.x-names suggestion instead — archiving would not be enough.
pub(crate) fn stale_names_suggestion(report: &StaleNameReport, total: usize) -> String {
    let all_graphs_terminal = !report.graphs.is_empty()
        && report
            .graphs
            .iter()
            .all(|g| matches!(g.status, GraphStatus::Completed | GraphStatus::Failed));
    if all_graphs_terminal && report.agents.is_empty() {
        format!(
            "{total} stale 2.x name(s) found in completed/failed graphs (listed above) — those \
             graphs can be archived with `graph_edit archive` (reversible with `graph_edit restore`); the \
             scan already skips archived graphs."
        )
    } else {
        format!(
            "{total} stale 2.x loop_*/canopy-loop reference(s) found in stored prompts, hooks, or \
             scheduled agent prompts (listed above) — not rewritten automatically, edit them to \
             the 3.x names shown."
        )
    }
}
