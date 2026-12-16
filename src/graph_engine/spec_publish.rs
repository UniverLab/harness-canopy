//! Spec outcome publishing: the `node_finished` activity records for agent
//! and check/gate nodes. Split from [`run_spec`](super::run_spec) so that
//! file stays under the lab's 800-line limit; behaviour is unchanged.

use super::*;

impl GraphEngine {
    pub(crate) fn publish_node_outcome(
        &self,
        ctx: &SpecStepCtx<'_>,
        node: &GraphNode,
        execution: &NodeExecution,
        run_id: &str,
    ) {
        match node.kind {
            GraphNodeKind::Agent => {
                self.publish_agent_node_outcome(ctx, node, execution, run_id);
            }
            GraphNodeKind::Check | GraphNodeKind::Gate
                if execution.status != GraphRunStatus::Pass =>
            {
                self.publish_check_node_outcome(ctx, node, execution, run_id);
            }
            _ => {}
        }
    }

    /// CM46: the `node_finished` payload — verdict, executed platform/model and
    /// wall-clock duration, the fields a reader scans for.
    fn node_finished_payload(
        &self,
        node: &GraphNode,
        execution: &NodeExecution,
        run_id: &str,
    ) -> Value {
        let (platform, model) = executed_pair_for_node(node);
        let duration_s = self
            .db
            .get_graph_run(run_id)
            .ok()
            .flatten()
            .and_then(|run| {
                run.completed_at
                    .map(|done| (done - run.started_at).num_seconds())
            });
        serde_json::json!({
            "verdict": execution.status.as_str(),
            "platform": platform,
            "model": model,
            "duration_s": duration_s,
        })
    }

    pub(crate) fn publish_agent_node_outcome(
        &self,
        ctx: &SpecStepCtx<'_>,
        node: &GraphNode,
        execution: &NodeExecution,
        run_id: &str,
    ) {
        let reason = if execution.status == GraphRunStatus::Pass {
            None
        } else {
            failure_reason_text(&execution.output, &execution.summary)
        };
        activity::record(
            &self.db,
            activity::GraphEvent {
                graph_id: &ctx.lp.id,
                graph_name: &ctx.lp.name,
                workdir: ctx.workdir,
                spec_id: Some(&ctx.spec.id),
                node_id: Some(&node.id),
                run_id: Some(run_id),
                kind: activity::GraphEventKind::NodeFinished,
                message: match (execution.status, &reason) {
                    (GraphRunStatus::Pass, _) => format!("Node '{}' passed.", node.name),
                    (_, Some(reason)) => format!("Node '{}' failed: {reason}", node.name),
                    (_, None) => format!("Node '{}' failed.", node.name),
                },
                payload: Some(self.node_finished_payload(node, execution, run_id)),
            },
        );
    }

    pub(crate) fn publish_check_node_outcome(
        &self,
        ctx: &SpecStepCtx<'_>,
        node: &GraphNode,
        execution: &NodeExecution,
        run_id: &str,
    ) {
        let exit_code = execution
            .output
            .get("exit_code")
            .and_then(serde_json::Value::as_i64);
        activity::record(
            &self.db,
            activity::GraphEvent {
                graph_id: &ctx.lp.id,
                graph_name: &ctx.lp.name,
                workdir: ctx.workdir,
                spec_id: Some(&ctx.spec.id),
                node_id: Some(&node.id),
                run_id: Some(run_id),
                kind: activity::GraphEventKind::NodeFinished,
                message: match exit_code {
                    Some(code) => format!(
                        "Node '{}' ({}) failed: exit {code}.",
                        node.name,
                        node.kind.as_str()
                    ),
                    None => format!("Node '{}' ({}) failed.", node.name, node.kind.as_str()),
                },
                payload: Some(self.node_finished_payload(node, execution, run_id)),
            },
        );
    }
}
