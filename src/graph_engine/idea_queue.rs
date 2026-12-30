//! FIFO idea-queue draining for spec-less graphs (`graph_ideas`).
//!
//! A spec-less graph with no real bound specs runs one idea per placeholder
//! spec: an explicit legacy `idea` first (exactly as today), then every
//! queued `graph_ideas` row in `position` order. Each iteration re-queries
//! `next_pending_graph_idea` live so ideas enqueued mid-run are picked up
//! without restarting the graph.
use super::*;
use crate::domain::graphs::GraphIdea;

/// Whether this unqueued dispatch runs the idea-queue path: the graph has
/// no real (non-blank) bound specs and either an explicit non-blank idea
/// was supplied or queued ideas exist (pending or running).
pub(crate) fn is_idea_queue_dispatch(
    engine: &GraphEngine,
    graph_id: &str,
    idea: Option<&str>,
) -> Result<bool> {
    if engine
        .db
        .list_graph_specs(graph_id)?
        .iter()
        .any(|spec| !spec.name.trim().is_empty())
    {
        return Ok(false);
    }
    if idea.map(|text| !text.trim().is_empty()).unwrap_or(false) {
        return Ok(true);
    }
    if engine.db.has_pending_graph_ideas(graph_id)? {
        return Ok(true);
    }
    if engine.db.running_graph_idea(graph_id)?.is_some() {
        return Ok(true);
    }
    // A decided parked idea alone still needs the drain to resume it.
    Ok(engine.db.next_resumable_parked_item(graph_id)?.is_some())
}

impl GraphEngine {
    /// Unqueued dispatch for a spec-less idea-queue graph: an explicit
    /// legacy idea first (purge + placeholder + bound loop, exactly as
    /// today), then the queue drain, then a single `finish_dispatch`.
    /// A `Stop` anywhere ends the dispatch without finishing, as today.
    pub(crate) async fn run_unqueued_idea_dispatch(
        &self,
        ctx: &DispatchCtx<'_>,
        graph_id: &str,
        idea: Option<String>,
        completed_specs: &mut Vec<(String, String)>,
    ) -> Result<()> {
        let mut idle = false;
        let mut agent_ran = false;
        if let Some(text) = idea.filter(|text| !text.trim().is_empty()) {
            self.ensure_placeholder_spec(ctx, graph_id, Some(text))
                .await?;
            let bound = self.run_bound_spec_loop(ctx, completed_specs).await?;
            idle |= bound.idle;
            agent_ran |= bound.agent_ran;
            if bound.flow == DispatchFlow::Stop {
                return Ok(());
            }
        }
        let drained = self
            .run_idea_queue_loop(ctx, graph_id, completed_specs)
            .await?;
        idle |= drained.idle;
        agent_ran |= drained.agent_ran;
        if drained.flow == DispatchFlow::Stop {
            return Ok(());
        }
        self.finish_dispatch(ctx, None, completed_specs, idle, agent_ran)
            .await?;
        self.relaunch_if_ideas_arrived(graph_id);
        Ok(())
    }

