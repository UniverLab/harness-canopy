//! One parallel-block branch: the step-by-step walk from a route's entry
//! to its paired structured `Join`, run inside a `JoinSet` task with fully
//! owned data (the [`ParallelBranchTask`]) and branch-local cursor state.
//! Reuses [`GraphEngine::run_spec_node_step`] and
//! [`GraphEngine::run_spec_ensemble_step`] so Worker ↔ Check loops,
//! `Router(one)` and per-branch `Ensemble`s behave exactly like the
//! sequential path — only the surrounding state is branch-local.

use super::*;
use tokio_util::sync::CancellationToken;

/// How one branch of a parallel block ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BranchStatus {
    Pass,
    Fail,
    Error,
    Interrupted,
}

impl BranchStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Error => "error",
            Self::Interrupted => "interrupted",
        }
    }

    pub(crate) fn from_execution(status: GraphRunStatus) -> Self {
        match status {
            GraphRunStatus::Pass => Self::Pass,
            GraphRunStatus::Fail => Self::Fail,
            GraphRunStatus::Error => Self::Error,
            GraphRunStatus::Running | GraphRunStatus::Waiting | GraphRunStatus::Interrupted => {
                Self::Interrupted
            }
        }
    }
}

/// The settled result of one branch: its route, verdict, output and summary,
/// plus whether any agent node ran inside it (feeds the spec's FR5
/// idle/worked distinction).
pub(crate) struct BranchOutcome {
    pub(crate) route: String,
    pub(crate) status: BranchStatus,
    pub(crate) output: Value,
    pub(crate) summary: String,
    pub(crate) ran_agent: bool,
}

impl BranchOutcome {
    pub(crate) fn interrupted(route: &str, summary: String) -> Self {
        Self {
            route: route.to_string(),
            status: BranchStatus::Interrupted,
            output: Value::Null,
            summary,
            ran_agent: false,
        }
    }
}

/// Owned inputs for one spawned parallel-block branch task. Everything the
/// branch walk touches is owned here (`JoinSet` tasks are `'static`); the
/// engine is a fork sharing the database, semaphore, shutdown flag and
/// skills with the dispatch that spawned the block.
pub(crate) struct ParallelBranchTask {
    pub(crate) engine: GraphEngine,
    pub(crate) lp: Graph,
    pub(crate) spec: GraphSpec,
    pub(crate) nodes: Vec<GraphNode>,
    pub(crate) edges: Vec<GraphEdge>,
    pub(crate) ensembles: Vec<EnsembleDetails>,
    pub(crate) route: String,
    pub(crate) entry: SpecCursor,
    pub(crate) join_id: String,
    /// The spawning dispatch's run generation: a branch of a replaced run
    /// must start no node either (see `run_generation`).
    pub(crate) generation: u64,
    pub(crate) previous_output: Option<Value>,
    pub(crate) node_outputs: HashMap<String, Value>,
    pub(crate) workdir: String,
    pub(crate) enforce_commit_rights: bool,
    pub(crate) fire: FireCtx,
    pub(crate) cancel: CancellationToken,
    /// Currently-executing node per branch (one entry): lets the block owner
    /// finalize live runs as `Interrupted` when it cancels the block.
    pub(crate) active: std::sync::Arc<std::sync::Mutex<HashMap<String, String>>>,
}

/// Drive one branch from its entry cursor until it reaches `join_id`, dies
/// on an unhandled terminal, or is cancelled. Never fails the spec
/// directly: every end becomes a [`BranchOutcome`] the join policy settles.
/// What one branch step hands back to the walk: keep stepping, or stop
/// with the branch's settled outcome.
enum BranchControl {
    Advance,
    Outcome(BranchOutcome),
}

/// The branch walk: cursor, outputs and budgets are branch-local; every
/// node/ensemble step reuses the sequential engine path. The driver borrows
/// the owned task while owning its cursor state.
struct BranchDriver<'a> {
    task: &'a ParallelBranchTask,
    ctx: SpecStepCtx<'a>,
    state: SpecRunState,
    previous: Option<Value>,
    last_status: BranchStatus,
    last_output: Value,
}

