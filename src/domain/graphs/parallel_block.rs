//! Structured parallel fan-out and deterministic convergence: the
//! topology half of `Router(subset|all) ↔ Join`. Config parsing for
//! user-authored [`GraphNodeKind::Join`] nodes
//! ([`validate_structured_join_config`]) and the paired-block validator
//! ([`validate_parallel_blocks`]) live here so `router.rs`,
//! `handler_nodes.rs`, and the daemon validation module stay within their
//! size caps.
//! Execution of `subset|all ↔ Join` belongs to the follow-up execution spec;
//! this module only validates structure.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::ensembles::EnsembleDetails;
use super::router::{resolve_router_axes, RouterFanout};
use super::{GraphEdge, GraphNode, GraphNodeKind};

/// The values a structured join's optional `policy` field may take. Absent
/// means `"all"`.
pub const JOIN_POLICIES: &[&str] = &["all", "quorum", "race", "best_effort"];

/// The values a structured join's optional `output` field may take. Absent
/// means `"winner"` for `race`, `"collect"` for every other policy.
pub const JOIN_OUTPUTS: &[&str] = &["collect", "winner"];

/// Every config key a user-authored (structured, non-ensemble) `join` node
/// is read for. Returned by `allowed_config_keys` so unknown keys —
/// `platform`, `model`, `cli`, `crew`, `prompt_template`, `command`,
/// `mutex`, `commit_rights` — are refused the same way as any other kind.
pub(crate) const JOIN_CONFIG_KEYS: &[&str] = &["policy", "min_pass", "fail_fast", "output"];

/// How a structured join converges its branches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinPolicy {
    All,
    Quorum,
    Race,
    BestEffort,
}

/// What a structured join emits downstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinOutputMode {
    Collect,
    Winner,
}

/// A parsed user-authored `join` config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuredJoinConfig {
    pub policy: JoinPolicy,
    pub min_pass: Option<usize>,
    pub fail_fast: bool,
    pub output: JoinOutputMode,
}

impl JoinPolicy {
    /// The config string for this policy.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Quorum => "quorum",
            Self::Race => "race",
            Self::BestEffort => "best_effort",
        }
    }
}

/// One validated fan-out/converge unit: a wired `Router(subset|all)` whose
/// branch subgraph converges exclusively onto one structured `Join`.
#[derive(Debug, Clone)]
pub struct ParallelBlock {
    pub router_id: String,
    pub join_id: String,
    /// The router's declared route labels.
    pub branch_routes: Vec<String>,
    /// Every node reachable from the router's route targets before the join.
    pub member_node_ids: HashSet<String>,
}

/// Parse and validate a user-authored `join` config: policy default and
/// refusals, `min_pass` required exactly on `quorum`, `fail_fast` defaults
/// and `race`/`best_effort` rules, `output` defaults and the
/// `winner`-only-on-`race` rule.
pub fn validate_structured_join_config(config: &Value) -> Result<StructuredJoinConfig, String> {
    let map = config.as_object().ok_or_else(|| {
        "Graph node config must be a JSON object. Pass an object rather than a JSON-encoded string."
            .to_string()
    })?;
    let policy = match map.get("policy") {
        None => JoinPolicy::All,
        Some(Value::String(value)) if value == "all" => JoinPolicy::All,
        Some(Value::String(value)) if value == "quorum" => JoinPolicy::Quorum,
        Some(Value::String(value)) if value == "race" => JoinPolicy::Race,
        Some(Value::String(value)) if value == "best_effort" => JoinPolicy::BestEffort,
        Some(Value::String(value)) => {
            return Err(format!(
                "Join config field 'policy' has unknown value '{value}'. Valid values: {}.",
                JOIN_POLICIES.join(", ")
            ));
        }
        Some(_) => {
            return Err(format!(
                "Join config field 'policy' must be a string. Valid values: {}.",
                JOIN_POLICIES.join(", ")
            ));
        }
    };
    let min_pass = parse_join_min_pass(map, policy)?;
    let fail_fast = parse_join_fail_fast(map, policy)?;
    let output = parse_join_output(map, policy)?;
    Ok(StructuredJoinConfig {
        policy,
        min_pass,
        fail_fast,
        output,
    })
}

