//! Collapse and runtime-aggregation helpers for the main-path model.
//! Pure over [`GraphLiveState`] with no `ratatui` dependency.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};

use crate::domain::graphs::{GraphEdgeCondition, GraphNode, GraphRunStatus};
use crate::tui::app::graph_live_state::{EnsembleLiveInfo, GraphLiveState};

/// A collapsed graph entry: either a single node or an entire ensemble.
pub(super) enum Collapsed<'a> {
    Node(&'a GraphNode),
    Ensemble(&'a EnsembleLiveInfo),
}

/// Indexes over the state's ensembles, used to collapse members into one entry.
pub(super) struct EnsembleIndex<'a> {
    pub(super) join_ids: HashSet<&'a str>,
    pub(super) by_member: HashMap<&'a str, &'a EnsembleLiveInfo>,
    pub(super) by_join: HashMap<&'a str, &'a EnsembleLiveInfo>,
}

/// Aggregated runtime state for one collapsed key (node or ensemble).
#[derive(Debug, Clone, Default)]
pub(super) struct KeyRuntime {
    pub(super) status: Option<GraphRunStatus>,
    pub(super) rounds: usize,
    pub(super) duration_secs: i64,
    pub(super) started_at: Option<DateTime<Utc>>,
    pub(super) executed_model: Option<String>,
    pub(super) last_seq: Option<usize>,
    pub(super) is_active: bool,
    pub(super) active_member: Option<(usize, usize)>,
}

/// Short display label for a non-`Pass` edge condition: `Fail` renders as
/// `"fail"`, `Error` as `"error"`, `Always` as `"always"`, and
/// `Route(name)` as the route name itself. `Pass` produces `None`.
pub(super) fn condition_label(condition: &GraphEdgeCondition) -> Option<String> {
    match condition {
        GraphEdgeCondition::Pass => None,
        GraphEdgeCondition::Fail => Some("fail".to_string()),
        GraphEdgeCondition::Error => Some("error".to_string()),
        GraphEdgeCondition::Always => Some("always".to_string()),
        GraphEdgeCondition::Route(name) => Some(name.clone()),
    }
}

pub(super) fn edge_condition_priority(condition: &GraphEdgeCondition) -> (u8, Option<String>) {
    match condition {
        GraphEdgeCondition::Pass => (0, None),
        GraphEdgeCondition::Fail => (1, None),
        GraphEdgeCondition::Always => (2, None),
        GraphEdgeCondition::Route(label) => (3, Some(label.clone())),
        GraphEdgeCondition::Error => (4, None),
    }
}

/// Index the state's ensembles by join node and by member node.
pub(super) fn ensemble_index(state: &GraphLiveState) -> EnsembleIndex<'_> {
    EnsembleIndex {
        join_ids: state
            .ensembles
            .iter()
            .map(|e| e.join_node_id.as_str())
            .collect(),
        by_member: state
            .ensembles
            .iter()
            .flat_map(|e| e.members.iter().map(move |m| (m.node_id.as_str(), e)))
            .collect(),
        by_join: state
            .ensembles
            .iter()
            .map(|e| (e.join_node_id.as_str(), e))
            .collect(),
    }
}

/// Collapse ensemble members and join nodes into one entry per ensemble,
/// recording the first member's position.
pub(super) fn collapse_nodes<'a>(
    state: &'a GraphLiveState,
    index: &EnsembleIndex<'a>,
) -> (HashMap<String, Collapsed<'a>>, HashMap<String, i64>) {
    let mut collapsed_nodes: HashMap<String, Collapsed<'a>> = HashMap::new();
    let mut collapsed_pos: HashMap<String, i64> = HashMap::new();
    let mut seen_ens: HashSet<&str> = HashSet::new();
    for node in &state.effective_nodes {
        if index.join_ids.contains(node.id.as_str()) {
            continue;
        }
        if let Some(ens) = index.by_member.get(node.id.as_str()) {
            if seen_ens.insert(ens.ensemble_id.as_str()) {
                collapsed_nodes.insert(ens.ensemble_id.clone(), Collapsed::Ensemble(ens));
                collapsed_pos.insert(ens.ensemble_id.clone(), node.position);
            }
        } else {
            collapsed_nodes.insert(node.id.clone(), Collapsed::Node(node));
            collapsed_pos.insert(node.id.clone(), node.position);
        }
    }
    (collapsed_nodes, collapsed_pos)
}