pub(crate) async fn run_parallel_branch(task: ParallelBranchTask) -> BranchOutcome {
    let nodes_by_id: HashMap<&str, &GraphNode> = task
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    let all_node_names: Vec<String> = task.nodes.iter().map(|node| node.name.clone()).collect();
    let run_activity = RunActivity {
        generation: task.generation,
        ..RunActivity::default()
    };
    let previous = task.previous_output.clone();
    let last_output = previous.clone().unwrap_or(Value::Null);
    let ctx = SpecStepCtx {
        lp: &task.lp,
        spec: &task.spec,
        workdir: task.workdir.as_str(),
        queue_id: None,
        enforce_commit_rights: task.enforce_commit_rights,
        edges: &task.edges,
        ensembles: &task.ensembles,
        nodes_by_id: &nodes_by_id,
        all_node_names: &all_node_names,
        spec_start_head: None,
        spec_group: None,
        idle_run: false,
        run_activity: &run_activity,
        fire: task.fire.clone(),
    };
    let state = SpecRunState {
        cursor: task.entry.clone(),
        node_outputs: task.node_outputs.clone(),
        resume_previous_output: None,
        iterations: HashMap::new(),
        previous_node_name: None,
        spec_committed_head: None,
        resumable_sessions: HashMap::new(),
        round_robin_pins: HashMap::new(),
        ran_agent: false,
    };
    BranchDriver {
        task: &task,
        ctx,
        state,
        previous,
        last_status: BranchStatus::Pass,
        last_output,
    }
    .drive()
    .await
}

