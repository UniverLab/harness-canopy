use super::*;

impl GraphEngine {
    /// Daemon-initiated background start with an explicit trigger source for logging.
    pub fn start_background_with_trigger(
        self: Arc<Self>,
        graph_id: String,
        trigger: Option<GraphRunTrigger>,
    ) {
        let mode = match trigger {
            Some(trigger) => DispatchMode::fresh().with_daemon_trigger(trigger),
            None => DispatchMode::fresh(),
        };
        self.spawn_dispatch(graph_id, None, None, None, mode);
    }

    /// Same as [`Self::start_background`], but optionally drives the graph's
    /// pending queue specs (see [`Self::run_graph`]) and/or overrides the
    /// workdir for this run only.
    ///
    /// This is a fresh dispatch, not a resume — it backs `graph_control`, the tool
    /// a human/scheduler calls to launch or *relaunch* a graph (including
    /// directly relaunching a `paused` graph instead of going through
    /// `graph_control`). Every spec it reaches is treated as newly entered
    /// for `{{spec_start_head}}` purposes (B10): even a spec left `running`
    /// from a stale, never-reset prior attempt gets a fresh baseline here,
    /// rather than silently inheriting one captured under a previous
    /// run/launch. See [`Self::resume_background`] for the one path that is
    /// allowed to reuse a persisted baseline.
    pub fn start_background_run(
        self: Arc<Self>,
        graph_id: String,
        queue_id: Option<String>,
        workdir_override: Option<String>,
        idea: Option<String>,
        directed: Option<DirectedStart>,
    ) {
        let mode = match directed {
            Some(directed) => DispatchMode::fresh_from(directed),
            None => DispatchMode::fresh(),
        };
        self.spawn_dispatch(graph_id, queue_id, workdir_override, idea, mode);
    }

    /// FR3/FR5: a cron tick launches a spec-less graph with its
    /// `trigger_prompt` as the idea, through the same idea-run machinery as
    /// every other launch. The tick flag is what enables the idle carve-out —
    /// an operator's own `graph_control run` of the same graph never sets it.
    pub(crate) fn start_background_tick(self: Arc<Self>, graph_id: String, idea: String) {
        self.spawn_dispatch(graph_id, None, None, Some(idea), DispatchMode::tick());
    }

    /// Spawn a fire-and-forget dispatch in `mode`, translating a launch
    /// refusal (`EmptySpecSetError`) and a real failure exactly as the
    /// operator-facing launch paths always have.
    pub(crate) fn spawn_dispatch(
        self: Arc<Self>,
        graph_id: String,
        queue_id: Option<String>,
        workdir_override: Option<String>,
        idea: Option<String>,
        mode: DispatchMode,
    ) {
        let trigger = mode.daemon_trigger;
        tokio::spawn(async move {
            if let Err(error) = self
                .run_graph_mode(graph_id.clone(), queue_id, workdir_override, idea, mode)
                .await
            {
                self.report_launch_outcome(&graph_id, trigger, &error).await;
            }
        });
    }

    /// Translate a launch refusal (`EmptySpecSetError`) and a real failure
    /// exactly as the operator-facing launch paths always have. A refused
    /// *cron* tick is additionally narrated into the durable event log and
    /// fires the graph's `on_failed` hooks, so the refusal leaves a trace
    /// for its owner instead of only a journal line.
    async fn report_launch_outcome(
        &self,
        graph_id: &str,
        trigger: Option<GraphRunTrigger>,
        error: &anyhow::Error,
    ) {
        if error.downcast_ref::<EmptySpecSetError>().is_some() {
            // (B17) The graph never launched — its status is already
            // untouched, and it must stay that way, so don't `fail_graph` it.
            tracing::error!("Graph '{graph_id}' launch refused: {error:#}");
            if trigger == Some(GraphRunTrigger::Cron) {
                self.record_refused_cron_launch(graph_id, &error.to_string())
                    .await;
            }
            return;
        }
        tracing::error!("Graph '{graph_id}' failed to run: {error:#}");
        let _ = self
            .fail_graph(
                graph_id,
                GraphFailure {
                    dispatch_started_at: None,
                    spec_name: None,
                    spec_id: None,
                    summary: &error.to_string(),
                    completed_specs: &[],
                    daemon_trigger: trigger,
                },
            )
            .await;
    }

