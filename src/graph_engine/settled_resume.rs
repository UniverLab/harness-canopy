//! Settled resume: a paused spec whose last recorded run already finished
//! with a verdict replays that verdict through the normal step machinery,
//! so the resume continues along the edge the verdict selects instead of
//! running the finished node again. Interrupted, running, waiting and
//! verdict-less ensemble rows keep the rerun path in `resolve_spec_start`.
use super::approval::approval_terminal_summary;
use super::*;

/// A node whose recorded verdict a resumed spec routes without running it
/// again.
pub(crate) struct SettledStep {
    pub(crate) from_node_id: String,
    pub(crate) run: GraphNodeRun,
}

/// The settled step a resume replays, when the spec's last recorded run
/// finished `Pass` or `Fail` and its verdict can route onward. `None`
/// means the resume reruns the cursor exactly as before.
pub(crate) fn settled_resume_step(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    ensembles: &[EnsembleDetails],
    existing_runs: &[GraphNodeRun],
) -> Option<SettledStep> {
    let last = existing_runs.last()?;
    if !matches!(last.status, GraphRunStatus::Pass | GraphRunStatus::Fail) {
        return None;
    }
    if !nodes.iter().any(|node| node.id == last.node_id) {
        return None;
    }
    // A run cut short out of band (a daemon restart reconciled to `Fail`, or
    // a shutdown sweep) never settled a verdict: it reruns like an
    // interrupted node, not a failure to route.
    if routing::run_was_terminated_out_of_band(last) {
        return None;
    }
    // A verdict-less step (an ensemble that never reached quorum) has no
    // outcome to route; it reruns like an interrupted node.
    if last
        .output
        .as_ref()
        .and_then(|output| output.get("no_verdict"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    // An ensemble settles only through its join. A member row on its own
    // means the ensemble never finished, so the resume reruns it.
    if ensembles
        .iter()
        .any(|details| details.members.iter().any(|m| m.node_id == last.node_id))
    {
        return None;
    }
    // A parallel block's router and branches are resumed by the block's own
    // resume path (`resolve_parallel_block_resume`), never replayed here.
    if is_parallel_block_router_or_branch(nodes, edges, ensembles, &last.node_id) {
        return None;
    }
    Some(SettledStep {
        from_node_id: last.node_id.clone(),
        run: last.clone(),
    })
}

fn is_parallel_block_router_or_branch(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    ensembles: &[EnsembleDetails],
    node_id: &str,
) -> bool {
    validate_parallel_blocks(nodes, edges, ensembles)
        .ok()
        .is_some_and(|blocks| {
            blocks
                .iter()
                .any(|block| block.router_id == node_id || block.member_node_ids.contains(node_id))
        })
}

impl GraphEngine {
    /// Replay a settled step through [`Self::apply_spec_step`], so routing,
    /// output retention and completion or failure with no matching edge
    /// behave exactly as if the node had just finished.
    pub(crate) async fn run_settled_step(
        &self,
        ctx: &SpecStepCtx<'_>,
        state: &mut SpecRunState,
        settled: SettledStep,
    ) -> Result<SpecExecutionOutcome> {
        let node = ctx.nodes_by_id.get(settled.from_node_id.as_str());
        let node_name = node.map_or_else(|| settled.from_node_id.clone(), |node| node.name.clone());
        let summary = match node {
            Some(node) if node.kind == GraphNodeKind::Approval => {
                approval_terminal_summary(node, &settled.run)
            }
            _ => format!(
                "Node '{node_name}' already settled ({:?}); resumed at the next node.",
                settled.run.status
            ),
        };
        state.previous_node_name = Some(node_name);
        let step = NodeStepResult {
            execution: NodeExecution {
                status: settled.run.status,
                output: settled.run.output.clone().unwrap_or(Value::Null),
                summary,
            },
            from_node_id: settled.from_node_id,
            run_id: Some(settled.run.id),
            had_infra_crash: false,
        };
        match self.apply_spec_step(ctx, state, step).await? {
            SpecLoopFlow::Done(outcome) => Ok(outcome),
            SpecLoopFlow::Continue => self.run_spec_loop(ctx, state).await,
        }
    }
}
