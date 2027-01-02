//! Structured parallel blocks: runtime execution of `Router(subset|all)`
//! fan-out converging into a user-authored structured `Join`.
//!
//! The main-loop dispatch ([`GraphEngine::run_parallel_block_step`]) runs
//! when the cursor reaches a passing fan-out router: it resolves the paired
//! block ([`validate_parallel_blocks`]), reuses the router's recorded routes
//! on resume, replays already-settled branches from their run rows, spawns
//! the rest concurrently in a `JoinSet`, and settles the join per its
//! `policy`/`fail_fast` — cancelling siblings the moment their results can
//! no longer matter. Branch walks live in [`parallel_branch`].

use super::parallel_branch::{
    run_parallel_branch, BranchOutcome, BranchStatus, ParallelBranchTask,
};
#[path = "parallel_join.rs"]
mod parallel_join;
use super::*;
use parallel_join::settle_from_completed;
pub(crate) use parallel_join::{join_settle, join_summary_counts, shape_join_output};
use tokio_util::sync::CancellationToken;

/// What [`GraphEngine::run_parallel_block_step`] hands back to the main
/// loop: either a settled join step for ordinary routing, or a dispatch
/// outcome (paused/shutdown) that ends the run.
pub(crate) enum ParallelBlockStep {
    Joined(NodeStepResult),
    Done(SpecExecutionOutcome),
}

struct ParallelBlockRequest<'a> {
    ctx: &'a SpecStepCtx<'a>,
    state: &'a mut SpecRunState,
    router_node: &'a GraphNode,
    routes: &'a [String],
    block: &'a ParallelBlock,
    join_node: &'a GraphNode,
    join_config: &'a StructuredJoinConfig,
    iteration_value: usize,
}

/// Final join verdict from policy settlement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoinSettle {
    Pass,
    Fail,
    Error,
}

impl JoinSettle {
    pub(crate) fn status(self) -> GraphRunStatus {
        match self {
            Self::Pass => GraphRunStatus::Pass,
            Self::Fail => GraphRunStatus::Fail,
            Self::Error => GraphRunStatus::Error,
        }
    }
}

impl GraphEngine {
    /// Fork a branch-walk engine sharing this dispatch's database,
    /// concurrency cap, shutdown flag, skills and notifications.
    pub(crate) fn fork_for_branch(&self) -> GraphEngine {
        GraphEngine {
            db: Arc::clone(&self.db),
            notification_service: Arc::clone(&self.notification_service),
            ensemble_concurrency: Arc::clone(&self.ensemble_concurrency),
            dynamic_skills: self.dynamic_skills.clone(),
            spec_attempt_limit: self.spec_attempt_limit,
            random_seed: self.random_seed,
            shutdown: Arc::clone(&self.shutdown),
            runs: Arc::clone(&self.runs),
            canopy_dir: self.canopy_dir.clone(),
            scheduled_prompt_notify: Arc::clone(&self.scheduled_prompt_notify),
            #[cfg(test)]
            panic_at_dispatch: self.panic_at_dispatch,
        }
    }

    /// One main-loop iteration for a cursor sitting on a fan-out router:
    /// dispatch the block, then route its join like any other step.
    pub(crate) async fn step_parallel_block(
        &self,
        ctx: &SpecStepCtx<'_>,
        state: &mut SpecRunState,
        node_id: &str,
        iteration_value: usize,
        previous_output: Option<&Value>,
    ) -> Result<SpecLoopFlow> {
        match self
            .run_parallel_block_step(ctx, state, node_id, iteration_value, previous_output)
            .await?
        {
            ParallelBlockStep::Done(outcome) => Ok(SpecLoopFlow::Done(outcome)),
            ParallelBlockStep::Joined(step) => self.apply_spec_step(ctx, state, step).await,
        }
    }