impl BranchDriver<'_> {
    async fn drive(mut self) -> BranchOutcome {
        loop {
            if self.task.cancel.is_cancelled() || self.task.engine.is_shutting_down() {
                let route = self.task.route.clone();
                return BranchOutcome {
                    route: route.clone(),
                    status: BranchStatus::Interrupted,
                    output: Value::Null,
                    summary: format!(
                        "Parallel branch '{route}' interrupted: the block was cancelled."
                    ),
                    ran_agent: self.state.ran_agent,
                };
            }
            let cursor = self.state.cursor.clone();
            let control = match cursor {
                SpecCursor::Node(node_id) if node_id == self.task.join_id => {
                    return self.join_outcome();
                }
                SpecCursor::Node(node_id) => self.step_node(&node_id).await,
                SpecCursor::Ensemble(ensemble_id) => self.step_ensemble(&ensemble_id).await,
            };
            match control {
                BranchControl::Advance => continue,
                BranchControl::Outcome(outcome) => return outcome,
            }
        }
    }

    fn join_outcome(&self) -> BranchOutcome {
        BranchOutcome {
            route: self.task.route.clone(),
            status: self.last_status,
            output: self.last_output.clone(),
            summary: format!(
                "Parallel branch '{}' reached the join ({}).",
                self.task.route,
                self.last_status.as_str()
            ),
            ran_agent: self.state.ran_agent,
        }
    }

    fn lookup_node(&self, node_id: &str) -> Result<GraphNode, BranchOutcome> {
        let Some(node) = self.ctx.nodes_by_id.get(node_id).cloned().cloned() else {
            return Err(fail_outcome(
                self.task,
                self.state.ran_agent,
                format!(
                    "Parallel branch '{}': unknown node '{node_id}'.",
                    self.task.route
                ),
            ));
        };
        if let Some(refusal) = branch_node_refusal(&node) {
            return Err(fail_outcome(self.task, self.state.ran_agent, refusal));
        }
        Ok(node)
    }

    async fn step_node(&mut self, node_id: &str) -> BranchControl {
        let node = match self.lookup_node(node_id) {
            Ok(node) => node,
            Err(outcome) => return BranchControl::Outcome(outcome),
        };
        if node.kind == GraphNodeKind::Gate {
            return self.step_gate(&node).await;
        }
        let route = self.task.route.clone();
        set_active_branch_node(self.task, node_id);
        let previous_for_step = self.previous.clone();
        let iteration = match self.budget_for(node_id).await {
            Ok((iteration, None)) => iteration,
            Ok((_, Some(outcome))) => {
                clear_active_branch_node(self.task);
                return BranchControl::Outcome(done_outcome(
                    self.task,
                    self.state.ran_agent,
                    outcome,
                ));
            }
            Err(outcome) => {
                clear_active_branch_node(self.task);
                return BranchControl::Outcome(outcome);
            }
        };
        let flow = self
            .task
            .engine
            .run_spec_node_step(
                &self.ctx,
                &mut self.state,
                node_id,
                previous_for_step.as_ref(),
                iteration,
            )
            .await;
        clear_active_branch_node(self.task);
        let step = match flow {
            Ok(SpecStepFlow::Routed(step)) => step,
            Ok(SpecStepFlow::Done(outcome)) => {
                return BranchControl::Outcome(done_outcome(
                    self.task,
                    self.state.ran_agent,
                    outcome,
                ));
            }
            Err(error) => {
                return BranchControl::Outcome(fail_outcome(
                    self.task,
                    self.state.ran_agent,
                    format!("Parallel branch '{route}': node step failed: {error:#}."),
                ));
            }
        };
        self.record_step(&step, is_routed_router_step(&self.ctx, &step));
        self.route_from(&step)
    }

    async fn step_gate(&mut self, node: &GraphNode) -> BranchControl {
        let iteration = match self.budget_for(&node.id).await {
            Ok((iteration, None)) => iteration,
            Ok((_, Some(outcome))) => {
                return BranchControl::Outcome(done_outcome(
                    self.task,
                    self.state.ran_agent,
                    outcome,
                ));
            }
            Err(outcome) => return BranchControl::Outcome(outcome),
        };
        let previous = self.previous.clone();
        match run_branch_gate(
            &self.task.engine,
            &self.ctx,
            node,
            previous.as_ref(),
            iteration,
            &self.task.route,
        )
        .await
        {
            GateStep::Outcome(outcome) => BranchControl::Outcome(outcome),
            GateStep::Advance { execution } => {
                if should_advance_to_next_spec(node, execution.status) {
                    return BranchControl::Outcome(status_outcome(
                        self.task,
                        self.state.ran_agent,
                        execution,
                    ));
                }
                self.record_execution(node, &execution, false);
                self.route_execution(&execution, &node.id)
            }
        }
    }

    async fn step_ensemble(&mut self, ensemble_id: &str) -> BranchControl {
        let route = self.task.route.clone();
        set_active_branch_node(self.task, ensemble_id);
        let previous_for_step = self.previous.clone();
        let budget_key = format!("ensemble:{ensemble_id}");
        let iteration = match self.budget_for(&budget_key).await {
            Ok((iteration, None)) => iteration,
            Ok((_, Some(outcome))) => {
                clear_active_branch_node(self.task);
                return BranchControl::Outcome(done_outcome(
                    self.task,
                    self.state.ran_agent,
                    outcome,
                ));
            }
            Err(outcome) => {
                clear_active_branch_node(self.task);
                return BranchControl::Outcome(outcome);
            }
        };
        let flow = self
            .task
            .engine
            .run_spec_ensemble_step(
                &self.ctx,
                &mut self.state,
                ensemble_id,
                previous_for_step.as_ref(),
                iteration,
            )
            .await;
        clear_active_branch_node(self.task);
        let step = match flow {
            Ok(SpecStepFlow::Routed(step)) => step,
            Ok(SpecStepFlow::Done(outcome)) => {
                return BranchControl::Outcome(done_outcome(
                    self.task,
                    self.state.ran_agent,
                    outcome,
                ));
            }
            Err(error) => {
                return BranchControl::Outcome(fail_outcome(
                    self.task,
                    self.state.ran_agent,
                    format!("Parallel branch '{route}': ensemble step failed: {error:#}."),
                ));
            }
        };
        self.record_step(&step, false);
        self.route_from(&step)
    }

    /// Check this cursor's iteration budget: the count, a dispatch outcome
    /// that already ends the branch, or a branch outcome on DB failure.
    async fn budget_for(
        &mut self,
        key: &str,
    ) -> Result<(usize, Option<SpecExecutionOutcome>), BranchOutcome> {
        self.task
            .engine
            .check_iteration_budget(&self.ctx, &mut self.state, key)
            .await
            .map_err(|error| {
                fail_outcome(
                    self.task,
                    self.state.ran_agent,
                    format!(
                        "Parallel branch '{}': iteration budget check failed: {error:#}.",
                        self.task.route
                    ),
                )
            })
    }

    /// Record a routed step's output and verdict for join delivery.
    fn record_step(&mut self, step: &NodeStepResult, routed_router: bool) {
        let node = step_node(self.task, step);
        self.record_execution(&node, &step.execution, routed_router);
    }

    fn record_execution(
        &mut self,
        node: &GraphNode,
        execution: &NodeExecution,
        routed_router: bool,
    ) {
        self.previous = advance_branch(&mut self.state, node, execution, routed_router);
        self.last_status = BranchStatus::from_execution(execution.status);
        self.last_output = execution.output.clone();
    }

    /// Route a settled step: the next cursor, a terminal branch outcome, or
    /// a branch failure when routing itself errors.
    fn route_from(&mut self, step: &NodeStepResult) -> BranchControl {
        self.route_execution(&step.execution.clone(), &step.from_node_id.clone())
    }

    fn route_execution(&mut self, execution: &NodeExecution, from_node_id: &str) -> BranchControl {
        match route_branch_step(&self.ctx, execution, from_node_id) {
            Ok(Some(next)) => {
                self.state.cursor = next;
                BranchControl::Advance
            }
            Ok(None) => BranchControl::Outcome(status_outcome(
                self.task,
                self.state.ran_agent,
                execution.clone(),
            )),
            Err(error) => {
                BranchControl::Outcome(fail_outcome(self.task, self.state.ran_agent, error))
            }
        }
    }
}

