//! Main-path layout model for the live graph view.
//!
//! Pure over [`GraphLiveState`] with no `ratatui` dependency. Walks one
//! deterministic main path from the entry node, detects converging
//! `Pass`/`Always` forks, classifies return edges, and partitions every
//! remaining node into `Not taken` (grouped under the exit that reaches it)
//! or `Unreachable`.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::domain::graphs::GraphEdgeCondition;
use crate::tui::app::graph_live_state::GraphLiveState;

pub(super) use super::path_collapse::{
    build_runtime_map, collapse_edges, collapse_key, collapse_nodes, condition_label,
    edge_condition_priority, ensemble_index, find_entry_key, is_collapsed_highlighted, taken_edges,
    Collapsed, KeyRuntime,
};

/// One element along the top-to-bottom main path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PathStep {
    Node(String),
    Fork {
        from: String,
        branches: Vec<Vec<String>>,
        merge: Option<String>,
    },
}

/// A return edge whose target sits at or before its source on the main path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReturnEdge {
    pub(super) from: String,
    pub(super) to: String,
    pub(super) condition: GraphEdgeCondition,
}

/// A non-primary outgoing edge rendered to the right of its source node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ExitEdge {
    pub(super) from: String,
    pub(super) to: String,
    pub(super) condition: GraphEdgeCondition,
    pub(super) is_return: bool,
}

/// Unvisited nodes reached from a specific off-path exit on the main path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NotTakenGroup {
    pub(super) from: String,
    pub(super) exit_target: String,
    pub(super) condition: GraphEdgeCondition,
    pub(super) nodes: Vec<String>,
}

/// Complete, renderer-agnostic description of the graph's main path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GraphPath {
    pub(super) steps: Vec<PathStep>,
    pub(super) path_index: HashMap<String, usize>,
    pub(super) returns: Vec<ReturnEdge>,
    pub(super) exits: HashMap<String, Vec<ExitEdge>>,
    pub(super) not_taken: Vec<NotTakenGroup>,
    pub(super) unreachable: Vec<String>,
    /// Nodes outside the main path reached by >=2 distinct non-self sources
    /// through `Error` edges (regardless of other incoming conditions).
    pub(super) recovery_nodes: Vec<String>,
    /// Collapsed `(from, to, condition)` edges actually taken in `state.node_runs`.
    pub(super) taken_edges: HashSet<(String, String, GraphEdgeCondition)>,
}

pub(super) fn not_taken_group_key(group: &NotTakenGroup) -> String {
    let cond = condition_label(&group.condition).unwrap_or_else(|| "pass".to_string());
    format!("{}:{}:{cond}", group.from, group.exit_target)
}

fn main_path_edge_rank(condition: &GraphEdgeCondition) -> u8 {
    match condition {
        GraphEdgeCondition::Pass => 0,
        GraphEdgeCondition::Always => 1,
        GraphEdgeCondition::Route(_) => 2,
        GraphEdgeCondition::Fail => 3,
        GraphEdgeCondition::Error => 4,
    }
}

/// Deterministic ordered node keys for keyboard navigation: main path nodes
/// top-to-bottom (including fork branches), then `Not taken` groups, then
/// `Unreachable` nodes.
#[cfg(test)]
pub(super) fn ordered_path_keys(path: &GraphPath) -> Vec<String> {
    let mut keys = Vec::new();
    for step in &path.steps {
        match step {
            PathStep::Node(key) => keys.push(key.clone()),
            PathStep::Fork { branches, .. } => {
                for branch in branches {
                    keys.extend(branch.iter().cloned());
                }
            }
        }
    }
    for group in &path.not_taken {
        keys.extend(group.nodes.iter().cloned());
    }
    keys.extend(path.unreachable.iter().cloned());
    keys
}