/// `min_pass`: required integer `>= 1` exactly on `quorum`, refused
/// everywhere else.
fn parse_join_min_pass(
    map: &serde_json::Map<String, Value>,
    policy: JoinPolicy,
) -> Result<Option<usize>, String> {
    match map.get("min_pass") {
        None => {
            if policy == JoinPolicy::Quorum {
                return Err(
                    "Join config field 'min_pass' is required when policy is 'quorum'.".to_string(),
                );
            }
            Ok(None)
        }
        Some(raw) => {
            if policy != JoinPolicy::Quorum {
                return Err(format!(
                    "Join config field 'min_pass' applies to policy 'quorum' only; remove it for policy '{}'.",
                    policy.as_str()
                ));
            }
            let value = raw.as_u64().ok_or_else(|| {
                "Join config field 'min_pass' must be an integer of at least 1.".to_string()
            })?;
            if value < 1 {
                return Err(
                    "Join config field 'min_pass' must be an integer of at least 1.".to_string(),
                );
            }
            Ok(Some(value as usize))
        }
    }
}

/// `fail_fast`: defaults to `true` except `false` on `best_effort`;
/// `race` must fail fast, `best_effort` must not.
fn parse_join_fail_fast(
    map: &serde_json::Map<String, Value>,
    policy: JoinPolicy,
) -> Result<bool, String> {
    match map.get("fail_fast") {
        None => Ok(policy != JoinPolicy::BestEffort),
        Some(Value::Bool(value)) => {
            if policy == JoinPolicy::Race && !value {
                return Err(
                    "Join config field 'fail_fast' must be true when policy is 'race'.".to_string(),
                );
            }
            if policy == JoinPolicy::BestEffort && *value {
                return Err(
                    "Join config field 'fail_fast' must be false when policy is 'best_effort'."
                        .to_string(),
                );
            }
            Ok(*value)
        }
        Some(_) => Err("Join config field 'fail_fast' must be a boolean.".to_string()),
    }
}

/// `output`: defaults to `winner` on `race`, `collect` elsewhere;
/// `winner` is refused off `race`.
fn parse_join_output(
    map: &serde_json::Map<String, Value>,
    policy: JoinPolicy,
) -> Result<JoinOutputMode, String> {
    match map.get("output") {
        None => Ok(if policy == JoinPolicy::Race {
            super::JoinOutputMode::Winner
        } else {
            super::JoinOutputMode::Collect
        }),
        Some(Value::String(value)) if value == "collect" => Ok(super::JoinOutputMode::Collect),
        Some(Value::String(value)) if value == "winner" => {
            if policy != JoinPolicy::Race {
                return Err(format!(
                    "Join config field 'output' value 'winner' applies to policy 'race' only, not '{}'.",
                    policy.as_str()
                ));
            }
            Ok(JoinOutputMode::Winner)
        }
        Some(Value::String(value)) => Err(format!(
            "Join config field 'output' has unknown value '{value}'. Valid values: {}.",
            JOIN_OUTPUTS.join(", ")
        )),
        Some(_) => Err(format!(
            "Join config field 'output' must be a string. Valid values: {}.",
            JOIN_OUTPUTS.join(", ")
        )),
    }
}

/// Whether `id` names an engine-managed ensemble quorum in this graph.
fn is_ensemble_join(id: &str, owned_joins: &HashSet<&str>) -> bool {
    owned_joins.contains(id)
}

/// The declared route labels of a fan-out router's config.
fn fanout_route_labels(config: &Value) -> Result<Vec<String>, String> {
    router_declared_route_labels(config)
}