/// Why a branch step's node cannot run inside a parallel branch: approval
/// gates, nested fan-out routers and nested joins are refused by block
/// validation — this is defense in depth, never the primary guard.
fn branch_node_refusal(node: &GraphNode) -> Option<String> {
    if node.kind == GraphNodeKind::Approval {
        return Some(format!(
            "Parallel branch refuses approval node '{}': approval gates belong before the Router or after the Join.",
            node.name
        ));
    }
    if node.kind == GraphNodeKind::Join {
        return Some(format!(
            "Parallel branch refuses nested join node '{}': one Join converges each block.",
            node.name
        ));
    }
    if node.kind == GraphNodeKind::Router {
        let axes = crate::domain::graphs::resolve_router_axes(&node.config);
        let fanout_is_one =
            axes.is_ok_and(|(_, fanout)| fanout == crate::domain::graphs::RouterFanout::One);
        if !fanout_is_one {
            return Some(format!(
                "Parallel branch refuses nested fan-out router '{}': blocks do not nest.",
                node.name
            ));
        }
    }
    None
}

/// One gate execution inside a branch: run row plus pure evaluation, without
/// the spec-completing `pass_route` path (`should_advance_to_next_spec`
/// would finalize the whole spec from inside a branch).
enum GateStep {
    Outcome(BranchOutcome),
    Advance { execution: NodeExecution },
}