    /// Narrate a refused cron launch: no node ran and the graph's status
    /// stays untouched, but the durable event log records the refusal
    /// (naming the cron trigger and the reason) and the graph's
    /// `on_failed` hooks fire with the refusal reason as the blocker.
    async fn record_refused_cron_launch(&self, graph_id: &str, reason: &str) {
        let Ok(Some(lp)) = self.db.get_graph(graph_id) else {
            return;
        };
        activity::record(
            &self.db,
            activity::GraphEvent {
                graph_id,
                graph_name: &lp.name,
                workdir: &lp.workdir,
                spec_id: None,
                node_id: None,
                run_id: None,
                kind: activity::GraphEventKind::GraphFailed,
                message: format!("Cron launch refused (trigger cron): {reason}"),
                payload: None,
            },
        );
        self.fire_on_failed_hooks(&lp, None, None, reason, &[])
            .await;
    }

    /// Request a pause for a running graph.
    ///
    /// If `interrupt` is false (default), sets the graph to `Pausing` state and
    /// waits for the running node to complete naturally. The engine checks this
    /// state between node executions and transitions to `Paused` after the
    /// current node finishes.
    ///
    /// If `interrupt` is true, immediately terminates the running node and
    /// marks it as `Interrupted` (not `Fail`). Use this when the operator
    /// explicitly wants to stop the current node.
    ///
    /// Returns true if the pause was accepted (graph was running or pausing),
    /// false if the graph is not running or does not exist.
    pub fn request_pause(&self, graph_id: &str, interrupt: bool) -> Result<bool> {
        self.request_pause_with_reason(graph_id, interrupt, None)
    }

    /// [`Self::request_pause`] carrying the operator's optional `reason`, which
    /// is already normalised (see [`normalize_pause_reason`]). With `interrupt`
    /// the reason is written into each interrupted run's summary and the
    /// activity entry; without it the reason joins the pause narration.
    pub fn request_pause_with_reason(
        &self,
        graph_id: &str,
        interrupt: bool,
        reason: Option<&str>,
    ) -> Result<bool> {
        let Some(lp) = self.db.get_graph(graph_id)? else {
            return Ok(false);
        };
        let interrupt_reason = interrupt_text(reason);

        match lp.status {
            GraphStatus::Running => {
                if interrupt {
                    // Immediate termination mode: mark paused and interrupt running nodes.
                    // The accepted pause also replaces this graph's runs: waiting
                    // ones settle at once, and stale ones start nothing more.
                    self.accept_run_request(graph_id, &interrupt_reason);
                    let result = self.record_paused_if_accepted(
                        self.db
                            .update_graph_status(graph_id, GraphStatus::Paused, None, None),
                        &lp,
                        reason,
                    );
                    for run in self
                        .db
                        .list_running_graph_runs(graph_id)
                        .unwrap_or_default()
                    {
                        self.interrupt_run(&run, &interrupt_reason);
                    }
                    result
                } else if self
                    .db
                    .list_running_graph_runs(graph_id)
                    .unwrap_or_default()
                    .is_empty()
                {
                    // Req 6: nothing is in flight, so there is nothing to wait
                    // for — pause immediately, exactly as before this change.
                    self.record_paused_if_accepted(
                        self.db
                            .update_graph_status(graph_id, GraphStatus::Paused, None, None),
                        &lp,
                        reason,
                    )
                } else {
                    // Wait-for-completion mode: a node is running. Record the
                    // pending pause; the engine transitions the graph to
                    // `Paused` once that node finishes on its own.
                    self.request_pause_wait_for_completion(&lp, reason)
                }
            }
            GraphStatus::Pausing => {
                if interrupt {
                    // Already pausing, but interrupt requested: terminate now
                    self.accept_run_request(graph_id, &interrupt_reason);
                    for run in self
                        .db
                        .list_running_graph_runs(graph_id)
                        .unwrap_or_default()
                    {
                        self.interrupt_run(&run, &interrupt_reason);
                    }
                    self.record_paused_if_accepted(
                        self.db
                            .update_graph_status(graph_id, GraphStatus::Paused, None, None),
                        &lp,
                        reason,
                    )
                } else {
                    Ok(true) // Already pausing, nothing to do
                }
            }
            GraphStatus::AwaitingApproval if interrupt => {
                // A parked approval is closed without a decision, and the
                // graph's run is replaced: the late decision starts nothing.
                self.accept_run_request(graph_id, &interrupt_reason);
                let _ = self.db.interrupt_pending_approval_runs(graph_id);
                self.record_paused_if_accepted(
                    self.db
                        .update_graph_status(graph_id, GraphStatus::Paused, None, None),
                    &lp,
                    reason,
                )
            }
            GraphStatus::Paused if interrupt => {
                // Nothing runs on a paused graph, but a resume dispatch (an
                // approval decision) may not have claimed it yet: the
                // interrupt replaces that run too.
                self.accept_run_request(graph_id, &interrupt_reason);
                Ok(true)
            }
            GraphStatus::Paused => Ok(true), // Already paused
            _ => Ok(false),                  // Not running
        }
    }