/// Build the main path, return edges, right-side exits, `Not taken` groups,
/// and `Unreachable` list for `state`.
pub(super) fn build_graph_path(state: &GraphLiveState) -> GraphPath {
    let index = ensemble_index(state);
    let (collapsed, positions) = collapse_nodes(state, &index);
    if collapsed.is_empty() {
        return GraphPath {
            steps: Vec::new(),
            path_index: HashMap::new(),
            returns: Vec::new(),
            exits: HashMap::new(),
            not_taken: Vec::new(),
            unreachable: Vec::new(),
            recovery_nodes: Vec::new(),
            taken_edges: HashSet::new(),
        };
    }

    let edges = collapse_edges(state, &index, &collapsed);
    let runtime = build_runtime_map(state, &collapsed);
    let candidate_recovery = detect_recovery_nodes(&collapsed, &edges, &positions);
    let candidate_set: HashSet<String> = candidate_recovery.iter().cloned().collect();
    let entry = find_entry_key(&collapsed, &edges, &positions);

    let ctx = WalkCtx {
        edges: &edges,
        positions: &positions,
        runtime: &runtime,
        taken_routes: &state.router_taken_routes,
        recovery_set: &candidate_set,
    };

    let mut visited: HashSet<String> = HashSet::new();
    let mut path_index: HashMap<String, usize> = HashMap::new();
    let mut steps: Vec<PathStep> = Vec::new();
    let mut primary_edges: HashSet<(String, String)> = HashSet::new();

    walk_main_path(
        entry,
        &ctx,
        &mut visited,
        &mut path_index,
        &mut steps,
        &mut primary_edges,
    );

    let recovery_nodes: Vec<String> = candidate_recovery
        .into_iter()
        .filter(|k| !path_index.contains_key(k.as_str()))
        .collect();
    let recovery_set: HashSet<String> = recovery_nodes.iter().cloned().collect();
    let taken = taken_edges(state, &index, &collapsed, &edges);

    let (returns, exits) = classify_edges(
        &edges,
        &path_index,
        &primary_edges,
        &positions,
        &recovery_set,
    );
    let (not_taken, unreachable) =
        collect_off_path(&collapsed, &edges, &path_index, &positions, &recovery_set);

    GraphPath {
        steps,
        path_index,
        returns,
        exits,
        not_taken,
        unreachable,
        recovery_nodes,
        taken_edges: taken,
    }
}

struct WalkCtx<'a> {
    edges: &'a HashMap<String, Vec<(String, GraphEdgeCondition)>>,
    positions: &'a HashMap<String, i64>,
    runtime: &'a HashMap<String, KeyRuntime>,
    taken_routes: &'a HashMap<String, String>,
    recovery_set: &'a HashSet<String>,
}

fn record_node(
    key: String,
    visited: &mut HashSet<String>,
    path_index: &mut HashMap<String, usize>,
) {
    let idx = path_index.len();
    visited.insert(key.clone());
    path_index.insert(key, idx);
}

fn walk_main_path(
    start: String,
    ctx: &WalkCtx<'_>,
    visited: &mut HashSet<String>,
    path_index: &mut HashMap<String, usize>,
    steps: &mut Vec<PathStep>,
    primary_edges: &mut HashSet<(String, String)>,
) {
    let mut current = Some(start);
    while let Some(key) = current {
        if visited.contains(&key) {
            break;
        }
        record_node(key.clone(), visited, path_index);
        steps.push(PathStep::Node(key.clone()));

        if let Some((branches, merge)) = try_build_fork(&key, ctx, visited) {
            for branch in &branches {
                if let Some(first) = branch.first() {
                    primary_edges.insert((key.clone(), first.clone()));
                }
                for pair in branch.windows(2) {
                    primary_edges.insert((pair[0].clone(), pair[1].clone()));
                }
                if let Some(last) = branch.last() {
                    primary_edges.insert((last.clone(), merge.clone()));
                }
                for node in branch {
                    record_node(node.clone(), visited, path_index);
                }
            }
            steps.push(PathStep::Fork {
                from: key,
                branches,
                merge: Some(merge.clone()),
            });
            current = Some(merge);
            continue;
        }

        let next = pick_next_target(&key, ctx, visited, None);
        if let Some(ref target) = next {
            primary_edges.insert((key, target.clone()));
        }
        current = next;
    }
}