    /// Drain queued ideas FIFO: resume/reconcile the `Running` row first,
    /// then one placeholder spec per pending idea until the queue is empty,
    /// the graph pauses, or an idea fails/blocks.
    pub(crate) async fn run_idea_queue_loop(
        &self,
        ctx: &DispatchCtx<'_>,
        graph_id: &str,
        completed_specs: &mut Vec<(String, String)>,
    ) -> Result<BoundLoopResult> {
        let mut idle = false;
        let mut agent_ran = false;
        if self.resume_running_idea(ctx, completed_specs).await? == DispatchFlow::Stop {
            return Ok(BoundLoopResult {
                flow: DispatchFlow::Stop,
                idle,
                agent_ran,
            });
        }
        loop {
            if self.is_paused(graph_id)? {
                return Ok(BoundLoopResult {
                    flow: DispatchFlow::Stop,
                    idle,
                    agent_ran,
                });
            }
            // A decided parked idea resumes before the next pending one.
            if let Some(resumed) = self.resume_next_parked(ctx, completed_specs).await? {
                idle |= resumed.idle;
                agent_ran |= resumed.agent_ran;
                if resumed.flow == DispatchFlow::Stop {
                    return Ok(BoundLoopResult {
                        flow: DispatchFlow::Stop,
                        idle,
                        agent_ran,
                    });
                }
                continue;
            }
            let Some(next) = self.db.next_pending_graph_idea(graph_id)? else {
                break;
            };
            self.purge_terminal_placeholder_specs(graph_id)?;
            let position = self.next_placeholder_position(graph_id)?;
            let mut placeholder = no_spec_placeholder(graph_id, position);
            placeholder.description = Some(next.idea.clone());
            // The placeholder goes in before the idea is marked `running`:
            // a failed insert (e.g. the (graph_id, position) unique index
            // already held by a real spec at position 0) must leave the idea
            // `pending`, not stranded `running`.
            self.db.insert_graph_spec(&placeholder)?;
            let started_at = chrono::Utc::now();
            if !self.db.update_graph_idea_status(
                &next.id,
                GraphIdeaStatus::Running,
                Some(started_at),
                None,
                None,
            )? {
                self.db.delete_graph_spec(&placeholder.id)?;
                continue;
            }
            if let Err(error) = self.persist_run_idea(graph_id, Some(&next.idea)) {
                self.db.update_graph_idea_status(
                    &next.id,
                    GraphIdeaStatus::Pending,
                    None,
                    None,
                    None,
                )?;
                self.db.delete_graph_spec(&placeholder.id)?;
                return Err(error);
            }
            let outcome = self.run_spec(ctx, &placeholder, None).await?;
            match &outcome {
                SpecExecutionOutcome::Idle { .. } => idle = true,
                SpecExecutionOutcome::Completed { ran_agent, .. } => agent_ran |= ran_agent,
                _ => {}
            }
            let mut running = next;
            running.started_at = Some(started_at);
            if self
                .settle_queued_idea(outcome, &placeholder, ctx, completed_specs, &running)
                .await?
                == DispatchFlow::Stop
            {
                return Ok(BoundLoopResult {
                    flow: DispatchFlow::Stop,
                    idle,
                    agent_ran,
                });
            }
        }
        Ok(BoundLoopResult {
            flow: DispatchFlow::Continue,
            idle,
            agent_ran,
        })
    }

    /// Resume the `Running` idea's placeholder spec, or reconcile the row
    /// when its spec already settled (e.g. an explicit idea ran it above).
    /// `Stop` ends the dispatch; `Continue` drains pending ideas next.
    async fn resume_running_idea(
        &self,
        ctx: &DispatchCtx<'_>,
        completed_specs: &mut Vec<(String, String)>,
    ) -> Result<DispatchFlow> {
        let Some(running) = self.db.running_graph_idea(ctx.graph_id)? else {
            return Ok(DispatchFlow::Continue);
        };
        let Some(spec) = self.idea_resume_spec(&running)? else {
            self.reconcile_finished_running_idea(&running)?;
            return Ok(DispatchFlow::Continue);
        };
        let outcome = self.run_spec(ctx, &spec, None).await?;
        self.settle_queued_idea(outcome, &spec, ctx, completed_specs, &running)
            .await
    }

    /// The non-terminal blank placeholder spec the `Running` idea executes,
    /// if it still has one to resume.
    fn idea_resume_spec(&self, idea: &GraphIdea) -> Result<Option<GraphSpec>> {
        Ok(self
            .db
            .list_graph_specs(&idea.graph_id)?
            .into_iter()
            .find(|spec| {
                is_no_spec_placeholder(spec)
                    && spec.description.as_deref() == Some(idea.idea.as_str())
                    && !matches!(
                        spec.status,
                        GraphSpecStatus::Completed | GraphSpecStatus::Skipped
                    )
            }))
    }

