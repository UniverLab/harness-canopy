//! The expected path a spec run takes through a graph — the denominator and
//! ordering behind the graph card's node-level progress bar. Pure: it reads
//! node ids, kinds, edge conditions, ensemble collapses and the router
//! routes already chosen in this spec run. It never touches the database;
//! the card data layer fetches [`GraphShape`] and the chosen routes.

use std::collections::{HashMap, HashSet};

use crate::domain::graphs::{
    resolve_router_axes, GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, RouterFanout,
};

/// Everything [`expected_path`] needs, already fetched: the effective
/// graph's nodes and edges plus the ensemble member → join collapses that
/// make a whole ensemble count as its join alone.
pub(crate) struct GraphShape {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    /// Ensemble member node id → its join node id.
    pub ensemble_collapses: HashMap<String, String>,
}

/// One followed outgoing edge after ensemble collapse: `to` is the
/// retargeted destination (a member's join), `condition` the original's.
struct CollapsedEdge<'a> {
    to: &'a str,
    condition: &'a GraphEdgeCondition,
}

/// A wired `Router(subset|all)` converging on one structured `Join`: the
/// router, every branch node once, and the join.
#[derive(Clone)]
struct BlockInfo {
    join: String,
    members: Vec<String>,
}

/// The next cursor step from one node.
enum Step {
    End,
    Node(String),
    Block(BlockInfo),
}

struct PathCtx<'a> {
    shape: &'a GraphShape,
    chosen_routes: &'a HashMap<String, String>,
    node_by_id: HashMap<&'a str, &'a GraphNode>,
    /// Followed (`pass`/`always`/`route`) edges by source, declaration order.
    followed: HashMap<&'a str, Vec<CollapsedEdge<'a>>>,
    /// Every collapsed edge target, any condition — the engine's
    /// "has an incoming edge" rule for finding the entry node.
    incoming: HashSet<&'a str>,
    /// Ensemble member ids: never path nodes themselves.
    members: HashSet<&'a str>,
    /// Ensemble-owned join ids: interior to an ensemble, so a parallel
    /// block's walk passes through them instead of ending on them.
    ensemble_joins: HashSet<&'a str>,
    blocks: HashMap<String, Option<BlockInfo>>,
    remaining: HashMap<String, usize>,
    visiting: HashSet<String>,
}

/// The nodes a spec is expected to pass through, in order. `total` for the
/// card bar is `path.len()`.
pub(crate) fn expected_path(
    shape: &GraphShape,
    chosen_routes: &HashMap<String, String>,
) -> Vec<String> {
    let mut ctx = PathCtx::new(shape, chosen_routes);
    let Some(entry) = ctx.entry_node() else {
        return Vec::new();
    };
    let mut path = Vec::new();
    let mut seen = HashSet::new();
    let mut cur = entry;
    loop {
        if !seen.insert(cur.clone()) {
            break;
        }
        path.push(cur.clone());
        match ctx.step(&cur) {
            Step::End => break,
            Step::Node(next) => cur = next,
            Step::Block(block) => {
                for member in &block.members {
                    if seen.insert(member.clone()) {
                        path.push(member.clone());
                    }
                }
                cur = block.join;
            }
        }
    }
    path
}

impl<'a> PathCtx<'a> {
    fn new(shape: &'a GraphShape, chosen_routes: &'a HashMap<String, String>) -> Self {
        let node_by_id = shape
            .nodes
            .iter()
            .map(|node| (node.id.as_str(), node))
            .collect();
        let members: HashSet<&str> = shape
            .ensemble_collapses
            .keys()
            .map(String::as_str)
            .collect();
        let ensemble_joins: HashSet<&str> = shape
            .ensemble_collapses
            .values()
            .map(String::as_str)
            .collect();
        let (followed, incoming) = collapse_edges(shape, &members);
        Self {
            shape,
            chosen_routes,
            node_by_id,
            followed,
            incoming,
            members,
            ensemble_joins,
            blocks: HashMap::new(),
            remaining: HashMap::new(),
            visiting: HashSet::new(),
        }
    }