/// Detect >=2 `Pass`/`Always` edges leaving `from` that reconverge at an
/// earliest unvisited merge node.
fn try_build_fork(
    from: &str,
    ctx: &WalkCtx<'_>,
    visited: &HashSet<String>,
) -> Option<(Vec<Vec<String>>, String)> {
    let outgoing = ctx.edges.get(from)?;
    let mut heads: Vec<String> = Vec::new();
    for (to, cond) in outgoing {
        if matches!(cond, GraphEdgeCondition::Pass | GraphEdgeCondition::Always)
            && !visited.contains(to.as_str())
            && !heads.contains(to)
        {
            heads.push(to.clone());
        }
    }
    if heads.len() < 2 {
        return None;
    }
    heads.sort_by(|a, b| {
        let pa = ctx.positions.get(a.as_str()).copied().unwrap_or(i64::MAX);
        let pb = ctx.positions.get(b.as_str()).copied().unwrap_or(i64::MAX);
        pa.cmp(&pb).then_with(|| a.cmp(b))
    });

    let reach_maps: Vec<HashMap<String, usize>> = heads
        .iter()
        .map(|h| forward_distances(h, ctx.edges, visited))
        .collect();

    let mut candidates: Vec<&String> = reach_maps[0]
        .keys()
        .filter(|cand| {
            !heads.contains(*cand) && reach_maps[1..].iter().all(|m| m.contains_key(*cand))
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by(|a, b| {
        let key_of = |cand: &String| {
            let max_d = reach_maps
                .iter()
                .map(|m| m[cand])
                .max()
                .unwrap_or(usize::MAX);
            let sum_d: usize = reach_maps.iter().map(|m| m[cand]).sum();
            let pos = ctx
                .positions
                .get(cand.as_str())
                .copied()
                .unwrap_or(i64::MAX);
            (max_d, sum_d, pos)
        };
        key_of(a).cmp(&key_of(b)).then_with(|| a.cmp(b))
    });
    let merge = candidates[0].clone();

    let mut claimed: HashSet<String> = visited.clone();
    claimed.insert(merge.clone());
    let mut branches = Vec::with_capacity(heads.len());
    for head in heads {
        if claimed.contains(&head) {
            return None;
        }
        let mut branch = Vec::new();
        let mut cur = Some(head);
        while let Some(node) = cur {
            if node == merge || !claimed.insert(node.clone()) {
                break;
            }
            branch.push(node.clone());
            let reaches_merge = ctx
                .edges
                .get(&node)
                .is_some_and(|es| es.iter().any(|(to, _)| to == &merge));
            if reaches_merge {
                break;
            }
            cur = pick_next_target(&node, ctx, &claimed, Some(&merge));
        }
        if branch.is_empty() {
            return None;
        }
        branches.push(branch);
    }
    Some((branches, merge))
}

fn forward_distances(
    start: &str,
    edges: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
    visited: &HashSet<String>,
) -> HashMap<String, usize> {
    let mut dist = HashMap::new();
    let mut queue = VecDeque::new();
    dist.insert(start.to_string(), 0);
    queue.push_back((start.to_string(), 0usize));

    while let Some((node, d)) = queue.pop_front() {
        let Some(outgoing) = edges.get(&node) else {
            continue;
        };
        let has_non_fail = outgoing.iter().any(|(to, cond)| {
            !visited.contains(to.as_str())
                && !matches!(cond, GraphEdgeCondition::Fail | GraphEdgeCondition::Error)
        });
        for (to, cond) in outgoing {
            if visited.contains(to.as_str()) {
                continue;
            }
            if has_non_fail && matches!(cond, GraphEdgeCondition::Fail | GraphEdgeCondition::Error)
            {
                continue;
            }
            if !dist.contains_key(to.as_str()) {
                dist.insert(to.clone(), d + 1);
                queue.push_back((to.clone(), d + 1));
            }
        }
    }
    dist
}

/// Pick the next main-path node from `from`:
/// taken route -> active run -> latest run (`last_seq`) -> Pass -> Always ->
/// Route (longest DAG way to the end) -> position -> key.
/// `Fail`/`Error` edges are only considered when no other forward edge exists.
fn pick_next_target(
    from: &str,
    ctx: &WalkCtx<'_>,
    blocked: &HashSet<String>,
    stop_before: Option<&str>,
) -> Option<String> {
    let outgoing = ctx.edges.get(from)?;
    let unvisited: Vec<&(String, GraphEdgeCondition)> = outgoing
        .iter()
        .filter(|(to, cond)| {
            !(matches!(cond, GraphEdgeCondition::Error) && ctx.recovery_set.contains(to.as_str()))
        })
        .filter(|(to, _)| !blocked.contains(to.as_str()) || stop_before == Some(to.as_str()))
        .collect();
    if unvisited.is_empty() {
        return None;
    }

    let non_fail: Vec<&(String, GraphEdgeCondition)> = unvisited
        .iter()
        .copied()
        .filter(|(_, cond)| !matches!(cond, GraphEdgeCondition::Fail | GraphEdgeCondition::Error))
        .collect();
    let candidates = if non_fail.is_empty() {
        unvisited
    } else {
        non_fail
    };

    let taken_route = ctx.taken_routes.get(from).map(String::as_str);
    candidates.into_iter()
        .min_by_key(|(to, cond)| {
            let is_taken = matches!(cond, GraphEdgeCondition::Route(label) if Some(label.as_str()) == taken_route);
            let (has_active, max_seq) = branch_run_rank(to, ctx.edges, ctx.runtime, blocked);
            let kind_rank = main_path_edge_rank(cond);
            let dag_len = longest_dag_len(to, ctx.edges, blocked);
            let pos = ctx.positions.get(to.as_str()).copied().unwrap_or(i64::MAX);
            (
                !is_taken,
                !has_active,
                std::cmp::Reverse(max_seq),
                kind_rank,
                std::cmp::Reverse(dag_len),
                pos,
                to.as_str(),
            )
        })
        .map(|(to, _)| to.clone())
}

fn branch_run_rank(
    start: &str,
    edges: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
    runtime: &HashMap<String, KeyRuntime>,
    blocked: &HashSet<String>,
) -> (bool, Option<usize>) {
    if blocked.contains(start) {
        return (false, None);
    }
    let mut seen: HashSet<&str> = HashSet::new();
    let mut queue = VecDeque::new();
    seen.insert(start);
    queue.push_back(start);

    let mut active = false;
    let mut max_seq: Option<usize> = None;
    while let Some(node) = queue.pop_front() {
        if let Some(rt) = runtime.get(node) {
            if rt.is_active {
                active = true;
            }
            if let Some(seq) = rt.last_seq {
                max_seq = Some(max_seq.map_or(seq, |cur| cur.max(seq)));
            }
        }
        let Some(outgoing) = edges.get(node) else {
            continue;
        };
        for (to, cond) in outgoing {
            if matches!(cond, GraphEdgeCondition::Fail | GraphEdgeCondition::Error) {
                continue;
            }
            if !blocked.contains(to.as_str()) && seen.insert(to.as_str()) {
                queue.push_back(to.as_str());
            }
        }
    }
    (active, max_seq)
}

fn longest_dag_len(
    start: &str,
    edges: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
    blocked: &HashSet<String>,
) -> usize {
    if blocked.contains(start) {
        return 0;
    }
    let mut memo: HashMap<String, usize> = HashMap::new();
    let mut stack: HashSet<String> = HashSet::new();
    dag_dfs(start, edges, blocked, &mut stack, &mut memo)
}

fn dag_dfs(
    node: &str,
    edges: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
    blocked: &HashSet<String>,
    stack: &mut HashSet<String>,
    memo: &mut HashMap<String, usize>,
) -> usize {
    if let Some(&cached) = memo.get(node) {
        return cached;
    }
    if !stack.insert(node.to_string()) {
        return 0;
    }
    let mut best = 1usize;
    if let Some(outgoing) = edges.get(node) {
        for (to, cond) in outgoing {
            if blocked.contains(to.as_str())
                || matches!(cond, GraphEdgeCondition::Fail | GraphEdgeCondition::Error)
            {
                continue;
            }
            let len = 1 + dag_dfs(to, edges, blocked, stack, memo);
            if len > best {
                best = len;
            }
        }
    }
    stack.remove(node);
    memo.insert(node.to_string(), best);
    best
}

fn detect_recovery_nodes(
    collapsed: &HashMap<String, Collapsed<'_>>,
    edges: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
    positions: &HashMap<String, i64>,
) -> Vec<String> {
    let mut error_sources: HashMap<&str, HashSet<&str>> = HashMap::new();
    for (from, outgoing) in edges {
        for (to, cond) in outgoing {
            if from == to {
                continue;
            }
            if matches!(cond, GraphEdgeCondition::Error) {
                error_sources
                    .entry(to.as_str())
                    .or_default()
                    .insert(from.as_str());
            }
        }
    }
    let mut recovery: Vec<String> = collapsed
        .keys()
        .filter(|k| {
            error_sources
                .get(k.as_str())
                .is_some_and(|sources| sources.len() >= 2)
        })
        .cloned()
        .collect();
    recovery.sort_by(|a, b| {
        let pa = positions.get(a.as_str()).copied().unwrap_or(i64::MAX);
        let pb = positions.get(b.as_str()).copied().unwrap_or(i64::MAX);
        pa.cmp(&pb).then_with(|| a.cmp(b))
    });
    recovery
}

fn classify_edges(
    edges: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
    path_index: &HashMap<String, usize>,
    primary_edges: &HashSet<(String, String)>,
    positions: &HashMap<String, i64>,
    recovery_set: &HashSet<String>,
) -> (Vec<ReturnEdge>, HashMap<String, Vec<ExitEdge>>) {
    let mut returns = Vec::new();
    let mut exits: HashMap<String, Vec<ExitEdge>> = HashMap::new();

    for (from, outgoing) in edges {
        let Some(&from_idx) = path_index.get(from.as_str()) else {
            continue;
        };
        for (to, cond) in outgoing {
            if primary_edges.contains(&(from.clone(), to.clone())) {
                continue;
            }
            if matches!(cond, GraphEdgeCondition::Error) && recovery_set.contains(to.as_str()) {
                continue;
            }
            let is_return = path_index
                .get(to.as_str())
                .is_some_and(|&to_idx| to_idx <= from_idx);
            if is_return {
                returns.push(ReturnEdge {
                    from: from.clone(),
                    to: to.clone(),
                    condition: cond.clone(),
                });
            }
            exits.entry(from.clone()).or_default().push(ExitEdge {
                from: from.clone(),
                to: to.clone(),
                condition: cond.clone(),
                is_return,
            });
        }
    }

    returns.sort_by_key(|r| {
        (
            path_index
                .get(r.from.as_str())
                .copied()
                .unwrap_or(usize::MAX),
            path_index.get(r.to.as_str()).copied().unwrap_or(usize::MAX),
            edge_condition_priority(&r.condition),
        )
    });
    for list in exits.values_mut() {
        list.sort_by_key(|e| {
            (
                edge_condition_priority(&e.condition),
                positions.get(e.to.as_str()).copied().unwrap_or(i64::MAX),
                e.to.clone(),
            )
        });
    }
    (returns, exits)
}

fn collect_off_path(
    collapsed: &HashMap<String, Collapsed<'_>>,
    edges: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
    path_index: &HashMap<String, usize>,
    positions: &HashMap<String, i64>,
    recovery_set: &HashSet<String>,
) -> (Vec<NotTakenGroup>, Vec<String>) {
    let mut accounted: HashSet<String> = path_index.keys().cloned().collect();
    accounted.extend(recovery_set.iter().cloned());
    let mut ordered_path: Vec<(&String, usize)> = path_index.iter().map(|(k, &i)| (k, i)).collect();
    ordered_path.sort_by_key(|&(_, i)| i);

    let mut not_taken = Vec::new();
    for (from, _) in ordered_path {
        let Some(outgoing) = edges.get(from.as_str()) else {
            continue;
        };
        for (target, cond) in outgoing {
            if accounted.contains(target.as_str()) {
                continue;
            }
            let group_nodes = bfs_unaccounted(target, edges, positions, &mut accounted);
            if !group_nodes.is_empty() {
                not_taken.push(NotTakenGroup {
                    from: from.clone(),
                    exit_target: target.clone(),
                    condition: cond.clone(),
                    nodes: group_nodes,
                });
            }
        }
    }

    let mut unreachable: Vec<String> = collapsed
        .keys()
        .filter(|k| !accounted.contains(k.as_str()))
        .cloned()
        .collect();
    unreachable.sort_by(|a, b| {
        let pa = positions.get(a.as_str()).copied().unwrap_or(i64::MAX);
        let pb = positions.get(b.as_str()).copied().unwrap_or(i64::MAX);
        pa.cmp(&pb).then_with(|| a.cmp(b))
    });
    (not_taken, unreachable)
}

fn bfs_unaccounted(
    start: &str,
    edges: &HashMap<String, Vec<(String, GraphEdgeCondition)>>,
    positions: &HashMap<String, i64>,
    accounted: &mut HashSet<String>,
) -> Vec<String> {
    let mut group = Vec::new();
    let mut queue = VecDeque::new();
    if !accounted.insert(start.to_string()) {
        return group;
    }
    queue.push_back(start.to_string());

    while let Some(node) = queue.pop_front() {
        group.push(node.clone());
        let Some(outgoing) = edges.get(&node) else {
            continue;
        };
        let mut nexts: Vec<&String> = outgoing
            .iter()
            .map(|(to, _)| to)
            .filter(|to| !accounted.contains(to.as_str()))
            .collect();
        nexts.sort_by(|a, b| {
            let pa = positions.get(a.as_str()).copied().unwrap_or(i64::MAX);
            let pb = positions.get(b.as_str()).copied().unwrap_or(i64::MAX);
            pa.cmp(&pb).then_with(|| a.cmp(b))
        });
        for to in nexts {
            if accounted.insert(to.clone()) {
                queue.push_back(to.clone());
            }
        }
    }
    group
}