    /// Main-loop entry for a cursor sitting on a fan-out router: reuse the
    /// recorded routes when this block already ran (resume), run the router
    /// step otherwise, then execute the parallel block. A router that is
    /// not actually wired into a block falls back to the ordinary single
    /// step so an unwired graph behaves exactly as before.
    pub(crate) async fn run_parallel_block_step(
        &self,
        ctx: &SpecStepCtx<'_>,
        state: &mut SpecRunState,
        node_id: &str,
        iteration_value: usize,
        previous_output: Option<&Value>,
    ) -> Result<ParallelBlockStep> {
        let nodes: Vec<GraphNode> = ctx
            .nodes_by_id
            .values()
            .map(|node| (*node).clone())
            .collect();
        let Some((block, join_config, join_node)) =
            resolve_parallel_block(&nodes, ctx.edges, ctx.ensembles, node_id)
        else {
            return Ok(
                match self
                    .run_spec_node_step(ctx, state, node_id, previous_output, iteration_value)
                    .await?
                {
                    SpecStepFlow::Routed(step) => ParallelBlockStep::Joined(step),
                    SpecStepFlow::Done(outcome) => ParallelBlockStep::Done(outcome),
                },
            );
        };
        let Some(router_node) = ctx.nodes_by_id.get(node_id).map(|node| (*node).clone()) else {
            bail!("Parallel block references an unknown router node.");
        };
        let existing_runs = self.db.list_graph_runs_for_spec(&ctx.spec.id)?;
        let routes = match latest_block_routes(&existing_runs, node_id, &block.join_id) {
            Some(selected) => selected,
            None => {
                let flow = self
                    .run_spec_node_step(ctx, state, node_id, previous_output, iteration_value)
                    .await?;
                match flow {
                    SpecStepFlow::Done(outcome) => return Ok(ParallelBlockStep::Done(outcome)),
                    SpecStepFlow::Routed(step) => {
                        if step.execution.status != GraphRunStatus::Pass {
                            return Ok(ParallelBlockStep::Joined(step));
                        }
                        let selected = router_selected_routes(&step.execution.output);
                        if selected.is_empty() {
                            return Ok(ParallelBlockStep::Joined(step));
                        }
                        selected
                    }
                }
            }
        };
        self.execute_parallel_block(ParallelBlockRequest {
            ctx,
            state,
            router_node: &router_node,
            routes: &routes,
            block: &block,
            join_node: &join_node,
            join_config: &join_config,
            iteration_value,
        })
        .await
    }