    /// The start node: the no-incoming node with the lowest position, else
    /// (every node has an incoming edge — a pure retry cycle) the lowest
    /// position overall. Never fails on an unusual graph.
    fn entry_node(&self) -> Option<String> {
        let eligible: Vec<&GraphNode> = self
            .shape
            .nodes
            .iter()
            .filter(|node| !self.members.contains(node.id.as_str()))
            .collect();
        eligible
            .iter()
            .filter(|node| !self.incoming.contains(node.id.as_str()))
            .min_by_key(|node| node.position)
            .or_else(|| eligible.iter().min_by_key(|node| node.position))
            .map(|node| node.id.clone())
    }

    /// What follows `id` on the expected path.
    fn step(&mut self, id: &str) -> Step {
        let Some(&node) = self.node_by_id.get(id) else {
            return Step::End;
        };
        if node.kind == GraphNodeKind::Router {
            if let Some(route) = self.chosen_routes.get(id).cloned() {
                return self.route_step(id, &route);
            }
            if let Some(block) = self.block_info(id) {
                return Step::Block(block);
            }
        }
        self.longest_step(id)
    }

    /// A router whose route is already chosen follows that route only.
    fn route_step(&mut self, id: &str, route: &str) -> Step {
        let targets: Vec<String> = self
            .followed
            .get(id)
            .map(|edges| {
                edges
                    .iter()
                    .filter(|edge| edge.condition.route_label() == Some(route))
                    .map(|edge| edge.to.to_string())
                    .collect()
            })
            .unwrap_or_default();
        match self.best_target(&targets) {
            Some(target) => Step::Node(target),
            None => Step::End,
        }
    }

    /// Any other node — including a router not yet reached — follows the
    /// outgoing edge whose target has the longest remaining path, so the
    /// total can only shrink as routes are chosen.
    fn longest_step(&mut self, id: &str) -> Step {
        let targets: Vec<String> = self
            .followed
            .get(id)
            .map(|edges| edges.iter().map(|edge| edge.to.to_string()).collect())
            .unwrap_or_default();
        match self.best_target(&targets) {
            Some(target) => Step::Node(target),
            None => Step::End,
        }
    }

    /// The candidate target with the longest remaining path; ties keep the
    /// first declared edge.
    fn best_target(&mut self, targets: &[String]) -> Option<String> {
        let mut best: Option<(usize, &str)> = None;
        for target in targets {
            if !self.node_by_id.contains_key(target.as_str()) {
                continue;
            }
            let len = self.remaining_len(target);
            if best.is_none_or(|(best_len, _)| len > best_len) {
                best = Some((len, target.as_str()));
            }
        }
        best.map(|(_, target)| target.to_string())
    }

    /// Nodes remaining on the expected path starting at `id`, `id` included.
    /// Memoized; a back edge into the active stack counts as zero so pass-edge
    /// cycles terminate.
    fn remaining_len(&mut self, id: &str) -> usize {
        if let Some(&len) = self.remaining.get(id) {
            return len;
        }
        if !self.visiting.insert(id.to_string()) {
            return 0;
        }
        let inner = match self.step(id) {
            Step::End => 0,
            Step::Node(next) => self.remaining_len(&next),
            Step::Block(block) => block.members.len() + self.remaining_len(&block.join),
        };
        self.visiting.remove(id);
        let len = 1 + inner;
        self.remaining.insert(id.to_string(), len);
        len
    }

    /// The structured parallel block `id` opens, memoized: `Some` only for an
    /// unchosen-position `Router(subset|all)` whose every route converges on
    /// exactly one non-ensemble `Join`.
    fn block_info(&mut self, id: &str) -> Option<BlockInfo> {
        if let Some(cached) = self.blocks.get(id) {
            return cached.clone();
        }
        let info = self.compute_block(id);
        self.blocks.insert(id.to_string(), info.clone());
        info
    }

    fn compute_block(&self, id: &str) -> Option<BlockInfo> {
        let node = self.node_by_id.get(id).copied()?;
        if node.kind != GraphNodeKind::Router {
            return None;
        }
        let (_, fanout) = resolve_router_axes(&node.config).ok()?;
        if fanout != RouterFanout::Subset && fanout != RouterFanout::All {
            return None;
        }
        let targets = self.route_targets(id);
        if targets.is_empty() {
            return None;
        }
        let join = self.converged_join(&targets)?;
        let members = self.branch_members(&targets, &join);
        Some(BlockInfo { join, members })
    }

