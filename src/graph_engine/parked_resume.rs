//! Resume of a decided parked item at an item boundary. The item's spec (or
//! idea placeholder) runs again through `run_spec` with `is_resume` set, so
//! the FIX-148 resolution (`resolve_spec_start_with_approval`) restores the
//! node outputs and routes along the `pass` or `fail` edge the verdict
//! chose; no node before the approval runs again. Design: the `approval`
//! queue notes in `docs/graphs-execution.md`.
use super::*;
use crate::db::graphs::ResumableItem;
use crate::domain::graphs::GraphIdea;
use std::sync::atomic::{AtomicBool, Ordering};

/// A resume dispatch context: the same graph, workdir and generation as the
/// loop it runs in, but marked as a resume so the settled approval routes.
fn resume_ctx<'a>(ctx: &DispatchCtx<'a>) -> DispatchCtx<'a> {
    let activity = &ctx.run_activity;
    DispatchCtx {
        lp: ctx.lp,
        graph_id: ctx.graph_id,
        workdir: ctx.workdir,
        is_resume: true,
        directed: None,
        claimed_at: ctx.claimed_at,
        idle_run: ctx.idle_run,
        run_activity: RunActivity {
            generation: activity.generation,
            agent_ran: AtomicBool::new(activity.agent_ran.load(Ordering::SeqCst)),
            fail_edge_routed: AtomicBool::new(activity.fail_edge_routed.load(Ordering::SeqCst)),
        },
        daemon_trigger: ctx.daemon_trigger,
        watch_fire: ctx.watch_fire.clone(),
    }
}

/// Carry the run-scoped activity a resume dispatch recorded back into the
/// loop's own context, so the idle rule still sees it.
fn absorb_activity(into: &RunActivity, from: &RunActivity) {
    if from.agent_ran.load(Ordering::SeqCst) {
        into.agent_ran.store(true, Ordering::SeqCst);
    }
    if from.fail_edge_routed.load(Ordering::SeqCst) {
        into.fail_edge_routed.store(true, Ordering::SeqCst);
    }
}

/// The idle and agent flags one spec outcome contributes to a loop.
fn outcome_flags(outcome: &SpecExecutionOutcome) -> (bool, bool) {
    match outcome {
        SpecExecutionOutcome::Idle { .. } => (true, false),
        SpecExecutionOutcome::Completed { ran_agent, .. } => (false, *ran_agent),
        _ => (false, false),
    }
}

impl GraphEngine {
    /// Resume the oldest decided parked item of the graph, if there is one.
    /// `None` means nothing is resumable, so the caller takes its next item.
    pub(crate) async fn resume_next_parked(
        &self,
        ctx: &DispatchCtx<'_>,
        completed_specs: &mut Vec<(String, String)>,
    ) -> Result<Option<BoundLoopResult>> {
        let Some(item) = self.db.next_resumable_parked_item(ctx.graph_id)? else {
            return Ok(None);
        };
        self.resume_parked_item(ctx, &item, completed_specs)
            .await
            .map(Some)
    }

    async fn resume_parked_item(
        &self,
        ctx: &DispatchCtx<'_>,
        item: &ResumableItem,
        completed_specs: &mut Vec<(String, String)>,
    ) -> Result<BoundLoopResult> {
        let spec = self
            .db
            .list_graph_specs(ctx.graph_id)?
            .into_iter()
            .find(|spec| spec.id == item.spec_id)
            .ok_or_else(|| anyhow!("Graph spec '{}' not found.", item.spec_id))?;
        let running_idea = self.mark_resumed_running(ctx, item, &spec)?;
        let verdict = if item.approved {
            "approved"
        } else {
            "rejected"
        };
        let item_name = match &running_idea {
            Some(idea) => idea.title.clone().unwrap_or_else(|| idea.idea.clone()),
            None => spec.name.clone(),
        };
        activity::record(
            &self.db,
            activity::GraphEvent {
                graph_id: ctx.graph_id,
                graph_name: &ctx.lp.name,
                workdir: ctx.workdir,
                spec_id: Some(&spec.id),
                node_id: None,
                run_id: Some(&item.run_id),
                kind: activity::GraphEventKind::Note,
                message: format!(
                    "approval resumed: {} ({}) after {}",
                    item.node_name, item_name, verdict
                ),
                payload: None,
            },
        );
        let resumed = resume_ctx(ctx);
        let outcome = self.run_spec(&resumed, &spec, None).await?;
        absorb_activity(&ctx.run_activity, &resumed.run_activity);
        let (idle, agent_ran) = outcome_flags(&outcome);
        let flow = match running_idea {
            Some(idea) => {
                self.settle_queued_idea(outcome, &spec, ctx, completed_specs, &idea)
                    .await?
            }
            None => match self
                .handle_spec_outcome(outcome, &spec, ctx, completed_specs)
                .await?
            {
                SpecOutcomeAction::Continue => DispatchFlow::Continue,
                SpecOutcomeAction::Pause => DispatchFlow::Stop,
            },
        };
        Ok(BoundLoopResult {
            flow,
            idle,
            agent_ran,
        })
    }

    /// Set the resumed item's row and spec to `running`. Returns the idea row
    /// for a parked idea, `None` for a bound spec.
    fn mark_resumed_running(
        &self,
        ctx: &DispatchCtx<'_>,
        item: &ResumableItem,
        spec: &GraphSpec,
    ) -> Result<Option<GraphIdea>> {
        let idea = match &item.idea_id {
            Some(idea_id) => {
                let moved = self.db.resume_parked_idea(idea_id, chrono::Utc::now())?;
                if !moved {
                    bail!("Parked idea '{idea_id}' changed before its resume.");
                }
                self.db.running_graph_idea(ctx.graph_id)?
            }
            None => None,
        };
        self.db
            .update_graph_spec_status(&spec.id, GraphSpecStatus::Running, None, None)?;
        Ok(idea)
    }
}