    /// Record `graph_paused` for an accepted immediate pause, passing the
    /// status-write result through — one helper so the three immediate-pause
    /// branches narrate identically. `reason` is appended when present.
    fn record_paused_if_accepted(
        &self,
        result: Result<bool>,
        lp: &Graph,
        reason: Option<&str>,
    ) -> Result<bool> {
        if matches!(result, Ok(true)) {
            activity::record(
                &self.db,
                activity::GraphEvent {
                    graph_id: &lp.id,
                    graph_name: &lp.name,
                    workdir: &lp.workdir,
                    spec_id: None,
                    node_id: None,
                    run_id: None,
                    kind: activity::GraphEventKind::GraphPaused,
                    message: paused_message(reason),
                    payload: None,
                },
            );
        }
        result
    }

    /// The wait-for-completion leg of [`Self::request_pause`]: record the
    /// pending pause and narrate it, once the caller has established a node
    /// is running.
    fn request_pause_wait_for_completion(&self, lp: &Graph, reason: Option<&str>) -> Result<bool> {
        match self.db.request_pause_pending(&lp.id) {
            Ok(true) => {
                self.record_pause_requested(lp, reason);
                Ok(true)
            }
            // A lost compare-and-set raced a concurrent transition — the
            // winner narrated already, so report from the status left
            // behind rather than refusing a live pause as "not running".
            Ok(false) => Ok(lost_pause_race_accepted(
                self.db.get_graph(&lp.id)?.map(|lp| lp.status),
            )),
            Err(error) => Err(error),
        }
    }