async fn run_branch_gate(
    engine: &GraphEngine,
    ctx: &SpecStepCtx<'_>,
    node: &GraphNode,
    previous_output: Option<&Value>,
    iteration: usize,
    route: &str,
) -> GateStep {
    let run_id = uuid::Uuid::new_v4().to_string();
    let row = GraphNodeRun {
        id: run_id.clone(),
        graph_id: ctx.lp.id.clone(),
        spec_id: ctx.spec.id.clone(),
        node_id: node.id.clone(),
        status: GraphRunStatus::Running,
        input: previous_output.cloned(),
        output: None,
        started_at: chrono::Utc::now(),
        completed_at: None,
        iteration: iteration as i64,
        pid: None,
        boot_id: crate::system::boot_id(),
        session_id: None,
        executed_platform: None,
        executed_model: None,
    };
    // A replaced dispatch records no gate run and runs no gate node.
    let inserted = engine
        .runs
        .insert_if_current(&ctx.lp.id, ctx.run_activity.generation, || {
            engine.db.insert_graph_run(&row)
        });
    if let Ok(None) = inserted {
        return GateStep::Outcome(BranchOutcome {
            route: route.to_string(),
            status: BranchStatus::Interrupted,
            output: Value::Null,
            summary: format!(
                "Parallel branch gate '{}' interrupted: a newer run replaced it.",
                node.name
            ),
            ran_agent: false,
        });
    }
    if inserted.is_err() {
        return GateStep::Outcome(BranchOutcome {
            route: route.to_string(),
            status: BranchStatus::Error,
            output: Value::Null,
            summary: format!(
                "Parallel branch gate '{}': could not record its run.",
                node.name
            ),
            ran_agent: false,
        });
    }
    let execution = match execute_gate_node(node, previous_output) {
        Ok(execution) => execution,
        Err(error) => NodeExecution {
            status: GraphRunStatus::Fail,
            output: serde_json::json!({ "kind": "gate", "node_id": node.id, "error": error.to_string() }),
            summary: format!("Gate node '{}' failed: {error:#}.", node.name),
        },
    };
    let _ = engine.db.update_graph_run_result(
        &run_id,
        execution.status,
        Some(&execution.output),
        Some(chrono::Utc::now()),
    );
    GateStep::Advance { execution }
}

/// Mirror `advance_after_step` for a branch-local state: record the output
/// under the node name (except routed-router control metadata) and return
/// the new `previous_output`.
fn advance_branch(
    state: &mut SpecRunState,
    node: &GraphNode,
    execution: &NodeExecution,
    routed_router: bool,
) -> Option<Value> {
    if !routed_router {
        state
            .node_outputs
            .insert(node.name.clone(), execution.output.clone());
        state.previous_node_name = Some(node.name.clone());
        return Some(execution.output.clone());
    }
    state
        .previous_node_name
        .as_ref()
        .and_then(|name| state.node_outputs.get(name))
        .cloned()
}

/// Whether `step` left a `Router(one)` by its route label (whose output is
/// control metadata, never `previous_output`).
fn is_routed_router_step(ctx: &SpecStepCtx<'_>, step: &NodeStepResult) -> bool {
    ctx.nodes_by_id
        .get(step.from_node_id.as_str())
        .is_some_and(|node| node.kind == GraphNodeKind::Router)
        && step.execution.status == GraphRunStatus::Pass
        && step.execution.output.get("route").is_some()
}

/// Route one branch step: routed routers by label, infra crashes to `Error`
/// first, everything else by status.
fn route_branch_step(
    ctx: &SpecStepCtx<'_>,
    execution: &NodeExecution,
    from_node_id: &str,
) -> Result<Option<SpecCursor>, String> {
    if execution
        .output
        .get("route")
        .and_then(Value::as_str)
        .is_some()
    {
        let label = execution
            .output
            .get("route")
            .and_then(Value::as_str)
            .unwrap_or_default();
        return select_router_step_target(ctx.edges, ctx.ensembles, from_node_id, label)
            .map(|selection| selection.map(|selected| selected.cursor))
            .map_err(|error| format!("Parallel branch: router routing failed: {error:#}."));
    }
    if execution_is_infra_failure(&execution.output) {
        if let Ok(Some(selection)) = select_next_step_with_condition(
            ctx.edges,
            ctx.ensembles,
            from_node_id,
            &GraphEdgeCondition::Error,
        ) {
            return Ok(Some(selection.cursor));
        }
    }
    select_next_step(ctx.edges, ctx.ensembles, from_node_id, execution.status)
        .map(|selection| selection.map(|selected| selected.cursor))
        .map_err(|error| format!("Parallel branch: routing failed: {error:#}."))
}

