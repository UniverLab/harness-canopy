use super::verdict_shutdown::merge_process_record;
use super::*;

/// the directed-start activity message — the start node, the
/// nodes skipped between Start and it, the outputs reused (by node and run
/// id), and the counter restart.
fn directed_start_message(
    spec_label: &str,
    target: &super::directed::DirectedTarget,
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    existing_runs: &[GraphNodeRun],
) -> String {
    let skipped = if target.skipped_nodes.is_empty() {
        String::new()
    } else {
        format!(" [{}]", target.skipped_nodes.join(", "))
    };
    let reused = reused_output_records(
        nodes,
        edges,
        &target.start_node_ids,
        &target.entry,
        existing_runs,
    );
    let reused = if reused.is_empty() {
        "none".to_string()
    } else {
        reused
            .iter()
            .map(|(name, run_id)| format!("{name} ({run_id})"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "Directed run: spec {} starts at {}; skipped {} node(s){}; \
         reused outputs: {reused}; iteration counters restarted at 1.",
        spec_label,
        target.label,
        target.skipped_nodes.len(),
        skipped
    )
}

/// Records the directed-start activity event for `start` when it targets
/// `spec`; an unresolvable target records nothing (the dispatch already
/// refused it upstream).
fn record_directed_start(
    db: &Database,
    lp: &crate::domain::graphs::Graph,
    workdir: &str,
    spec: &GraphSpec,
    graph: (&[GraphNode], &[GraphEdge], &[EnsembleDetails]),
    existing_runs: &[GraphNodeRun],
    start: &DirectedStart,
) {
    let (nodes, edges, ensembles) = graph;
    let Ok(target) = resolve_directed_target(&start.node_arg, nodes, edges, ensembles) else {
        return;
    };
    activity::record(
        db,
        activity::GraphEvent {
            graph_id: &lp.id,
            graph_name: &lp.name,
            workdir,
            spec_id: Some(&spec.id),
            node_id: None,
            run_id: None,
            kind: activity::GraphEventKind::SpecStarted,
            message: directed_start_message(
                &activity::spec_label(spec),
                &target,
                nodes,
                edges,
                existing_runs,
            ),
            payload: None,
        },
    );
}

/// Everything [`GraphEngine::begin_spec_dispatch`] needs from a spec's
/// loaded graph to record the dispatch start.
struct SpecDispatchStart<'a> {
    lp: &'a Graph,
    spec: &'a GraphSpec,
    spec_details: &'a GraphSpecDetails,
    workdir: &'a str,
    is_resume: bool,
    directed: Option<&'a DirectedStart>,
    nodes: &'a [GraphNode],
    edges: &'a [GraphEdge],
    ensembles: &'a [EnsembleDetails],
    existing_runs: &'a [GraphNodeRun],
}

impl GraphEngine {
    /// Resolve the spec's git baseline, record `spec_started`, flip the
    /// spec to `running`, and log the directed start on the activity feed.
    /// Returns `(spec_start_head, spec_committed_head)`.
    async fn begin_spec_dispatch(
        &self,
        input: &SpecDispatchStart<'_>,
    ) -> Result<(Option<String>, Option<String>)> {
        let is_directed = input.directed.is_some();
        let (spec_start_head, spec_start_dirty, spec_committed_head) = self
            .resolve_spec_baseline(
                &input.lp.id,
                input.spec,
                input.spec_details,
                input.workdir,
                input.is_resume,
                is_directed,
            )
            .await?;
        self.record_spec_started(
            input.lp,
            input.spec,
            input.workdir,
            spec_start_head.as_deref(),
            spec_start_dirty,
        );

        let _ = persist_bookkeeping("update_graph_spec_status", || {
            self.db.update_graph_spec_status(
                &input.spec.id,
                GraphSpecStatus::Running,
                Some(chrono::Utc::now()),
                None,
            )
        })?;

        // record the directed start on the run's activity feed —
        // the start node, the nodes skipped between Start and it, the
        // outputs reused (by node and run id), and the counter restart.
        if let Some(start) = input.directed {
            record_directed_start(
                &self.db,
                input.lp,
                input.workdir,
                input.spec,
                (input.nodes, input.edges, input.ensembles),
                input.existing_runs,
                start,
            );
        }
        Ok((spec_start_head, spec_committed_head))
    }

    /// Run one spec's node graph to completion, pause, or failure.
    ///
    /// `is_resume` (see [`Self::run_graph_dispatch`]) governs whether
    /// `{{spec_start_head}}` may be inherited from a value this spec already
    /// persisted (only valid when this call is genuinely continuing the same
    /// in-flight attempt) or must be captured fresh (every other case,
    /// including a spec that is stuck `running` from an unrelated, never-reset
    /// prior attempt).
    pub(crate) async fn run_spec(
        &self,
        ctx: &DispatchCtx<'_>,
        spec: &GraphSpec,
        queue_id: Option<&str>,
    ) -> Result<SpecExecutionOutcome> {
        let lp = ctx.lp;
        let workdir = ctx.workdir;
        let is_resume = ctx.is_resume;
        // A directed run names one spec: every other spec this dispatch
        // executes runs normally, exactly as the per-call filter at each
        // former call site ensured.
        let directed = ctx.directed.filter(|d| d.spec_id == spec.id);
        let idle_run = ctx.idle_run;
        let spec_details = self
            .db
            .get_graph_spec_details(&spec.id)?
            .ok_or_else(|| anyhow!("Graph spec '{}' not found.", spec.id))?;
        let graph_nodes = self.db.list_graph_nodes_for_graph(&lp.id)?;
        let graph_edges = self.db.list_graph_edges_for_graph(&lp.id)?;

        let load = self
            .load_spec_graph(lp, spec, &spec_details, &graph_nodes, &graph_edges, workdir)
            .await?;
        let (nodes, edges, ensembles) = match load {
            SpecGraphLoad::Ready {
                nodes,
                edges,
                ensembles,
            } => (nodes, edges, ensembles),
            SpecGraphLoad::NoNodes(outcome) => return Ok(outcome),
        };

        let nodes_by_id = build_nodes_by_id(nodes);
        // B37: whether this graph designates a committer at all. Resolved
        // once from whichever graph won the precedence above, so a spec-level
        // graph and the top-level fallback each answer for themselves.
        let enforce_commit_rights = graph_enforces_commit_rights(nodes, &ensembles);
        let existing_runs = self.db.list_graph_runs_for_spec(&spec.id)?;
        let all_node_names: Vec<String> = nodes.iter().map(|n| n.name.clone()).collect();
        // FEAT-98: `resolve_spec_start_with_approval` layers the
        // resume-after-approval routing on top of the normal start
        // resolution — a settled `approval` gate's verdict routes down the
        // matching `pass`/`fail` edge, or terminates the spec when none
        // matches.
        let start = approval::resolve_spec_start_with_approval(
            nodes,
            edges,
            spec,
            &existing_runs,
            &ensembles,
            is_resume,
            directed,
        )?;
        let approval::SpecStartResolution {
            cursor,
            node_outputs,
            previous_output: resume_previous_output,
            iterations,
            approval_terminal,
            approval_routed_node_name,
        } = start;
        let (spec_start_head, spec_committed_head) = self
            .begin_spec_dispatch(&SpecDispatchStart {
                lp,
                spec,
                spec_details: &spec_details,
                workdir,
                is_resume,
                directed,
                nodes,
                edges,
                ensembles: &ensembles,
                existing_runs: &existing_runs,
            })
            .await?;

        // RS2: session ids captured for each node during THIS dispatch, so a
        // fail-edge bounce back to a node can resume its prior session instead
        // of cold-starting. In-memory only and local to this call.
        // CM26: round-robin's per-spec pinned member index. Same lifetime:
        // fresh per spec dispatch.
        // RS3: the context group this spec belongs to within the running
        // queue, if any. The ONE deliberate exception to RS2's "first visit
        // is cold" rule.
        let spec_group = self.spec_group_for(queue_id, &spec.id)?;

        let mut state = SpecRunState {
            cursor,
            node_outputs,
            resume_previous_output,
            iterations,
            previous_node_name: approval_routed_node_name,
            spec_committed_head,
            resumable_sessions: HashMap::new(),
            round_robin_pins: HashMap::new(),
            ran_agent: false,
        };
        let ctx = SpecStepCtx {
            lp,
            spec,
            workdir,
            queue_id,
            enforce_commit_rights,
            edges,
            ensembles: &ensembles,
            nodes_by_id: &nodes_by_id,
            all_node_names: &all_node_names,
            spec_start_head: spec_start_head.as_deref(),
            spec_group: spec_group.as_deref(),
            idle_run,
            run_activity: &ctx.run_activity,
            fire: dispatch_fire_ctx(ctx),
        };

        // FEAT-98: a settled approval gate with no matching outgoing edge
        // terminates the spec on the recorded verdict without running any
        // downstream node.
        if let Some(terminal) = approval_terminal {
            return self
                .run_settled_approval_terminal(&ctx, &mut state, terminal)
                .await;
        }
        self.run_spec_loop(&ctx, &mut state).await
    }

    /// RS3: the context group this spec belongs to within the running queue,
    /// if any.
    fn spec_group_for(&self, queue_id: Option<&str>, spec_id: &str) -> Result<Option<String>> {
        match queue_id {
            Some(pid) => self.db.queue_member_group(pid, spec_id),
            None => Ok(None),
        }
    }

    pub(crate) async fn run_spec_loop(
        &self,
        ctx: &SpecStepCtx<'_>,
        state: &mut SpecRunState,
    ) -> Result<SpecExecutionOutcome> {
        loop {
            if self.is_paused_busy_tolerant(&ctx.lp.id)? {
                return Ok(SpecExecutionOutcome::Paused);
            }

            let previous_output = current_previous_output(state);

            let budget_key = budget_key(&state.cursor);

            // Reap a `running` row left by a prior attempt at this exact
            // node/ensemble that was never finalized (crashed mid-execution,
            // daemon restarted before its own timeout handler ran, etc.) —
            // B12. Execution here is strictly sequential (one cursor step in
            // flight per spec at a time — an `Ensemble` step's own members
            // run concurrently with each other, but never alongside another
            // step), so anything still `running` at this point can only be a
            // leftover, never the legitimately active run: this iteration's
            // own rows don't exist yet.
            self.reap_stale_cursor_runs(&state.cursor, ctx.ensembles)?;

            let (iteration_value, budget_outcome) =
                self.check_iteration_budget(ctx, state, &budget_key).await?;
            if let Some(outcome) = budget_outcome {
                return Ok(outcome);
            }

            let stepped_cursor = state.cursor.clone();
            let flow = match stepped_cursor {
                SpecCursor::Node(node_id) => busy_backstop_flow(
                    self.run_spec_node_step(
                        ctx,
                        state,
                        &node_id,
                        previous_output.as_ref(),
                        iteration_value,
                    )
                    .await,
                    &node_id,
                )?,
                SpecCursor::Ensemble(ensemble_id) => {
                    let flow = self
                        .run_spec_ensemble_step(
                            ctx,
                            state,
                            &ensemble_id,
                            previous_output.as_ref(),
                            iteration_value,
                        )
                        .await;
                    let from = ctx
                        .ensembles
                        .iter()
                        .find(|details| details.ensemble.id == ensemble_id)
                        .map(|details| details.ensemble.join_node_id.clone())
                        .unwrap_or(ensemble_id);
                    busy_backstop_flow(flow, &from)?
                }
            };
            let step = match flow {
                SpecStepFlow::Done(outcome) => return Ok(outcome),
                SpecStepFlow::Routed(step) => step,
            };
            match self.apply_spec_step(ctx, state, step).await? {
                SpecLoopFlow::Continue => continue,
                SpecLoopFlow::Done(outcome) => return Ok(outcome),
            }
        }
    }

    pub(crate) async fn run_spec_ensemble_step(
        &self,
        ctx: &SpecStepCtx<'_>,
        state: &mut SpecRunState,
        ensemble_id: &str,
        previous_output: Option<&Value>,
        iteration_value: usize,
    ) -> Result<SpecStepFlow> {
        // CM15: the ensemble's KIND, MEMBER SET, shared prompt and crew
        // binding are read from the database HERE, once per dispatch of
        // this ensemble step (NFR3: the whole set in one read, never
        // member-by-member across an await), so a graph_ensemble applied
        // between two dispatches lands on the second (FR2). The
        // launch-time `ensembles` snapshot stays authoritative only for
        // the ensemble's WIRING (entry/exit edges, used by cursor_node_ids
        // / select_next_step), which graph_ensemble still refuses to
        // change while the graph is `running` (FR5). A dispatch already
        // in flight finishes with the configuration it started with.
        let details_fresh = self
            .db
            .get_ensemble_details(ensemble_id)
            .map_err(|e| anyhow!("Ensemble '{}' lookup failed: {e}", ensemble_id))?
            .ok_or_else(|| anyhow!("Ensemble '{}' not found in graph.", ensemble_id))?;
        // CM49 req 5a: lazy crew sync at dispatch, BEFORE any member runs this
        // visit (point (a) holds by construction; the sync's own in-flight
        // guard is the backstop). A pending binding whose crew does not exist
        // yet blocks naming the crew instead of dispatching with no members.
        let details_fresh = match self.db.sync_ensemble_with_crew(ensemble_id)? {
            crate::db::crews::SyncOutcome::Synced { .. } => self
                .db
                .get_ensemble_details(ensemble_id)?
                .ok_or_else(|| anyhow!("Ensemble '{}' not found in graph.", ensemble_id))?,
            crate::db::crews::SyncOutcome::MissingCrew => {
                let crew = details_fresh.ensemble.crew_name.clone().unwrap_or_default();
                let owner = format!("ensemble '{}'", details_fresh.ensemble.name);
                return Ok(SpecStepFlow::Done(SpecExecutionOutcome::Blocked(
                    super::crew_resolve::crew_missing_blocker(&owner, &crew),
                )));
            }
            _ => details_fresh,
        };
        // CM48: resolve availability now, at dispatch — an unavailable member
        // is skipped, and an ensemble with no available member (or a parallel
        // one below `min_pass`) blocks the spec before any member runs. No
        // member is edited; availability is a filter, not a rewrite. The full
        // member list still drives the dispatch: `round_robin_index` indexes
        // it, so the rotation keeps naming the same members whatever the
        // roster says today.
        let available_members = match self.resolve_ensemble_roster(&details_fresh) {
            EnsembleRoster::Blocked(blocker) => {
                return Ok(SpecStepFlow::Done(SpecExecutionOutcome::Blocked(blocker)));
            }
            EnsembleRoster::Ready(members) => members,
        };
        let details = &details_fresh;
        let execution = self
            .execute_ensemble(
                ctx.lp,
                ctx.spec,
                details,
                &available_members,
                previous_output,
                iteration_value,
                ctx.workdir,
                ctx.enforce_commit_rights,
                &state.node_outputs,
                ctx.all_node_names,
                &mut state.resumable_sessions,
                &mut state.round_robin_pins,
            )
            .await?;

        // FR5: ensemble members are agent nodes — a dispatched ensemble
        // ran an agent in this run, so a later check-failure dead end in
        // this run is a failure, never idle. Mirrors the single-node
        // step's `ran_agent` mark in `run_spec_node.rs`.
        state.ran_agent = true;
        ctx.run_activity.agent_ran.store(true, Ordering::SeqCst);

        // CB82: as in the single-node step, for the ensemble join — stamp the
        // join row interrupted and route no edge, starting no further member.
        // Member rows need no marker: the ensemble resume cursor is the join,
        // and members always re-run as a set.
        if self.is_shutting_down() {
            self.stamp_ensemble_join_interrupted(ctx.spec, details)?;
            return Ok(SpecStepFlow::Done(SpecExecutionOutcome::Superseded));
        }

        // CB31: as in the single-node step — a wait-for-completion
        // pause landed on this ensemble step. Its members ran to
        // completion; flag every run of this iteration so a
        // `graph_control` re-run of the step costs no iteration.
        if let Some(outcome) = self
            .pause_after_step_if_requested(ctx, state, iteration_value)
            .await?
        {
            return Ok(SpecStepFlow::Done(outcome));
        }

        Ok(SpecStepFlow::Routed(NodeStepResult {
            execution,
            from_node_id: details.ensemble.join_node_id.clone(),
            run_id: None,
            had_infra_crash: false,
        }))
    }

    /// Settle a node's own verdict against its run row: a row still
    /// `Running` is finalized with this execution, otherwise the row
    /// (written by `graph_complete_node` or the timeout handler) wins
    /// and the execution is rebuilt from it.
    pub(crate) fn resolve_running_node_execution(
        &self,
        run_id: &str,
        execution: NodeExecution,
        run: &GraphNodeRun,
    ) -> Result<NodeExecution> {
        // `Waiting` finalizes like `Running`: the gate settles a refused wait
        // itself, so reaching here still waiting means its write failed — the
        // execution in hand (a refused-wait Fail) is still the right verdict.
        if matches!(
            run.status,
            GraphRunStatus::Running | GraphRunStatus::Waiting
        ) {
            return settle_node_verdict(&self.db, run_id, execution, "update_graph_run_result");
        }
        // A self-reported run keeps its own output; only the process record
        // (ended_after_verdict / session_end) is merged onto it, never the verdict.
        let output = merge_process_record(&self.db, run_id, run, &execution.output);
        Ok(NodeExecution {
            status: run.status,
            output,
            summary: execution.summary,
        })
    }

    /// Post-verdict enforcement, both before routing: commit rights first,
    /// then the read-only fingerprint comparison.
    pub(crate) async fn apply_post_verdict_guards(
        &self,
        ctx: &SpecStepCtx<'_>,
        setup: &NodeAttemptSetup,
        run_id: &str,
        execution: NodeExecution,
    ) -> Result<NodeExecution> {
        let execution = self
            .apply_commit_rights_violation(ctx, setup, run_id, execution)
            .await?;
        self.apply_read_only_violation(ctx, setup, run_id, execution)
            .await
    }

    pub(crate) async fn apply_commit_rights_violation(
        &self,
        ctx: &SpecStepCtx<'_>,
        setup: &NodeAttemptSetup,
        run_id: &str,
        execution: NodeExecution,
    ) -> Result<NodeExecution> {
        let Some(watch) = setup.commit_watch.as_ref() else {
            return Ok(execution);
        };
        let Some(head_after) = watch.violation(ctx.workdir).await else {
            return Ok(execution);
        };
        let node = &setup.node;
        let violation = commit_rights_failure(
            &format!("Node '{}'", node.name),
            &node.id,
            &watch.head_before,
            &head_after,
            ctx.workdir,
            execution.output,
        )
        .await;
        tracing::warn!(
            node = %node.name,
            head_before = %watch.head_before,
            head_after = %head_after,
            "node without commit rights: HEAD moved during its run"
        );
        settle_node_verdict(&self.db, run_id, violation, "update_graph_run_result")
    }

    pub(crate) async fn apply_read_only_violation(
        &self,
        ctx: &SpecStepCtx<'_>,
        setup: &NodeAttemptSetup,
        run_id: &str,
        execution: NodeExecution,
    ) -> Result<NodeExecution> {
        if let Some(watch) = setup.read_only_watch.as_ref() {
            let platform = crate::graph_engine::read_only::node_platform_name(&setup.node);
            if let Some(touched) = watch.violation(platform.as_deref(), ctx.workdir).await? {
                let violation = crate::graph_engine::read_only::read_only_failure(
                    &format!("Node '{}'", setup.node.name),
                    &setup.node.id,
                    &touched,
                    execution.output,
                );
                tracing::warn!(
                    node = %setup.node.name,
                    touched = ?touched.iter().map(|(p, _)| p).collect::<Vec<_>>(),
                    "read-only node changed the working tree"
                );
                return settle_node_verdict(&self.db, run_id, violation, "update_graph_run_result");
            }
            return Ok(execution);
        }
        if setup.read_only_unenforced_non_git {
            let mut output = execution.output.clone();
            if let Value::Object(map) = &mut output {
                map.insert(
                    "read_only".to_string(),
                    Value::String(
                        crate::graph_engine::read_only::read_only_not_enforced_message()
                            .to_string(),
                    ),
                );
            } else {
                output = serde_json::json!({
                    "node_output": execution.output,
                    "read_only": crate::graph_engine::read_only::read_only_not_enforced_message(),
                });
            }
            return settle_node_verdict(
                &self.db,
                run_id,
                NodeExecution {
                    output,
                    ..execution
                },
                "update_graph_run_result",
            );
        }
        Ok(execution)
    }

    pub(crate) async fn enforce_commit_ancestry(
        &self,
        ctx: &SpecStepCtx<'_>,
        state: &mut SpecRunState,
        setup: &NodeAttemptSetup,
        run_id: &str,
        execution: NodeExecution,
        had_infra_crash: bool,
    ) -> Result<(NodeExecution, bool)> {
        let (execution, had_infra_crash, ancestry_broken) = self
            .check_commit_ancestry(ctx, setup, run_id, execution, had_infra_crash)
            .await?;
        // C15: only write spec_committed_head when ancestry check
        // passed (or was skipped). A broken ancestry means the start
        // head is orphaned — recording a committed head would mask
        // the problem.
        if ancestry_broken {
            return Ok((execution, had_infra_crash));
        }
        let Some(head_before) = setup.committer_head_before.as_deref() else {
            return Ok((execution, had_infra_crash));
        };
        let Some(head_after) = capture_workdir_head(ctx.workdir).await else {
            return Ok((execution, had_infra_crash));
        };
        if head_after == head_before {
            return Ok((execution, had_infra_crash));
        }
        let _ = persist_bookkeeping("set_graph_spec_committed_head", || {
            self.db
                .set_graph_spec_committed_head(&ctx.spec.id, Some(&head_after))
        })?;
        state.spec_committed_head = Some(head_after);
        Ok((execution, had_infra_crash))
    }

    pub(crate) async fn check_commit_ancestry(
        &self,
        ctx: &SpecStepCtx<'_>,
        setup: &NodeAttemptSetup,
        run_id: &str,
        execution: NodeExecution,
        had_infra_crash: bool,
    ) -> Result<(NodeExecution, bool, bool)> {
        let (Some(start_head), Some(_head_before)) =
            (ctx.spec_start_head, setup.committer_head_before.as_deref())
        else {
            return Ok((execution, had_infra_crash, false));
        };
        match check_start_head_ancestry(ctx.workdir, start_head).await {
            Some(true) | None => Ok((execution, had_infra_crash, false)),
            Some(false) => {
                let current_head = capture_workdir_head(ctx.workdir)
                    .await
                    .unwrap_or_else(|| "<unknown>".to_string());
                let ancestry_fail = ancestry_failure(
                    &ctx.spec.name,
                    start_head,
                    &current_head,
                    execution.output.clone(),
                );
                tracing::warn!(
                    spec = %ctx.spec.name,
                    spec_start_head = %start_head,
                    current_head = %current_head,
                    "spec_start_head is no longer an ancestor of HEAD"
                );
                let execution = settle_node_verdict(
                    &self.db,
                    run_id,
                    ancestry_fail,
                    "update_graph_run_result",
                )?;
                Ok((execution, true, true))
            }
        }
    }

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

#[cfg(test)]
#[path = "run_spec_tests.rs"]
mod tests;