    /// Run the dispatched branches concurrently, settle the join, and hand
    /// back a join step (or a pause/shutdown outcome). Already-settled
    /// branches are replayed from their run rows and never re-run.
    async fn execute_parallel_block(
        &self,
        request: ParallelBlockRequest<'_>,
    ) -> Result<ParallelBlockStep> {
        let ParallelBlockRequest {
            ctx,
            state,
            router_node,
            routes,
            block,
            join_node,
            join_config,
            iteration_value,
        } = request;
        let Some(join_run_id) = self.open_join_run(ctx, router_node, join_node, iteration_value)?
        else {
            return Ok(ParallelBlockStep::Done(SpecExecutionOutcome::Superseded));
        };
        activity::record(
            &self.db,
            activity::GraphEvent {
                graph_id: &ctx.lp.id,
                graph_name: &ctx.lp.name,
                workdir: ctx.workdir,
                spec_id: Some(&ctx.spec.id),
                node_id: Some(join_node.id.as_str()),
                run_id: Some(join_run_id.as_str()),
                kind: activity::GraphEventKind::NodeStarted,
                message: format!("Node '{}' started.", join_node.name),
                payload: None,
            },
        );
        let existing_runs = self.db.list_graph_runs_for_spec(&ctx.spec.id)?;
        let mut completed = reusable_branch_outcomes(&existing_runs, block, routes, ctx.edges);
        let pending: Vec<String> = routes
            .iter()
            .filter(|route| !completed.contains_key(route.as_str()))
            .cloned()
            .collect();
        let cancel = CancellationToken::new();
        let active: std::sync::Arc<std::sync::Mutex<HashMap<String, String>>> =
            std::sync::Arc::new(std::sync::Mutex::new(HashMap::new()));
        let nodes: Vec<GraphNode> = ctx
            .nodes_by_id
            .values()
            .map(|node| (*node).clone())
            .collect();
        let mut set = tokio::task::JoinSet::new();
        for route in &pending {
            let entry = branch_entry_cursor(ctx.edges, ctx.ensembles, &router_node.id, route);
            set.spawn(run_parallel_branch(ParallelBranchTask {
                engine: self.fork_for_branch(),
                lp: (*ctx.lp).clone(),
                spec: (*ctx.spec).clone(),
                nodes: nodes.clone(),
                edges: ctx.edges.to_vec(),
                ensembles: ctx.ensembles.to_vec(),
                route: route.clone(),
                entry,
                join_id: block.join_id.clone(),
                generation: ctx.run_activity.generation,
                previous_output: current_previous_output(state),
                node_outputs: state.node_outputs.clone(),
                workdir: ctx.workdir.to_string(),
                enforce_commit_rights: ctx.enforce_commit_rights,
                fire: ctx.fire.clone(),
                cancel: cancel.clone(),
                active: std::sync::Arc::clone(&active),
            }));
        }
        let outcome = self
            .drain_parallel_block(ctx, &mut set, &mut completed, routes, join_config, &cancel)
            .await?;
        let Some(finished) = outcome else {
            return Ok(ParallelBlockStep::Done(
                self.cancel_parallel_block(&active, &cancel, &mut set)?,
            ));
        };
        cancel.cancel();
        self.interrupt_active_branches(&active);
        set.abort_all();
        while set.join_next().await.is_some() {}
        let execution = self.finish_join_run(
            ctx,
            &join_run_id,
            join_node,
            join_config,
            routes,
            &completed,
        )?;
        if completed.values().any(|item| item.ran_agent) || finished.ran_agent {
            state.ran_agent = true;
            ctx.run_activity.agent_ran.store(true, Ordering::SeqCst);
        }
        Ok(ParallelBlockStep::Joined(NodeStepResult {
            execution,
            from_node_id: join_node.id.clone(),
            run_id: Some(join_run_id),
            had_infra_crash: false,
        }))
    }

    /// Drain branch results until the join policy settles (`Some`) or the
    /// graph pauses / the daemon shuts down (`None`). A 200ms tick notices
    /// pause/shutdown while blocked on `join_next`.
    async fn drain_parallel_block(
        &self,
        ctx: &SpecStepCtx<'_>,
        set: &mut tokio::task::JoinSet<BranchOutcome>,
        completed: &mut HashMap<String, BranchOutcome>,
        routes: &[String],
        join_config: &StructuredJoinConfig,
        cancel: &CancellationToken,
    ) -> Result<Option<BranchOutcome>> {
        if let Some(finished) = settle_from_completed(routes, join_config, completed) {
            return Ok(Some(finished));
        }
        loop {
            tokio::select! {
                joined = set.join_next() => {
                    let Some(joined) = joined else {
                        return Ok(settle_from_completed(routes, join_config, completed));
                    };
                    let outcome = match joined {
                        Ok(outcome) => outcome,
                        Err(error) => {
                            // A task panic is a branch infrastructure error,
                            // not a pause. Associate it with an unsettled
                            // route so policy settlement cannot stall with
                            // fewer live tasks than dispatched branches.
                            let Some(route) = routes.iter().find(|route| !completed.contains_key(*route)) else {
                                continue;
                            };
                            BranchOutcome {
                                route: route.clone(),
                                status: BranchStatus::Error,
                                output: serde_json::json!({
                                    "kind": "parallel_branch",
                                    "error": format!("branch task failed: {error}"),
                                }),
                                summary: format!("Parallel branch '{route}' task failed: {error}."),
                                ran_agent: false,
                            }
                        }
                    };
                    completed.insert(outcome.route.clone(), outcome);
                    if let Some(finished) = settle_from_completed(routes, join_config, completed) {
                        return Ok(Some(finished));
                    }
                }
                _ = tokio::time::sleep(std::time::Duration::from_millis(200)) => {
                    if self.is_shutting_down() || self.is_paused(&ctx.lp.id).unwrap_or(false) {
                        let _ = cancel;
                        return Ok(None);
                    }
                }
            }
        }
    }