    /// Deduped targets of `id`'s `route`-conditioned followed edges.
    fn route_targets(&self, id: &str) -> Vec<String> {
        let mut targets: Vec<String> = Vec::new();
        for edge in self.followed.get(id).into_iter().flatten() {
            if edge.condition.route_label().is_some()
                && !targets.iter().any(|t| t.as_str() == edge.to)
            {
                targets.push(edge.to.to_string());
            }
        }
        targets
    }

    /// The single non-ensemble `Join` every route target reaches, or `None`
    /// when any branch dead-ends, diverges, or reaches several joins.
    fn converged_join(&self, targets: &[String]) -> Option<String> {
        let mut join: Option<String> = None;
        for target in targets {
            let joins = self.branch_joins(target);
            if joins.len() != 1 {
                return None;
            }
            let only = joins.into_iter().next().expect("len checked");
            match &join {
                None => join = Some(only),
                Some(existing) if *existing == only => {}
                Some(_) => return None,
            }
        }
        join
    }

    /// Every non-ensemble `Join` reachable from `start` over followed edges.
    fn branch_joins(&self, start: &str) -> HashSet<String> {
        let mut joins = HashSet::new();
        let mut seen = HashSet::new();
        let mut stack = vec![start.to_string()];
        while let Some(id) = stack.pop() {
            let Some(node) = self.node_by_id.get(id.as_str()).copied() else {
                continue;
            };
            if node.kind == GraphNodeKind::Join && !self.ensemble_joins.contains(id.as_str()) {
                joins.insert(id);
                continue;
            }
            if !seen.insert(id.clone()) {
                continue;
            }
            push_followed(&self.followed, &self.node_by_id, &id, &mut stack);
        }
        joins
    }

    /// Branch nodes between the route targets and the join, each counted
    /// once, in first-visit order. The join itself is not a member.
    fn branch_members(&self, targets: &[String], join: &str) -> Vec<String> {
        let mut members = Vec::new();
        let mut seen = HashSet::new();
        for target in targets {
            let mut stack = vec![target.clone()];
            while let Some(id) = stack.pop() {
                if id == join || !self.node_by_id.contains_key(id.as_str()) {
                    continue;
                }
                if !seen.insert(id.clone()) {
                    continue;
                }
                members.push(id.clone());
                push_followed(&self.followed, &self.node_by_id, &id, &mut stack);
            }
        }
        members
    }
}

/// Whether an edge condition is on the expected path: `fail` and `error`
/// edges are never followed, so retry loops, the Resilience node and the
/// Human verdict node stay off it.
fn is_followed(condition: &GraphEdgeCondition) -> bool {
    matches!(
        condition,
        GraphEdgeCondition::Pass | GraphEdgeCondition::Always | GraphEdgeCondition::Route(_)
    )
}

/// Collapse ensemble members out of the edge list: an edge into a member is
/// retargeted to its join, member-sourced edges are dropped (the join's own
/// out-edges carry the path onward). Returns the followed-edge adjacency and
/// the all-conditions incoming set used for entry detection.
fn collapse_edges<'a>(
    shape: &'a GraphShape,
    members: &HashSet<&'a str>,
) -> (HashMap<&'a str, Vec<CollapsedEdge<'a>>>, HashSet<&'a str>) {
    let mut followed: HashMap<&'a str, Vec<CollapsedEdge<'a>>> = HashMap::new();
    let mut incoming = HashSet::new();
    for edge in &shape.edges {
        if members.contains(edge.from_node.as_str()) {
            continue;
        }
        let to = shape
            .ensemble_collapses
            .get(&edge.to_node)
            .map(String::as_str)
            .unwrap_or(edge.to_node.as_str());
        incoming.insert(to);
        if is_followed(&edge.condition) {
            followed
                .entry(edge.from_node.as_str())
                .or_default()
                .push(CollapsedEdge {
                    to,
                    condition: &edge.condition,
                });
        }
    }
    (followed, incoming)
}

/// Push `id`'s followed targets onto `stack` in reverse declaration order,
/// so popping visits them in order. Unknown targets are skipped.
fn push_followed<'a>(
    followed: &HashMap<&'a str, Vec<CollapsedEdge<'a>>>,
    node_by_id: &HashMap<&'a str, &'a GraphNode>,
    id: &str,
    stack: &mut Vec<String>,
) {
    let Some(edges) = followed.get(id) else {
        return;
    };
    for edge in edges.iter().rev() {
        if node_by_id.contains_key(edge.to) {
            stack.push(edge.to.to_string());
        }
    }
}