/// Rewrite edges onto collapsed keys, dropping ensemble-internal member→join
/// edges and deduplicating by `(from, to, condition)`, sorting each adjacency
/// list by condition priority then target key.
pub(super) fn collapse_edges<'a>(
    state: &'a GraphLiveState,
    index: &EnsembleIndex<'a>,
    collapsed_nodes: &HashMap<String, Collapsed<'a>>,
) -> HashMap<String, Vec<(String, GraphEdgeCondition)>> {
    let mut collapsed_edges: HashMap<String, Vec<(String, GraphEdgeCondition)>> = HashMap::new();
    for edge in &state.effective_edges {
        let from_raw = edge.from_node.as_str();
        let to_raw = edge.to_node.as_str();
        if let Some(ens) = index.by_member.get(from_raw) {
            if ens.join_node_id.as_str() == to_raw {
                continue;
            }
        }
        let from_key = collapse_key(from_raw, index, collapsed_nodes);
        let to_key = collapse_key(to_raw, index, collapsed_nodes);
        if let (Some(fk), Some(tk)) = (from_key, to_key) {
            let entry = collapsed_edges.entry(fk).or_default();
            if !entry
                .iter()
                .any(|(ek, ec)| ek == &tk && ec == &edge.condition)
            {
                entry.push((tk, edge.condition.clone()));
            }
        }
    }
    for edges in collapsed_edges.values_mut() {
        edges.sort_by(|a, b| {
            let (pa, la) = edge_condition_priority(&a.1);
            let (pb, lb) = edge_condition_priority(&b.1);
            pa.cmp(&pb)
                .then_with(|| la.cmp(&lb))
                .then_with(|| a.0.cmp(&b.0))
        });
    }
    collapsed_edges
}

fn run_matches_condition(
    rec: &crate::tui::app::graph_live_state::NodeRunRecord,
    cond: &GraphEdgeCondition,
) -> bool {
    match cond {
        GraphEdgeCondition::Always => matches!(
            rec.status,
            GraphRunStatus::Pass | GraphRunStatus::Fail | GraphRunStatus::Error
        ),
        GraphEdgeCondition::Pass => rec.status == GraphRunStatus::Pass,
        GraphEdgeCondition::Fail => rec.status == GraphRunStatus::Fail,
        GraphEdgeCondition::Error => rec.status == GraphRunStatus::Error,
        GraphEdgeCondition::Route(label) => {
            rec.status == GraphRunStatus::Pass
                && rec.chosen_route.as_deref() == Some(label.as_str())
        }
    }
}

fn is_done_run(status: GraphRunStatus) -> bool {
    matches!(
        status,
        GraphRunStatus::Pass
            | GraphRunStatus::Fail
            | GraphRunStatus::Error
            | GraphRunStatus::Interrupted
    )
}

/// Collapsed edges actually taken in the current spec's chronological run log:
/// a run at `from` matches `cond` and a later run hits `to` before the next
/// completed run of `from`.
pub(super) fn taken_edges<'a>(
    state: &'a GraphLiveState,
    index: &EnsembleIndex<'a>,
    collapsed: &HashMap<String, Collapsed<'a>>,
    edges: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
) -> HashSet<(String, String, GraphEdgeCondition)> {
    let run_keys: Vec<Option<String>> = state
        .node_runs
        .iter()
        .map(|rec| collapse_key(&rec.node_id, index, collapsed))
        .collect();
    let mut taken = HashSet::new();
    for (i, rec) in state.node_runs.iter().enumerate() {
        let Some(from) = run_keys[i].as_deref() else {
            continue;
        };
        let Some(outgoing) = edges.get(from) else {
            continue;
        };
        for (to, cond) in outgoing {
            if !run_matches_condition(rec, cond) {
                continue;
            }
            let key = (from.to_string(), to.clone(), cond.clone());
            if !taken.contains(&key)
                && edge_followed_by_target(&state.node_runs, &run_keys, i, from, to)
            {
                taken.insert(key);
            }
        }
    }
    taken
}

fn edge_followed_by_target(
    runs: &[crate::tui::app::graph_live_state::NodeRunRecord],
    run_keys: &[Option<String>],
    start: usize,
    from: &str,
    to: &str,
) -> bool {
    for (j, next_rec) in runs.iter().enumerate().skip(start + 1) {
        let Some(next_key) = run_keys[j].as_deref() else {
            continue;
        };
        if next_key == to {
            return true;
        }
        if next_key == from && is_done_run(next_rec.status) {
            return false;
        }
    }
    false
}