    /// Pause/shutdown path: abort every sibling, finalize live branch runs
    /// as `Interrupted`, leave the join run unfinished, and end the
    /// dispatch without routing any edge.
    fn cancel_parallel_block(
        &self,
        active: &std::sync::Arc<std::sync::Mutex<HashMap<String, String>>>,
        cancel: &CancellationToken,
        set: &mut tokio::task::JoinSet<BranchOutcome>,
    ) -> Result<SpecExecutionOutcome> {
        cancel.cancel();
        self.interrupt_active_branches(active);
        set.abort_all();
        if self.is_shutting_down() {
            return Ok(SpecExecutionOutcome::Superseded);
        }
        Ok(SpecExecutionOutcome::Paused)
    }

    /// Finalize all currently-running branch nodes before their tasks are
    /// aborted, so the persisted run rows never remain `Running`.
    fn interrupt_active_branches(
        &self,
        active: &std::sync::Arc<std::sync::Mutex<HashMap<String, String>>>,
    ) {
        let live: Vec<String> = active
            .lock()
            .map(|guard| guard.values().cloned().collect())
            .unwrap_or_default();
        for node_id in live {
            self.finalize_interrupted_run(&node_id);
        }
    }

    /// Finalize a still-live run as `Interrupted` without routing any edge:
    /// kill its process group first so no branch child survives the block.
    fn finalize_interrupted_run(&self, node_id: &str) {
        let Ok(Some(run)) = self.db.get_active_graph_run_for_node(node_id) else {
            return;
        };
        if !matches!(
            run.status,
            GraphRunStatus::Running | GraphRunStatus::Waiting
        ) {
            return;
        }
        if let Some(pid) = run.pid.filter(|&pid| pid > 0) {
            crate::daemon::process_tree::terminate_process_tree_blocking(
                pid as u32,
                crate::daemon::process_tree::NODE_KILL_GRACE,
            );
        }
        let _ = self.db.update_graph_run_result(
            &run.id,
            GraphRunStatus::Interrupted,
            Some(&serde_json::json!({
                "interrupted": true,
                "reason": "parallel block cancelled",
            })),
            Some(chrono::Utc::now()),
        );
    }

    /// Reuse the join's still-open run row for this attempt, or insert a
    /// fresh one when the latest join run already finalized.
    fn open_join_run(
        &self,
        ctx: &SpecStepCtx<'_>,
        router_node: &GraphNode,
        join_node: &GraphNode,
        iteration_value: usize,
    ) -> Result<Option<String>> {
        let runs = self.db.list_graph_runs_for_spec(&ctx.spec.id)?;
        let router_index = runs.iter().rposition(|run| run.node_id == router_node.id);
        if let Some(index) = router_index {
            if let Some(open) = runs[index..]
                .iter()
                .rev()
                .find(|run| run.node_id == join_node.id && run.completed_at.is_none())
            {
                return Ok(Some(open.id.clone()));
            }
        }
        let run_id = uuid::Uuid::new_v4().to_string();
        let row = GraphNodeRun {
            id: run_id.clone(),
            graph_id: ctx.lp.id.clone(),
            spec_id: ctx.spec.id.clone(),
            node_id: join_node.id.clone(),
            status: GraphRunStatus::Running,
            input: None,
            output: None,
            started_at: chrono::Utc::now(),
            completed_at: None,
            iteration: iteration_value as i64,
            pid: None,
            boot_id: crate::system::boot_id(),
            session_id: None,
            executed_platform: None,
            executed_model: None,
        };
        // A replaced dispatch opens no join run.
        let inserted =
            self.runs
                .insert_if_current(&ctx.lp.id, ctx.run_activity.generation, || {
                    self.db.insert_graph_run(&row)
                })?;
        Ok(inserted.map(|()| run_id))
    }