    /// A `Running` idea whose placeholder spec already settled gets the
    /// spec's terminal status mirrored onto its row so it never strands.
    /// `Failed` rows keep their error unset here — the dispatch that failed
    /// the spec already recorded the failure on the graph. With no blank
    /// placeholder at all the spec never ran, so the idea returns to
    /// `Pending` for the drain loop to pick up.
    fn reconcile_finished_running_idea(&self, running: &GraphIdea) -> Result<()> {
        let blanks: Vec<GraphSpec> = self
            .db
            .list_graph_specs(&running.graph_id)?
            .into_iter()
            .filter(|spec| {
                is_no_spec_placeholder(spec)
                    && spec.description.as_deref() == Some(running.idea.as_str())
            })
            .collect();
        if blanks.is_empty() {
            self.db.update_graph_idea_status(
                &running.id,
                GraphIdeaStatus::Pending,
                None,
                None,
                None,
            )?;
            return Ok(());
        }
        let terminal = blanks.into_iter().find_map(|spec| match spec.status {
            GraphSpecStatus::Completed | GraphSpecStatus::Skipped => {
                Some(GraphIdeaStatus::Completed)
            }
            GraphSpecStatus::Failed => Some(GraphIdeaStatus::Failed),
            _ => None,
        });
        if let Some(status) = terminal {
            self.db.update_graph_idea_status(
                &running.id,
                status,
                running.started_at,
                Some(chrono::Utc::now()),
                None,
            )?;
        }
        Ok(())
    }

    /// Settle one idea row from its placeholder spec's outcome, reusing
    /// [`Self::handle_spec_outcome`] for the spec-level effects (completed
    /// bookkeeping, hooks, fail/block) and adding the row bookkeeping:
    /// `Completed`/`Idle` complete the row, `Failed` fails it, and any
    /// waiting hold leaves it `Running` so resume continues the same item.
    pub(crate) async fn settle_queued_idea(
        &self,
        outcome: SpecExecutionOutcome,
        spec: &GraphSpec,
        ctx: &DispatchCtx<'_>,
        completed_specs: &mut Vec<(String, String)>,
        idea: &GraphIdea,
    ) -> Result<DispatchFlow> {
        let now = chrono::Utc::now();
        match &outcome {
            SpecExecutionOutcome::Completed { .. } | SpecExecutionOutcome::Idle { .. } => {
                let action = self
                    .handle_spec_outcome(outcome, spec, ctx, completed_specs)
                    .await?;
                self.db.update_graph_idea_status(
                    &idea.id,
                    GraphIdeaStatus::Completed,
                    idea.started_at,
                    Some(now),
                    None,
                )?;
                Ok(match action {
                    SpecOutcomeAction::Continue => DispatchFlow::Continue,
                    SpecOutcomeAction::Pause => DispatchFlow::Stop,
                })
            }
            SpecExecutionOutcome::Failed(summary) => {
                let summary = summary.clone();
                let action = self
                    .handle_spec_outcome(outcome, spec, ctx, completed_specs)
                    .await?;
                self.db.update_graph_idea_status(
                    &idea.id,
                    GraphIdeaStatus::Failed,
                    idea.started_at,
                    Some(now),
                    Some(&summary),
                )?;
                Ok(match action {
                    SpecOutcomeAction::Continue => DispatchFlow::Continue,
                    SpecOutcomeAction::Pause => DispatchFlow::Stop,
                })
            }
            // A parked idea keeps its `parked` row; the drain takes the next one.
            SpecExecutionOutcome::Parked => Ok(DispatchFlow::Continue),
            SpecExecutionOutcome::Paused
            | SpecExecutionOutcome::Superseded
            | SpecExecutionOutcome::AwaitingApproval
            | SpecExecutionOutcome::Blocked(_) => {
                let action = self
                    .handle_spec_outcome(outcome, spec, ctx, completed_specs)
                    .await?;
                Ok(match action {
                    SpecOutcomeAction::Continue => DispatchFlow::Continue,
                    SpecOutcomeAction::Pause => DispatchFlow::Stop,
                })
            }
        }
    }

    /// Race-free drain tail: an idea enqueued in the completion window
    /// (after the last live `next_pending` miss, before `finish_dispatch`
    /// flipped the graph to `Completed`) would otherwise strand. Re-launch
    /// background draining once so no enqueued idea is ever left behind.
    fn relaunch_if_ideas_arrived(&self, graph_id: &str) {
        match self.db.has_pending_graph_ideas(graph_id) {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                tracing::error!(
                    "Could not check queued ideas after graph '{}' completed: {error:#}",
                    graph_id
                );
                return;
            }
        }
        let engine = self.clone();
        let graph_id = graph_id.to_string();
        tokio::spawn(async move {
            if let Err(error) = engine.run_graph(graph_id, None, None, None, None).await {
                tracing::error!("Failed to relaunch idea queue drain: {error:#}");
            }
        });
    }
}

#[cfg(test)]
mod tests;