/// Map a raw node id onto the collapsed key that represents it.
pub(super) fn collapse_key(
    raw: &str,
    index: &EnsembleIndex,
    collapsed_nodes: &HashMap<String, Collapsed>,
) -> Option<String> {
    if let Some(ens) = index.by_join.get(raw) {
        return Some(ens.ensemble_id.clone());
    }
    if let Some(ens) = index.by_member.get(raw) {
        return Some(ens.ensemble_id.clone());
    }
    if collapsed_nodes.contains_key(raw) {
        return Some(raw.to_string());
    }
    None
}

/// The entry key: prefers a source node (no incoming edge and at least one
/// outgoing edge), then the lowest-position node with an outgoing edge (so an
/// isolated unreachable node never hijacks a cyclic graph), then the lowest
/// position overall.
pub(super) fn find_entry_key(
    nodes: &HashMap<String, Collapsed>,
    edges: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
    positions: &HashMap<String, i64>,
) -> String {
    let mut incoming: HashSet<&str> = HashSet::new();
    for tos in edges.values() {
        for (tk, _) in tos {
            incoming.insert(tk.as_str());
        }
    }
    let has_outgoing = |k: &str| edges.get(k).is_some_and(|es| !es.is_empty());
    let cmp_keys = |a: &&String, b: &&String| {
        let pa = positions.get(a.as_str()).copied().unwrap_or(i64::MAX);
        let pb = positions.get(b.as_str()).copied().unwrap_or(i64::MAX);
        pa.cmp(&pb).then_with(|| a.cmp(b))
    };
    nodes
        .keys()
        .filter(|k| !incoming.contains(k.as_str()) && has_outgoing(k.as_str()))
        .min_by(cmp_keys)
        .or_else(|| {
            nodes
                .keys()
                .filter(|k| has_outgoing(k.as_str()))
                .min_by(cmp_keys)
        })
        .or_else(|| nodes.keys().min_by(cmp_keys))
        .cloned()
        .unwrap()
}

/// Whether `key` holds `highlighted_node_id` (directly or via an ensemble).
pub(super) fn is_collapsed_highlighted(
    nodes: &HashMap<String, Collapsed>,
    highlighted_node_id: Option<&str>,
    key: &str,
) -> bool {
    if let Some(Collapsed::Ensemble(ens)) = nodes.get(key) {
        return ens
            .members
            .iter()
            .any(|m| Some(m.node_id.as_str()) == highlighted_node_id)
            || highlighted_node_id == Some(ens.join_node_id.as_str());
    }
    highlighted_node_id == Some(key)
}

/// Build the runtime summary map keyed by collapsed key.
pub(super) fn build_runtime_map(
    state: &GraphLiveState,
    collapsed: &HashMap<String, Collapsed<'_>>,
) -> HashMap<String, KeyRuntime> {
    let mut map = HashMap::with_capacity(collapsed.len());
    for (key, entry) in collapsed {
        map.insert(key.clone(), runtime_for_entry(state, entry));
    }
    map
}

fn is_active_status(status: Option<GraphRunStatus>) -> bool {
    matches!(
        status,
        Some(GraphRunStatus::Running | GraphRunStatus::Waiting)
    )
}

fn runtime_for_entry(state: &GraphLiveState, entry: &Collapsed<'_>) -> KeyRuntime {
    match entry {
        Collapsed::Node(node) => {
            let summary = state.node_summaries.get(node.id.as_str());
            let is_current = state.current_node_id.as_deref() == Some(node.id.as_str());
            let status = summary
                .and_then(|s| s.status)
                .or_else(|| is_current.then_some(state.current_node_status).flatten());
            let started_at = summary.and_then(|s| s.started_at).or_else(|| {
                is_current
                    .then_some(state.current_node_started_at)
                    .flatten()
            });
            let rounds = summary
                .map(|s| s.rounds)
                .or_else(|| {
                    is_current
                        .then_some(state.current_node_iteration)
                        .flatten()
                        .map(|n| n.max(0) as usize)
                })
                .unwrap_or(0);
            KeyRuntime {
                status,
                rounds,
                duration_secs: summary.map_or(0, |s| s.duration_secs),
                started_at,
                executed_model: summary.and_then(|s| s.executed_model.clone()),
                last_seq: summary.map(|s| s.last_seq),
                is_active: is_active_status(status),
                active_member: None,
            }
        }
        Collapsed::Ensemble(ens) => runtime_for_ensemble(state, ens),
    }
}

struct MemberFold {
    last_seq: Option<usize>,
    max_rounds: usize,
    max_dur: i64,
    latest_started: Option<DateTime<Utc>>,
    latest_model: Option<String>,
    active_idx: Option<usize>,
    active_status: Option<GraphRunStatus>,
    active_started: Option<DateTime<Utc>>,
    active_model: Option<String>,
    any_fail: bool,
    any_error: bool,
    any_interrupted: bool,
    all_pass: bool,
}