    /// Finalize the join run row with the settled verdict and shaped output,
    /// and build the join execution the main loop routes onward.
    fn finish_join_run(
        &self,
        ctx: &SpecStepCtx<'_>,
        join_run_id: &str,
        join_node: &GraphNode,
        join_config: &StructuredJoinConfig,
        routes: &[String],
        completed: &HashMap<String, BranchOutcome>,
    ) -> Result<NodeExecution> {
        let settle = join_settle(join_config, routes, completed).unwrap_or(JoinSettle::Fail);
        let output = shape_join_output(join_config, routes, completed);
        let _ = self.db.update_graph_run_result(
            join_run_id,
            settle.status(),
            Some(&output),
            Some(chrono::Utc::now()),
        );
        activity::record(
            &self.db,
            activity::GraphEvent {
                graph_id: &ctx.lp.id,
                graph_name: &ctx.lp.name,
                workdir: ctx.workdir,
                spec_id: Some(&ctx.spec.id),
                node_id: Some(join_node.id.as_str()),
                run_id: Some(join_run_id),
                kind: activity::GraphEventKind::NodeFinished,
                message: format!(
                    "Node '{}' {} ({}).",
                    join_node.name,
                    settle.status().as_str(),
                    join_summary_counts(routes, completed)
                ),
                payload: None,
            },
        );
        Ok(NodeExecution {
            status: settle.status(),
            output,
            summary: format!(
                "Join node '{}' {} ({}).",
                join_node.name,
                settle.status().as_str(),
                join_summary_counts(routes, completed)
            ),
        })
    }
}

/// Resolve the paired block, its join node and parsed config for `router_id`
/// — `None` when the router is not a wired fan-out block member.
pub(crate) fn resolve_parallel_block(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    ensembles: &[EnsembleDetails],
    router_id: &str,
) -> Option<(ParallelBlock, StructuredJoinConfig, GraphNode)> {
    let blocks = validate_parallel_blocks(nodes, edges, ensembles).ok()?;
    let block = blocks
        .into_iter()
        .find(|item| item.router_id == router_id)?;
    let join_node = nodes.iter().find(|node| node.id == block.join_id)?.clone();
    let config = validate_structured_join_config(&join_node.config).ok()?;
    Some((block, config, join_node))
}