/// Look up the node a step ran on for output bookkeeping.
fn step_node(task: &ParallelBranchTask, step: &NodeStepResult) -> GraphNode {
    task.nodes
        .iter()
        .find(|node| node.id == step.from_node_id)
        .cloned()
        .unwrap_or_else(|| GraphNode {
            id: step.from_node_id.clone(),
            spec_id: None,
            graph_id: None,
            name: step.from_node_id.clone(),
            kind: GraphNodeKind::Gate,
            config: Value::Null,
            position: 0,
            created_at: chrono::Utc::now(),
        })
}

fn status_outcome(
    task: &ParallelBranchTask,
    ran_agent: bool,
    execution: NodeExecution,
) -> BranchOutcome {
    BranchOutcome {
        route: task.route.clone(),
        status: BranchStatus::from_execution(execution.status),
        output: execution.output,
        summary: execution.summary,
        ran_agent,
    }
}

fn fail_outcome(task: &ParallelBranchTask, ran_agent: bool, message: String) -> BranchOutcome {
    BranchOutcome {
        route: task.route.clone(),
        status: BranchStatus::Fail,
        output: serde_json::json!({ "error": message }),
        summary: message,
        ran_agent,
    }
}

fn done_outcome(
    task: &ParallelBranchTask,
    ran_agent: bool,
    outcome: SpecExecutionOutcome,
) -> BranchOutcome {
    match outcome {
        SpecExecutionOutcome::Completed {
            summary,
            ran_agent: outcome_ran,
        } => BranchOutcome {
            route: task.route.clone(),
            status: BranchStatus::Pass,
            output: serde_json::json!({ "summary": summary }),
            summary,
            ran_agent: ran_agent || outcome_ran,
        },
        SpecExecutionOutcome::Idle { summary } => BranchOutcome {
            route: task.route.clone(),
            status: BranchStatus::Pass,
            output: serde_json::json!({ "summary": summary }),
            summary,
            ran_agent,
        },
        SpecExecutionOutcome::Failed(summary) | SpecExecutionOutcome::Blocked(summary) => {
            fail_outcome(task, ran_agent, summary)
        }
        SpecExecutionOutcome::Paused | SpecExecutionOutcome::Superseded => {
            BranchOutcome::interrupted(
                &task.route,
                format!(
                    "Parallel branch '{}' stopped: the dispatch ended early.",
                    task.route
                ),
            )
        }
        SpecExecutionOutcome::Parked => fail_outcome(
            task,
            ran_agent,
            format!(
                "Parallel branch '{}': approval nodes cannot run inside a parallel branch.",
                task.route
            ),
        ),
        SpecExecutionOutcome::AwaitingApproval => fail_outcome(
            task,
            ran_agent,
            format!(
                "Parallel branch '{}': approval nodes cannot run inside a parallel branch.",
                task.route
            ),
        ),
    }
}

/// Mark this branch's currently-executing node for the cancel path.
fn set_active_branch_node(task: &ParallelBranchTask, node_id: &str) {
    if let Ok(mut active) = task.active.lock() {
        active.insert(task.route.clone(), node_id.to_string());
    }
}

/// Clear this branch's active marker after its step settled.
fn clear_active_branch_node(task: &ParallelBranchTask) {
    if let Ok(mut active) = task.active.lock() {
        active.remove(task.route.as_str());
    }
}