/// The declared route labels of any router config: every entry needs a
/// non-empty `label`. Shared by the parallel-block validator and
/// document-level edge validation.
pub fn router_declared_route_labels(config: &Value) -> Result<Vec<String>, String> {
    let map = config.as_object().ok_or_else(|| {
        "Graph node config must be a JSON object. Pass an object rather than a JSON-encoded string."
            .to_string()
    })?;
    let routes = map.get("routes").ok_or_else(|| {
        "Graph node config for kind 'router' must include a 'routes' array.".to_string()
    })?;
    let array = routes
        .as_array()
        .ok_or_else(|| "Graph node config field 'routes' must be an array.".to_string())?;
    array
        .iter()
        .map(|entry| {
            entry
                .as_object()
                .and_then(|obj| obj.get("label"))
                .and_then(Value::as_str)
                .filter(|label| !label.trim().is_empty())
                .map(str::to_string)
                .ok_or_else(|| "Every router route must have a non-empty label.".to_string())
        })
        .collect()
}

/// Validate every structured-concurrency block in one graph: each wired
/// `Router(subset|all)` converges exclusively onto one paired structured
/// `Join`, every structured `Join` is paired exactly once, and each branch
/// subgraph carries no escaping edges, no external entries, no approval
/// nodes, no nested parallel routers/joins, no commits, and a quorum bound
/// within the router's route count.
pub fn validate_parallel_blocks(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    ensembles: &[EnsembleDetails],
) -> Result<Vec<ParallelBlock>, String> {
    let owned_joins: HashSet<&str> = ensembles
        .iter()
        .map(|details| details.ensemble.join_node_id.as_str())
        .collect();
    let node_by_id: HashMap<&str, &GraphNode> =
        nodes.iter().map(|node| (node.id.as_str(), node)).collect();
    let mut join_to_router: HashMap<String, String> = HashMap::new();
    let mut blocks = Vec::new();
    for node in nodes {
        if node.kind != GraphNodeKind::Router {
            continue;
        }
        let (_, fanout) = resolve_router_axes(&node.config)?;
        if fanout != RouterFanout::Subset && fanout != RouterFanout::All {
            continue;
        }
        let routes = fanout_route_labels(&node.config)?;
        let route_edges: Vec<&GraphEdge> = edges
            .iter()
            .filter(|edge| edge.from_node == node.id && edge.condition.route_label().is_some())
            .collect();
        if route_edges.is_empty() {
            continue;
        }
        require_exact_route_coverage(&routes, &route_edges)?;
        let (block, region) =
            converge_router_block(node, &routes, &route_edges, nodes, edges, &owned_joins)?;
        check_branch_members(&region, &node_by_id)?;
        check_branch_edges(&block, edges)?;
        check_branch_commit_rights(&region, nodes, ensembles)?;
        check_quorum_bound(&block, &node_by_id)?;
        if let Some(existing) = join_to_router.get(&block.join_id) {
            return Err(format!(
                "Join node '{}' is paired with two parallel routers ('{existing}' and '{}'); one Join converges exactly one Router(subset|all).",
                block.join_id, node.id
            ));
        }
        join_to_router.insert(block.join_id.clone(), node.id.clone());
        blocks.push(block);
    }
    // An edgeless graph is authoring-in-progress (import/export of a lone
    // structured Join with no edges yet): the orphan pairing rule applies
    // once edges exist, and at launch/validate time.
    if !edges.is_empty() {
        for node in nodes {
            if node.kind != GraphNodeKind::Join || is_ensemble_join(&node.id, &owned_joins) {
                continue;
            }
            if !join_to_router.contains_key(&node.id) {
                return Err(format!(
                    "Join node '{}' is not paired with any Router(subset|all); every structured Join must converge exactly one parallel router.",
                    node.id
                ));
            }
        }
    }
    Ok(blocks)
}