/// The selected routes from a fan-out router's `Pass` output — the `routes`
/// array both deterministic and stochastic fan-out executions write. Empty
/// when the output carries no usable selection.
pub(crate) fn router_selected_routes(output: &Value) -> Vec<String> {
    output
        .get("routes")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The recorded routes to reuse without re-invoking the router: the latest
/// `Pass` run of `router_id` carrying a non-empty `routes` array, provided
/// no join run sits after it (a completed join means the block already ran
/// to a verdict — a later visit is a fresh execution, e.g. a cycle back).
pub(crate) fn latest_block_routes(
    existing_runs: &[GraphNodeRun],
    router_id: &str,
    join_id: &str,
) -> Option<Vec<String>> {
    let router_index = existing_runs
        .iter()
        .rposition(|run| run.node_id == router_id && run.status == GraphRunStatus::Pass)?;
    if existing_runs[router_index..]
        .iter()
        .skip(1)
        .any(|run| run.node_id == join_id)
    {
        return None;
    }
    let routes = router_selected_routes(
        existing_runs[router_index]
            .output
            .as_ref()
            .unwrap_or(&Value::Null),
    );
    if routes.is_empty() {
        None
    } else {
        Some(routes)
    }
}

/// Whether the cursor sits on a fan-out router whose routes converge into a
/// structured join: such nodes never take the single-route path, even when
/// their block is not (or not yet) wired.
pub(crate) fn is_block_router(ctx: &SpecStepCtx<'_>, node_id: &str) -> bool {
    ctx.nodes_by_id
        .get(node_id)
        .is_some_and(|node| node.kind == GraphNodeKind::Router)
        && ctx
            .nodes_by_id
            .get(node_id)
            .and_then(|node| crate::domain::graphs::resolve_router_axes(&node.config).ok())
            .is_some_and(|(_, fanout)| fanout != crate::domain::graphs::RouterFanout::One)
}

/// Entry cursor for one route: the route edge's target, resolved to an
/// ensemble cursor when it lands on an ensemble member (FEAT-86).
fn branch_entry_cursor(
    edges: &[GraphEdge],
    ensembles: &[EnsembleDetails],
    router_id: &str,
    route: &str,
) -> SpecCursor {
    for edge in edges {
        if edge.from_node == router_id && edge.condition.route_label() == Some(route) {
            return cursor_for_single_target(ensembles, &edge.to_node);
        }
    }
    SpecCursor::Node(router_id.to_string())
}

/// Replay already-settled branches from their run rows: for each route, the
/// latest terminal (`Pass`/`Fail`/`Error`) run after the router's run on a
/// direct predecessor of the join (a branch node with an edge into the
/// join, or the branch ensemble's own join). Interrupted, terminated and
/// still-running rows are never settled — those branches re-run.
pub(crate) fn reusable_branch_outcomes(
    existing_runs: &[GraphNodeRun],
    block: &ParallelBlock,
    routes: &[String],
    edges: &[GraphEdge],
) -> HashMap<String, BranchOutcome> {
    let router_index = existing_runs
        .iter()
        .rposition(|run| run.node_id == block.router_id);
    let Some(router_index) = router_index else {
        return HashMap::new();
    };
    let after: Vec<(usize, &GraphNodeRun)> = existing_runs
        .iter()
        .enumerate()
        .skip(router_index + 1)
        .collect();
    let mut settled = HashMap::new();
    for route in routes {
        let predecessors = route_predecessors(block, edges, route);
        let mut best: Option<&GraphNodeRun> = None;
        for (_, run) in &after {
            if !predecessors.contains(run.node_id.as_str()) {
                continue;
            }
            if !matches!(
                run.status,
                GraphRunStatus::Pass | GraphRunStatus::Fail | GraphRunStatus::Error
            ) {
                continue;
            }
            let replace = match best {
                None => true,
                Some(current) => {
                    (run.started_at, run.iteration) >= (current.started_at, current.iteration)
                }
            };
            if replace {
                best = Some(run);
            }
        }
        if let Some(run) = best {
            settled.insert(
                route.clone(),
                BranchOutcome {
                    route: route.clone(),
                    status: BranchStatus::from_execution(run.status),
                    output: run.output.clone().unwrap_or(Value::Null),
                    summary: format!(
                        "Parallel branch '{route}' reused its {} run.",
                        run.status.as_str()
                    ),
                    ran_agent: false,
                },
            );
        }
    }
    settled
}

/// Nodes whose runs settle ROUTE: the nodes with an edge into the join
/// that the route entry can actually reach: the convergence point.
/// Scoped per route, since every branch points at the same join.
fn route_predecessors(
    block: &ParallelBlock,
    edges: &[GraphEdge],
    route: &str,
) -> std::collections::HashSet<String> {
    let mut reachable = std::collections::HashSet::new();
    let mut stack: Vec<String> = edges
        .iter()
        .filter(|edge| {
            edge.from_node == block.router_id && edge.condition.route_label() == Some(route)
        })
        .map(|edge| edge.to_node.clone())
        .collect();
    while let Some(current) = stack.pop() {
        if current == block.join_id {
            reachable.insert(current);
            continue;
        }
        if !reachable.insert(current.clone()) {
            continue;
        }
        for edge in edges.iter().filter(|edge| edge.from_node == current) {
            stack.push(edge.to_node.clone());
        }
    }
    edges
        .iter()
        .filter(|edge| edge.to_node == block.join_id && reachable.contains(&edge.from_node))
        .map(|edge| edge.from_node.clone())
        .collect()
}

/// Whether `node_id` is a user-authored structured join (as opposed to
/// an engine-managed ensemble quorum): only structured joins take the
/// error-then-fail fallback in [`structured_join_error_step`].
pub(crate) fn is_structured_join(ctx: &SpecStepCtx<'_>, node_id: &str) -> bool {
    ctx.nodes_by_id
        .get(node_id)
        .is_some_and(|node| node.kind == GraphNodeKind::Join)
        && !ctx
            .ensembles
            .iter()
            .any(|details| details.ensemble.join_node_id == node_id)
}

/// A structured (non-ensemble) join's `Error` verdict routing: tries its
/// `error` edge first, then falls back to `fail` routing — an infra failure
/// inside one branch must reach `on_error` handling when the graph provides
/// it, not die on a missing edge. Ensemble quorum joins keep the historical
/// error-only routing. Returns `None` when this step is not a structured
/// join `Error`, so the caller falls through to ordinary routing.
pub(crate) fn structured_join_error_step(
    ctx: &SpecStepCtx<'_>,
    step: &NodeStepResult,
) -> Result<Option<(Option<StepSelection>, bool)>> {
    if step.execution.status != GraphRunStatus::Error
        || !is_structured_join(ctx, &step.from_node_id)
    {
        return Ok(None);
    }
    if let Some(selection) = select_next_step_with_condition(
        ctx.edges,
        ctx.ensembles,
        &step.from_node_id,
        &GraphEdgeCondition::Error,
    )? {
        return Ok(Some((Some(selection), false)));
    }
    Ok(Some((
        select_next_step(
            ctx.edges,
            ctx.ensembles,
            &step.from_node_id,
            GraphRunStatus::Fail,
        )?,
        false,
    )))
}

/// A parallel block pending resume: the router already fanned out with
/// recorded routes, while its paired join has no run after that fan-out.
pub(crate) struct ParallelBlockResume {
    pub(crate) router_id: String,
    pub(crate) previous_output: Option<Value>,
}

/// Find a parallel block to resume: the latest `Pass` run of a wired
/// `Router(subset|all)` carrying a non-empty recorded `routes` array, with
/// no run of its paired structured join after it. The router is not
/// re-invoked on resume — `previous_output` is the router run's own input
/// (what the router read), so the block re-dispatches deterministically.
pub(crate) fn resolve_parallel_block_resume(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    ensembles: &[EnsembleDetails],
    existing_runs: &[GraphNodeRun],
) -> Option<ParallelBlockResume> {
    let blocks = validate_parallel_blocks(nodes, edges, ensembles).ok()?;
    for block in blocks {
        let Some(router_index) = existing_runs
            .iter()
            .rposition(|run| run.node_id == block.router_id && run.status == GraphRunStatus::Pass)
        else {
            continue;
        };
        if existing_runs[router_index + 1..]
            .iter()
            .any(|run| run.node_id == block.join_id)
        {
            continue;
        }
        let routes = router_selected_routes(
            existing_runs[router_index]
                .output
                .as_ref()
                .unwrap_or(&Value::Null),
        );
        if routes.is_empty() {
            continue;
        }
        return Some(ParallelBlockResume {
            router_id: block.router_id,
            previous_output: existing_runs[router_index].input.clone(),
        });
    }
    None
}