    /// Narrate an accepted wait-for-completion pause: a `pause_requested`
    /// event naming every node run the pause is waiting for, so the request
    /// is visible from the moment it is made instead of only as `graph_paused`
    /// minutes later.
    fn record_pause_requested(&self, lp: &Graph, reason: Option<&str>) {
        let names = self.db.pause_waiting_node_names(&lp.id).unwrap_or_default();
        let quoted = names
            .iter()
            .map(|name| format!("'{name}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let message = if quoted.is_empty() {
            with_reason("Pause requested.".to_string(), reason)
        } else {
            with_reason(
                format!("Pause requested; waiting for {quoted} to finish."),
                reason,
            )
        };
        activity::record(
            &self.db,
            activity::GraphEvent {
                graph_id: &lp.id,
                graph_name: &lp.name,
                workdir: &lp.workdir,
                spec_id: None,
                node_id: None,
                run_id: None,
                kind: activity::GraphEventKind::PauseRequested,
                message,
                payload: None,
            },
        );
    }

    /// Interrupt a running node, marking it as `Interrupted` (not `Fail`).
    pub(crate) fn interrupt_run(&self, run: &GraphNodeRun, reason: &str) {
        tracing::info!(
            run_id = %run.id,
            node_id = %run.node_id,
            reason,
            "node run interrupted by operator"
        );
        // Kill the process tree before marking interrupted in the DB.
        if let Some(pid) = run.pid.filter(|&pid| pid > 0) {
            crate::daemon::process_tree::terminate_process_tree_blocking(
                pid as u32,
                crate::daemon::process_tree::NODE_KILL_GRACE,
            );
        }
        // Mark as interrupted (not fail)
        let _ = self.db.interrupt_graph_run(&run.id, reason);
        // CB84: end the harness session too, same as `terminate_run_row` —
        // `graph_control(interrupt: true)` kills a live node run for reason
        // "graph pause", which the objective names explicitly; without this
        // the opencode v2 service-side session keeps ticking beside the
        // resumed attempt. Best-effort, detached, never fails the caller.
        let platform = run.executed_platform.clone().unwrap_or_default();
        if !platform.is_empty() {
            let run_clone = run.clone();
            let workdir = workdir_for_run(&self.db, &run_clone);
            tokio::spawn(async move {
                end_harness_session(&platform, &run_clone, &workdir).await;
            });
        }
    }

    /// Run `graph_id`'s specs through its graph (R2).
    ///
    /// With `queue_id`: runs the queue's pending members, in the queue's queue
    /// order, instead of the graph's own bound specs. Queue membership never
    /// mutates the specs themselves — they stay standalone (`graph_id: None`)
    /// so the same queue can be run by different graphs over time.
    ///
    /// A queue run is *live* (R6): the "next pending" spec is re-queried from
    /// the queue at every spec boundary via
    /// [`Database::queue_next_pending_spec_id`], never off a list captured at
    /// launch. That's what lets `queue add_spec`/`queue reorder` calls made
    /// while the run is in flight actually change what runs next — the run
    /// ends only when a pick finds no pending member left. A bound run (no
    /// `queue_id`) keeps the pre-queue behavior below: its spec list is fixed
    /// at launch.
    ///
    /// `workdir_override`, when set, wins over `graph.workdir` for this run
    /// only — the graph's own `workdir` is left untouched.
    ///
    /// Without `queue_id`: identical to the pre-queue behavior (bound specs,
    /// `graph.workdir`).
    ///
    /// Equivalent to a fresh (non-resumed) dispatch — see
    /// [`Self::run_graph_dispatch`] for the `is_resume` distinction that
    /// matters for `{{spec_start_head}}` (B10).
    pub async fn run_graph(
        &self,
        graph_id: String,
        queue_id: Option<String>,
        workdir_override: Option<String>,
        idea: Option<String>,
        directed: Option<DirectedStart>,
    ) -> Result<()> {
        let mode = match directed {
            Some(d) => DispatchMode::fresh_from(d),
            None => DispatchMode::fresh(),
        };
        self.run_graph_mode(graph_id, queue_id, workdir_override, idea, mode)
            .await
    }

    /// [`Self::run_graph`] with the dispatch mode spelled out — the one body
    /// every launch path (operator, hook, cron tick) shares.
    pub(crate) async fn run_graph_mode(
        &self,
        graph_id: String,
        queue_id: Option<String>,
        workdir_override: Option<String>,
        idea: Option<String>,
        mode: DispatchMode,
    ) -> Result<()> {
        let trigger = mode.daemon_trigger;
        let engine = self.clone();
        let dispatch_graph_id = graph_id.clone();
        let result = run_guarded(async move {
            engine
                .run_graph_dispatch(dispatch_graph_id, queue_id, workdir_override, mode, idea)
                .await
        })
        .await;
        // CH4: clear the hook-launched flag on ALL exit paths (success, failure,
        // pause, block, etc.). This must happen here, not in run_graph_dispatch,
        // because that function has multiple early returns.
        let _ = self.db.clear_graph_hook_launched(&graph_id);
        if let (Some(trigger), Ok(())) = (trigger, &result) {
            if let Ok(Some(graph)) = self.db.get_graph(&graph_id) {
                if let Some(started_at) = graph.started_at {
                    let _ = crate::graph_engine::graph_run_log::append_graph_run_block(
                        &self.db, &graph_id, trigger, started_at,
                    );
                }
            }
        }
        result
    }

    /// Resolve the workdir this dispatch runs in and persist it with the run.
    /// A resume without an explicit override keeps the workdir the run was
    /// launched with — without that fallback the override would silently
    /// expire and the resumed nodes would run against the stored workdir
    /// instead. A fresh run never reads the persisted value; it overwrites
    /// it right after resolving. Lives here rather than in `dispatch.rs` so
    /// that file stays under the 800-line gate.
    pub(crate) fn resolve_and_persist_run_workdir(
        &self,
        graph_id: &str,
        lp: &Graph,
        workdir_override: Option<String>,
        is_resume: bool,
    ) -> Result<String> {
        let workdir_override = if is_resume && workdir_override.is_none() {
            self.db.graph_active_run_workdir(graph_id)?
        } else {
            workdir_override
        };
        let workdir = Self::resolve_dispatch_workdir(lp, workdir_override);
        self.db
            .set_graph_active_run_workdir(graph_id, Some(&workdir))?;
        // A fresh run records the branch its working copy is on; a resume
        // never overwrites it, so the branch gate in `run_graph_dispatch`
        // always compares against the branch the run started on.
        if !is_resume {
            let branch = capture_workdir_branch(&workdir);
            self.db
                .set_graph_active_run_branch(graph_id, branch.as_deref())?;
        }
        Ok(workdir)
    }

    pub(crate) fn resolve_dispatch_workdir(lp: &Graph, workdir_override: Option<String>) -> String {
        workdir_override.unwrap_or_else(|| lp.workdir.clone())
    }

    pub fn resume_background(self: Arc<Self>, graph_id: String, directed: Option<DirectedStart>) {
        self.resume_background_with_trigger(graph_id, directed, None);
    }

    /// Resume a graph in the background, optionally marking the dispatch as a
    /// daemon-initiated trigger for run logging.
    pub fn resume_background_with_trigger(
        self: Arc<Self>,
        graph_id: String,
        directed: Option<DirectedStart>,
        trigger: Option<GraphRunTrigger>,
    ) {
        let mut mode = match directed {
            Some(d) => DispatchMode::resume_from(d),
            None => DispatchMode::resume(),
        };
        if let Some(trigger) = trigger {
            mode = mode.with_daemon_trigger(trigger);
        }
        self.spawn_resume(graph_id, mode, trigger);
    }

    /// Resume a graph as the dispatch of an approval decided under
    /// `generation`: if a pause or newer request replaced that generation
    /// before the dispatch claims the graph, the resume starts nothing.
    pub(crate) fn resume_background_pinned(self: Arc<Self>, graph_id: String, generation: u64) {
        let mode = DispatchMode::resume().pinned_to_generation(generation);
        self.spawn_resume(graph_id, mode, None);
    }

    fn spawn_resume(
        self: Arc<Self>,
        graph_id: String,
        mode: DispatchMode,
        trigger: Option<GraphRunTrigger>,
    ) {
        let queue_id = self
            .db
            .get_graph(&graph_id)
            .ok()
            .flatten()
            .and_then(|lp| lp.active_run_queue_id);
        tokio::spawn(async move {
            let engine = Arc::clone(&self);
            let dispatch_graph_id = graph_id.clone();
            let result = run_guarded(async move {
                engine
                    .run_graph_dispatch(dispatch_graph_id, queue_id, None, mode, None)
                    .await
            })
            .await;
            // CH4: clear the hook-launched flag on ALL exit paths.
            let _ = self.db.clear_graph_hook_launched(&graph_id);
            if let Err(error) = result {
                if error.downcast_ref::<EmptySpecSetError>().is_some() {
                    tracing::error!("Graph '{}' launch refused: {error:#}", graph_id);
                } else {
                    tracing::error!("Graph '{}' failed to run: {error:#}", graph_id);
                    let _ = self
                        .fail_graph(
                            &graph_id,
                            GraphFailure {
                                dispatch_started_at: None,
                                spec_name: None,
                                spec_id: None,
                                summary: &error.to_string(),
                                completed_specs: &[],
                                daemon_trigger: trigger,
                            },
                        )
                        .await;
                }
            }
        });
    }
}

/// Run `fut` in its own task so a panic inside it comes back as an `Err`
/// instead of unwinding the caller.
///
/// Every production graph run awaits `run_graph_dispatch`; a panic there used
/// to drop the task before any `Err` handling ran, leaving the graph
/// `running` forever. Spawning the future and turning the `JoinError` into an
/// `Err` hands the panic to the existing `Err` arms, which log and
/// `fail_graph`. The panic's `file:line` is appended when the daemon's panic
/// hook recorded one.
pub(crate) async fn run_guarded<T, F>(fut: F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>> + Send + 'static,
    T: Send + 'static,
{
    match tokio::spawn(fut).await {
        Ok(result) => result,
        Err(error) if error.is_panic() => Err(anyhow!(
            "graph task panicked: {}{}",
            panic_payload(error),
            panic_location_suffix()
        )),
        Err(_) => Err(anyhow!("graph task cancelled")),
    }
}

/// The panic's payload as text, or `non-string panic` when it was not one.
fn panic_payload(error: tokio::task::JoinError) -> String {
    let payload = error.into_panic();
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "non-string panic".to_string()
    }
}

/// ` at <file:line>` when the panic hook recorded a location, empty otherwise.
fn panic_location_suffix() -> String {
    match crate::daemon::panic_hook::take_last_panic_location() {
        Some(location) => format!(" at {location}"),
        None => String::new(),
    }
}

/// Whether a wait-for-completion pause whose compare-and-set lost still
/// counts as accepted, read off the status the race winner left behind:
/// `Pausing` (the winner recorded `pause_requested`) or `Paused` (the node
/// boundary completed the pause first) — matching [`GraphEngine::request_pause`]'s
/// own arms for those states, without writing a duplicate event. Anything
/// else means the graph genuinely left `Running` (finished, failed, reset)
/// and the pause is refused.
pub(crate) fn lost_pause_race_accepted(status: Option<GraphStatus>) -> bool {
    matches!(status, Some(GraphStatus::Pausing | GraphStatus::Paused))
}

/// Longest operator `reason` a pause accepts, in characters.
pub(crate) const PAUSE_REASON_MAX_CHARS: usize = 500;

/// Normalise the optional `reason` of a pause: surrounding whitespace is
/// trimmed, a blank reason counts as absent, and one longer than
/// [`PAUSE_REASON_MAX_CHARS`] is refused.
pub(crate) fn normalize_pause_reason(
    raw: Option<&str>,
) -> std::result::Result<Option<String>, &'static str> {
    let Some(trimmed) = raw.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    if trimmed.chars().count() > PAUSE_REASON_MAX_CHARS {
        return Err("reason must be at most 500 characters.");
    }
    Ok(Some(trimmed.to_string()))
}

/// The text an interrupted run carries: the fixed `operator requested
/// interrupt`, extended with the operator's reason when one was given.
pub(crate) fn interrupt_text(reason: Option<&str>) -> String {
    match reason {
        Some(reason) => format!("operator requested interrupt: {reason}"),
        None => "operator requested interrupt".to_string(),
    }
}

/// Append ` Reason: <reason>` to a narration message when a reason was given.
fn with_reason(message: String, reason: Option<&str>) -> String {
    match reason {
        Some(reason) => format!("{message} Reason: {reason}"),
        None => message,
    }
}

/// The `graph_paused` message of an accepted immediate pause.
fn paused_message(reason: Option<&str>) -> String {
    with_reason("Paused.".to_string(), reason)
}