impl MemberFold {
    fn new(non_empty: bool) -> Self {
        Self {
            last_seq: None,
            max_rounds: 0,
            max_dur: 0,
            latest_started: None,
            latest_model: None,
            active_idx: None,
            active_status: None,
            active_started: None,
            active_model: None,
            any_fail: false,
            any_error: false,
            any_interrupted: false,
            all_pass: non_empty,
        }
    }

    fn absorb_member(
        &mut self,
        idx: usize,
        label: &str,
        st: Option<GraphRunStatus>,
        summary: Option<&crate::tui::app::graph_live_state::NodeRunSummary>,
        fallback_started: Option<DateTime<Utc>>,
    ) {
        if let Some(s) = summary {
            if self.last_seq.is_none_or(|cur| s.last_seq > cur) {
                self.last_seq = Some(s.last_seq);
                self.latest_started = s.started_at;
                self.latest_model = s.executed_model.clone().or_else(|| Some(label.to_string()));
            }
            self.max_rounds = self.max_rounds.max(s.rounds);
            self.max_dur = self.max_dur.max(s.duration_secs);
        }
        if is_active_status(st) && self.active_idx.is_none() {
            self.active_idx = Some(idx);
            self.active_status = st;
            self.active_started = summary.and_then(|s| s.started_at).or(fallback_started);
            self.active_model = summary
                .and_then(|s| s.executed_model.clone())
                .or_else(|| Some(label.to_string()));
        }
        match st {
            Some(GraphRunStatus::Pass) => {}
            Some(GraphRunStatus::Fail) => {
                self.any_fail = true;
                self.all_pass = false;
            }
            Some(GraphRunStatus::Error) => {
                self.any_error = true;
                self.all_pass = false;
            }
            Some(GraphRunStatus::Interrupted) => {
                self.any_interrupted = true;
                self.all_pass = false;
            }
            _ => self.all_pass = false,
        }
    }
}

fn runtime_for_ensemble(state: &GraphLiveState, ens: &EnsembleLiveInfo) -> KeyRuntime {
    let mut fold = MemberFold::new(!ens.members.is_empty());
    for (idx, member) in ens.members.iter().enumerate() {
        let summary = state.node_summaries.get(member.node_id.as_str());
        let is_current = state.current_node_id.as_deref() == Some(member.node_id.as_str());
        let st = member
            .status
            .or_else(|| summary.and_then(|s| s.status))
            .or_else(|| is_current.then_some(state.current_node_status).flatten());
        let fallback_started = is_current
            .then_some(state.current_node_started_at)
            .flatten();
        fold.absorb_member(idx, &member.label, st, summary, fallback_started);
    }

    let join_summary = state.node_summaries.get(ens.join_node_id.as_str());
    let join_current = state.current_node_id.as_deref() == Some(ens.join_node_id.as_str());
    if let Some(js) = join_summary {
        if fold.last_seq.is_none_or(|cur| js.last_seq > cur) {
            fold.last_seq = Some(js.last_seq);
        }
        if js.rounds > 0 {
            fold.max_rounds = js.rounds;
        }
        if js.duration_secs > 0 {
            fold.max_dur = js.duration_secs;
        }
    }

    let status = resolve_ensemble_status(
        &fold,
        join_summary.and_then(|s| s.status),
        join_current,
        state.current_node_status,
    );
    KeyRuntime {
        status,
        rounds: fold.max_rounds,
        duration_secs: fold.max_dur,
        started_at: fold.active_started.or(fold.latest_started),
        executed_model: fold.active_model.or(fold.latest_model),
        last_seq: fold.last_seq,
        is_active: is_active_status(status),
        active_member: fold.active_idx.map(|i| (i + 1, ens.members.len())),
    }
}

fn resolve_ensemble_status(
    fold: &MemberFold,
    join_status: Option<GraphRunStatus>,
    join_current: bool,
    current_status: Option<GraphRunStatus>,
) -> Option<GraphRunStatus> {
    if fold.active_status.is_some() {
        fold.active_status
    } else if join_status.is_some() {
        join_status
    } else if join_current && current_status.is_some() {
        current_status
    } else if fold.any_fail {
        Some(GraphRunStatus::Fail)
    } else if fold.any_error {
        Some(GraphRunStatus::Error)
    } else if fold.any_interrupted {
        Some(GraphRunStatus::Interrupted)
    } else if fold.all_pass {
        Some(GraphRunStatus::Pass)
    } else {
        None
    }
}