/// IDs of structured joins that converge a wired `Router(subset|all)` in
/// this graph: the orphan-join exemption behind CB52 reporting
/// (`Database::list_*_orphan_join_nodes`, `graph get`'s
/// `orphan_join_warnings`, `graph_control` preflight, `canopy doctor`).
/// Lenient where [`validate_parallel_blocks`] is strict — a paired join is
/// returned even when an unrelated join elsewhere in the graph is
/// genuinely orphaned — but agrees with it on what counts as paired: one
/// `Router(subset|all)` (resolved through [`resolve_router_axes`] and
/// [`RouterFanout`]) whose every route target reaches exactly one shared
/// structured join.
pub fn paired_structured_join_ids(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    ensembles: &[EnsembleDetails],
) -> HashSet<String> {
    let owned_joins: HashSet<&str> = ensembles
        .iter()
        .map(|details| details.ensemble.join_node_id.as_str())
        .collect();
    let node_by_id: HashMap<&str, &GraphNode> =
        nodes.iter().map(|node| (node.id.as_str(), node)).collect();
    let mut paired = HashSet::new();
    for node in nodes {
        if node.kind != GraphNodeKind::Router {
            continue;
        }
        let Ok((_, fanout)) = resolve_router_axes(&node.config) else {
            continue;
        };
        if fanout != RouterFanout::Subset && fanout != RouterFanout::All {
            continue;
        }
        let route_edges: Vec<&GraphEdge> = edges
            .iter()
            .filter(|edge| edge.from_node == node.id && edge.condition.route_label().is_some())
            .collect();
        if route_edges.is_empty() {
            continue;
        }
        let mut shared: Option<HashSet<String>> = None;
        let mut converges = true;
        for edge in &route_edges {
            let mut members = HashSet::new();
            let mut joins = HashSet::new();
            walk_branch(
                &edge.to_node,
                edges,
                &node_by_id,
                &owned_joins,
                &mut members,
                &mut joins,
            );
            match &mut shared {
                None => shared = Some(joins),
                Some(first) => {
                    if *first != joins {
                        converges = false;
                        break;
                    }
                }
            }
        }
        // Every route target reaches the same single join: paired.
        if converges {
            if let Some(joins) = shared {
                if joins.len() == 1 {
                    paired.extend(joins);
                }
            }
        }
    }
    paired
}

/// Every declared route of a wired fan-out router needs exactly one
/// outgoing route edge — zero dead-ends the branch, two make the choice
/// ambiguous.
fn require_exact_route_coverage(
    routes: &[String],
    route_edges: &[&GraphEdge],
) -> Result<(), String> {
    for route in routes {
        let count = route_edges
            .iter()
            .filter(|edge| edge.condition.route_label() == Some(route.as_str()))
            .count();
        if count != 1 {
            return Err(format!(
                "Router route '{route}' must have exactly one outgoing edge, got {count}."
            ));
        }
    }
    Ok(())
}

/// Walk every path starting at each of the router's route targets until a
/// structured `Join`: every target must reach exactly one shared join, and
/// nothing else structured may appear on the way.
fn converge_router_block(
    router: &GraphNode,
    routes: &[String],
    route_edges: &[&GraphEdge],
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    owned_joins: &HashSet<&str>,
) -> Result<(ParallelBlock, HashSet<String>), String> {
    let node_by_id: HashMap<&str, &GraphNode> =
        nodes.iter().map(|node| (node.id.as_str(), node)).collect();
    for edge in route_edges {
        if !node_by_id.contains_key(edge.to_node.as_str()) {
            return Err(format!(
                "Edge '{}' -> '{}' references unknown node '{}'.",
                edge.from_node, edge.to_node, edge.to_node
            ));
        }
    }
    let mut region: HashSet<String> = HashSet::new();
    let mut found_joins: HashSet<String> = HashSet::new();
    for edge in route_edges {
        walk_branch(
            &edge.to_node,
            edges,
            &node_by_id,
            owned_joins,
            &mut region,
            &mut found_joins,
        );
    }
    for target in route_edges.iter().map(|edge| edge.to_node.as_str()) {
        let mut target_members = HashSet::new();
        let mut target_joins = HashSet::new();
        walk_branch(
            target,
            edges,
            &node_by_id,
            owned_joins,
            &mut target_members,
            &mut target_joins,
        );
        if !target_joins.iter().any(|join| found_joins.contains(join)) {
            return Err(format!(
                "Router '{}' route target '{target}' does not converge onto the paired Join; every branch must reach it.",
                router.id
            ));
        }
    }
    if found_joins.len() > 1 {
        let mut joins: Vec<&String> = found_joins.iter().collect();
        joins.sort();
        let names = joins
            .iter()
            .map(|join| join.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "Router '{}' converges onto multiple Join nodes ({names}); one Router(subset|all) converges onto exactly one Join.",
            router.id
        ));
    }
    let Some(join_id) = found_joins.into_iter().next() else {
        return Err(format!(
            "Router '{}' does not converge onto any Join node; every wired Router(subset|all) must converge onto exactly one structured Join.",
            router.id
        ));
    };
    // Members are the convergent subset of the reachable region: nodes on
    // some edge-path to the join. Reachable-but-divergent nodes (a spur to
    // a dead end) are outside the block, so an edge into them escapes.
    let reaches_join = reverse_reachable(&join_id, edges);
    let members: HashSet<String> = region
        .iter()
        .filter(|id| reaches_join.contains(id.as_str()))
        .cloned()
        .collect();
    let block = ParallelBlock {
        router_id: router.id.clone(),
        join_id,
        branch_routes: routes.to_vec(),
        member_node_ids: members,
    };
    Ok((block, region))
}

/// Every node on some edge-path into `target` (inclusive): the reverse walk
/// behind the convergent-members cut.
fn reverse_reachable(target: &str, edges: &[GraphEdge]) -> HashSet<String> {
    let mut seen = HashSet::new();
    let mut stack = vec![target.to_string()];
    while let Some(current) = stack.pop() {
        if !seen.insert(current.clone()) {
            continue;
        }
        for edge in edges.iter().filter(|edge| edge.to_node == current) {
            stack.push(edge.from_node.clone());
        }
    }
    seen
}

/// Depth-first walk from `start` over every outgoing edge, stopping at
/// structured joins (recorded, never entered).
/// Ensemble-owned joins are branch-internal, so the walk passes through
/// them. Cycles terminate via the visited set; every visited node lands in
/// the reachable region, convergent or not.
fn walk_branch(
    start: &str,
    edges: &[GraphEdge],
    node_by_id: &HashMap<&str, &GraphNode>,
    owned_joins: &HashSet<&str>,
    members: &mut HashSet<String>,
    found_joins: &mut HashSet<String>,
) {
    let mut stack = vec![start.to_string()];
    while let Some(current) = stack.pop() {
        let is_structured_join = node_by_id.get(current.as_str()).is_some_and(|node| {
            node.kind == GraphNodeKind::Join && !is_ensemble_join(&node.id, owned_joins)
        });
        if is_structured_join {
            found_joins.insert(current);
            continue;
        }
        if !members.insert(current.clone()) {
            continue;
        }
        for edge in edges.iter().filter(|edge| edge.from_node == current) {
            stack.push(edge.to_node.clone());
        }
    }
}

/// Guardrail 1 (no approval inside parallel) and guardrail 2 (no nested
/// `Router(subset|all)` inside parallel): scan the whole reachable region,
/// convergent or diverged — a guardrail trip on a dead spur is still inside
/// the parallel fan-out.
fn check_branch_members(
    region: &HashSet<String>,
    node_by_id: &HashMap<&str, &GraphNode>,
) -> Result<(), String> {
    let mut member_ids: Vec<&String> = region.iter().collect();
    member_ids.sort();
    for member_id in member_ids {
        let Some(node) = node_by_id.get(member_id.as_str()) else {
            continue;
        };
        if node.kind == GraphNodeKind::Approval {
            return Err(format!(
                "Approval node '{}' must not sit inside a parallel branch; approval gates belong before the Router or after the Join.",
                node.id
            ));
        }
        if node.kind == GraphNodeKind::Router {
            let (_, fanout) = resolve_router_axes(&node.config)?;
            if fanout == RouterFanout::Subset || fanout == RouterFanout::All {
                return Err(format!(
                    "Router '{}' with fanout '{}' must not sit inside a parallel branch; nested parallel blocks are not supported.",
                    node.id,
                    fanout.as_str()
                ));
            }
        }
    }
    Ok(())
}

/// No escaping edges (a member edge to outside the block other than the
/// join) and no external entries (an edge from outside the block into a
/// member, bypassing the router). Error edges are subject to the same
/// structured-concurrency boundary as every other edge.
fn check_branch_edges(block: &ParallelBlock, edges: &[GraphEdge]) -> Result<(), String> {
    let mut sorted: Vec<&GraphEdge> = edges.iter().collect();
    sorted.sort_by_key(|edge| edge.id.as_str());
    for edge in sorted {
        let from_inside = block.member_node_ids.contains(&edge.from_node);
        let to_inside = block.member_node_ids.contains(&edge.to_node);
        if from_inside && !to_inside && edge.to_node != block.join_id {
            return Err(format!(
                "Edge '{}' -> '{}' escapes parallel block '{}'; branch edges must stay inside the block or converge onto Join '{}'.",
                edge.from_node, edge.to_node, block.router_id, block.join_id
            ));
        }
        if to_inside && !from_inside && edge.from_node != block.router_id {
            return Err(format!(
                "Edge '{}' -> '{}' enters parallel block '{}' from outside; branches are entered through Router '{}' only.",
                edge.from_node, edge.to_node, block.router_id, block.router_id
            ));
        }
    }
    Ok(())
}

/// Guardrail 3 (no commits inside parallel): neither a branch region node
/// nor an ensemble placed inside the block may carry `commit_rights`.
fn check_branch_commit_rights(
    region: &HashSet<String>,
    nodes: &[GraphNode],
    ensembles: &[EnsembleDetails],
) -> Result<(), String> {
    let mut member_ids: Vec<&String> = region.iter().collect();
    member_ids.sort();
    for member_id in member_ids {
        let Some(node) = nodes.iter().find(|node| &node.id == member_id) else {
            continue;
        };
        if node.config.get("commit_rights").and_then(Value::as_bool) == Some(true) {
            return Err(format!(
                "Node '{}' must not carry 'commit_rights' inside a parallel branch; commits belong after the Join.",
                node.id
            ));
        }
    }
    let mut ensemble_ids: Vec<&str> = ensembles
        .iter()
        .filter(|details| {
            details
                .members
                .iter()
                .any(|member| region.contains(&member.node_id))
                || region.contains(&details.ensemble.join_node_id)
        })
        .map(|details| details.ensemble.id.as_str())
        .collect();
    ensemble_ids.sort_unstable();
    for ensemble_id in ensemble_ids {
        let details = ensembles
            .iter()
            .find(|details| details.ensemble.id == ensemble_id)
            .expect("filtered from ensembles");
        if details.ensemble.commit_rights {
            return Err(format!(
                "Ensemble '{}' must not carry 'commit_rights' inside a parallel branch; commits belong after the Join.",
                details.ensemble.name
            ));
        }
    }
    Ok(())
}

/// A `quorum` join cannot demand more passes than the router's routes.
fn check_quorum_bound(
    block: &ParallelBlock,
    node_by_id: &HashMap<&str, &GraphNode>,
) -> Result<(), String> {
    let Some(join) = node_by_id.get(block.join_id.as_str()) else {
        return Err(format!(
            "Join node '{}' is missing from this graph.",
            block.join_id
        ));
    };
    let config = super::validate_structured_join_config(&join.config)?;
    if config.policy == super::JoinPolicy::Quorum {
        let min_pass = config.min_pass.unwrap_or(usize::MAX);
        if min_pass > block.branch_routes.len() {
            return Err(format!(
                "Join node '{}' requires min_pass {min_pass} but Router '{}' declares {} routes.",
                block.join_id,
                block.router_id,
                block.branch_routes.len()
            ));
        }
    }
    Ok(())
}
