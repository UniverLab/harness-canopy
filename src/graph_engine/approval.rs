//! `approval` node: a human gate in the node graph. Reaching one renders
//! its review prompt and artifact list, parks a `waiting` run row, moves
//! the graph to `awaiting_approval`, notifies the operator, fires
//! `on_approval_requested` hooks, and ends the dispatch cleanly — no
//! running task is held. `graph_control approve`/`reject` (or the CLI
//! verbs) settle that run `Pass`/`Fail` and resume the graph, which then
//! routes the recorded verdict down the matching `pass`/`fail` edge.
use super::settled_resume::{settled_resume_step, SettledStep};
use super::*;
use crate::db::connection::with_busy_retry;

#[path = "approval_text.rs"]
mod approval_text;

/// Review prompt used when an approval node sets no `prompt_template`.
pub(crate) const APPROVAL_DEFAULT_PROMPT: &str = "Approval required before continuing.";

/// The rendered review text plus artifact paths stored on the waiting run.
pub(crate) struct ApprovalRender {
    pub(crate) prompt: String,
    pub(crate) artifacts: Vec<String>,
}

impl GraphEngine {
    /// Run one `approval` node: render its templates, park the run
    /// `waiting`, flip the graph to `awaiting_approval`, notify, fire
    /// `on_approval_requested` hooks, and end the dispatch without
    /// finalizing the graph. Called from `run_spec_node_step` before the
    /// generic attempt machinery — an approval node never spawns a
    /// process, so it skips `prepare_node_attempt` entirely.
    pub(crate) async fn run_approval_gate(
        &self,
        ctx: &SpecStepCtx<'_>,
        state: &SpecRunState,
        node_id: &str,
        previous_output: Option<&Value>,
        iteration_value: usize,
    ) -> Result<SpecStepFlow> {
        let node = self
            .db
            .get_graph_node(node_id)?
            .ok_or_else(|| anyhow!("Graph node '{node_id}' not found."))?;
        let rendered =
            Self::render_approval_templates(ctx, &node, previous_output, &state.node_outputs)?;
        let parks = self.approval_parks(ctx);
        let now = chrono::Utc::now();
        let run_id = uuid::Uuid::new_v4().to_string();
        let output = serde_json::json!({
            "kind": "approval",
            "state": "pending",
            "prompt": rendered.prompt,
            "artifacts": rendered.artifacts,
            "requested_at": now.to_rfc3339(),
        });
        let run_row = GraphNodeRun {
            id: run_id.clone(),
            graph_id: ctx.lp.id.clone(),
            spec_id: ctx.spec.id.clone(),
            node_id: node.id.clone(),
            status: GraphRunStatus::Waiting,
            input: previous_output.cloned(),
            output: Some(output),
            started_at: now,
            completed_at: None,
            iteration: iteration_value as i64,
            pid: None,
            boot_id: crate::system::boot_id(),
            session_id: None,
            executed_platform: None,
            executed_model: None,
        };
        // A stale dispatch parks nothing: its generation was replaced.
        let inserted =
            self.runs
                .insert_if_current(&ctx.lp.id, ctx.run_activity.generation, || {
                    with_busy_retry("insert_graph_run", || self.db.insert_graph_run(&run_row))
                })?;
        if inserted.is_none() {
            return Ok(SpecStepFlow::Done(SpecExecutionOutcome::Superseded));
        }

        if parks {
            self.park_approval_item(ctx, &node, &run_id)?;
        } else {
            // Park the graph: the spec stays `Running` — only the status
            // moves, so a daemon restart leaves the wait intact
            // (`reconcile_orphaned_graphs` only reclaims
            // `running`/`pausing`).
            self.db
                .update_graph_status(&ctx.lp.id, GraphStatus::AwaitingApproval, None, None)?;
        }

        self.announce_approval(ctx, &node, &run_id, &rendered).await;

        let outcome = if parks {
            SpecExecutionOutcome::Parked
        } else {
            SpecExecutionOutcome::AwaitingApproval
        };
        Ok(SpecStepFlow::Done(outcome))
    }

    /// Operator-facing side of a requested approval: the `approval_requested`
    /// event, the announcement and push notification, and the
    /// `on_approval_requested` hooks. Shared by the classic gate and a parked item.
    async fn announce_approval(
        &self,
        ctx: &SpecStepCtx<'_>,
        node: &GraphNode,
        run_id: &str,
        rendered: &ApprovalRender,
    ) {
        let prompt_summary = approval_prompt_summary(&rendered.prompt);
        activity::record(
            &self.db,
            activity::GraphEvent {
                graph_id: &ctx.lp.id,
                graph_name: &ctx.lp.name,
                workdir: ctx.workdir,
                spec_id: Some(&ctx.spec.id),
                node_id: Some(&node.id),
                run_id: Some(run_id),
                kind: activity::GraphEventKind::ApprovalRequested,
                message: format!(
                    "Approval required at node '{}': {}",
                    node.name, prompt_summary
                ),
                payload: Some(serde_json::json!({
                    "node": node.name,
                    "prompt": rendered.prompt,
                    "artifacts": rendered.artifacts,
                })),
            },
        );

        self.notification_service.notify_announcement(
            &format!("Approval required: {} · {}", ctx.lp.name, node.name),
            rendered.prompt.lines().next().unwrap_or(""),
        );
        crate::remote::push_notify::notify_graph(
            &self.db,
            &self.canopy_dir,
            crate::remote::push_notify::KIND_APPROVAL,
            &ctx.lp.name,
            &crate::application::notification_service::outcome_body(
                "Approval required",
                Some(node.name.as_str()),
            ),
            &ctx.lp.id,
        );

        let commit_message = ctx.spec.spec_type.map(|spec_type| {
            commit_message(spec_type, ctx.spec.spec_scope.as_deref(), &ctx.spec.name)
        });
        let hook_ctx = HookContext {
            graph_name: &ctx.lp.name,
            workdir: ctx.workdir,
            completed_specs: &[],
            spec_name: Some(&ctx.spec.name),
            spec_id: Some(&ctx.spec.id),
            spec_type: ctx.spec.spec_type,
            spec_scope: ctx.spec.spec_scope.as_deref(),
            spec_code: ctx.spec.spec_code.as_deref(),
            spec_commit_message: commit_message.as_deref(),
            blocker: Some(prompt_summary.as_str()),
            node_name: Some(&node.name),
        };
        self.fire_hooks(ctx.lp, GraphHookEvent::OnApprovalRequested, &hook_ctx)
            .await;
    }

    /// Render an approval node's `prompt_template` (default
    /// [`APPROVAL_DEFAULT_PROMPT`]) and every `artifacts` entry with the
    /// router decision vocabulary — `previous_output`,
    /// `previous_feedback`, `spec_content`, `spec_name` — plus
    /// `{{output:<Name>}}` references into `node_outputs`. Unbindable
    /// markers are refused exactly as at write time.
    pub(crate) fn render_approval_templates(
        ctx: &SpecStepCtx<'_>,
        node: &GraphNode,
        previous_output: Option<&Value>,
        node_outputs: &HashMap<String, Value>,
    ) -> Result<ApprovalRender> {
        let template = node
            .config
            .get("prompt_template")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(APPROVAL_DEFAULT_PROMPT);
        refuse_unbindable_template(
            &node.name,
            template,
            ROUTER_DECISION_BINDINGS,
            Some(ctx.all_node_names),
        )?;
        let artifact_templates: Vec<String> = match node.config.get("artifacts") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| anyhow!("approval artifacts entries must be strings"))
                })
                .collect::<Result<_>>()?,
            Some(_) => {
                return Err(anyhow!(
                    "approval node '{}' artifacts must be an array of strings",
                    node.name
                ))
            }
        };
        for artifact in &artifact_templates {
            refuse_unbindable_template(
                &node.name,
                artifact,
                ROUTER_DECISION_BINDINGS,
                Some(ctx.all_node_names),
            )?;
        }

        let previous = previous_output
            .map(approval_text::readable_text)
            .unwrap_or_else(|| "(none)".to_string());
        let previous = bound_previous_feedback(previous);
        let spec_content = ctx.spec.description.as_deref().unwrap_or(&ctx.spec.name);
        let render = |raw: &str| -> Option<String> {
            match raw {
                "previous_feedback" | "previous_output" => Some(previous.clone()),
                "spec_content" => Some(spec_content.to_string()),
                "spec_name" => Some(ctx.spec.name.clone()),
                _ => raw.strip_prefix("output:").map(|name| {
                    if let Some(output) = node_outputs.get(name) {
                        approval_text::readable_text(output)
                    } else if ctx.all_node_names.iter().any(|n| n == name) {
                        "(not yet executed)".to_string()
                    } else {
                        "(unknown node)".to_string()
                    }
                }),
            }
        };
        let prompt = crate::domain::prompts::render_template(template, render);
        let artifacts = artifact_templates
            .iter()
            .map(|artifact| crate::domain::prompts::render_template(artifact, render))
            .collect();
        Ok(ApprovalRender { prompt, artifacts })
    }
}

/// One-line terminal summary naming the approval node and the human's
/// decision (with their comment when given) — used when a settled gate
/// has no matching outgoing edge and the spec terminates on the verdict.
pub(crate) fn approval_terminal_summary(node: &GraphNode, run: &GraphNodeRun) -> String {
    let comment = run
        .output
        .as_ref()
        .and_then(|output| output.get("comment"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let suffix = comment.map(|text| format!(": {text}")).unwrap_or_default();
    match run.status {
        GraphRunStatus::Pass => format!("Approval '{}' approved{}.", node.name, suffix),
        _ => format!("Approval '{}' rejected{}.", node.name, suffix),
    }
}

/// One-line summary of a rendered approval prompt for events,
/// notifications and hook `blocker` bindings.
fn approval_prompt_summary(prompt: &str) -> String {
    let first = prompt.lines().next().unwrap_or("").trim();
    if first.is_empty() {
        return "(empty prompt)".to_string();
    }
    first.chars().take(200).collect()
}

/// The cursor/outputs a spec dispatch starts from, plus the FEAT-98
/// settled-approval routing decided alongside it.
pub(crate) struct SpecStartResolution {
    pub(crate) cursor: SpecCursor,
    pub(crate) node_outputs: HashMap<String, Value>,
    pub(crate) previous_output: Option<Value>,
    pub(crate) iterations: HashMap<String, usize>,
    /// A settled approval gate with no matching outgoing edge: the spec
    /// terminates on the recorded verdict without running downstream.
    pub(crate) approval_terminal: Option<(GraphNodeRun, GraphNode)>,
    /// The approval node's name when its verdict routed onward — seeds
    /// `previous_node_name` so the next node's feedback names the gate.
    pub(crate) approval_routed_node_name: Option<String>,
    /// A settled non-approval step (a passed or failed node, or a settled
    /// ensemble join) the resume replays instead of rerunning. The cursor
    /// above still names the node; the replay routes past it.
    pub(crate) settled_step: Option<SettledStep>,
}

/// [`resolve_spec_start`] plus the FEAT-98 resume-after-approval routing:
/// when `is_resume` and the spec's last run is a settled `approval` gate
/// (`Pass`/`Fail`), the human's verdict routes down the matching outgoing
/// edge exactly like a live step — `pass`/`always` on approve,
/// `fail`/`always` on reject — seeding `node_outputs` with every completed
/// output (the gate's settled decision included) and `previous_output`
/// with the decision JSON so the next node sees `decision`/`comment`.
/// No matching edge means the spec terminates on the verdict.
pub(crate) fn resolve_spec_start_with_approval(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    spec: &GraphSpec,
    existing_runs: &[GraphNodeRun],
    ensembles: &[EnsembleDetails],
    is_resume: bool,
    directed: Option<&DirectedStart>,
) -> Result<SpecStartResolution> {
    let (mut cursor, mut node_outputs, mut previous_output, iterations) = resolve_spec_start(
        nodes,
        edges,
        spec,
        existing_runs,
        ensembles,
        is_resume,
        directed,
    )?;
    let mut approval_terminal = None;
    let mut approval_routed_node_name = None;
    // The settled gate is the latest non-`Interrupted` run by list position
    // (`started_at, iteration, rowid`), when that run is a settled
    // `approval` gate. In-place stamps (an interrupt, a settle) keep the
    // row's original `started_at` while advancing `completed_at`, so after
    // an interrupt + resume cycle a stale post-interrupt row can list after
    // the verdict the human completed later — skipping stale `Interrupted`
    // stamps recovers the verdict. Anything substantive listing after the
    // gate (a downstream run, a re-parked gate) means the spec already
    // moved past this verdict, so the generic resume cursor below stands
    // and the run never rewinds into the gate's edge.
    let settled_approval = is_resume
        .then(|| {
            existing_runs
                .iter()
                .rev()
                .find(|run| !matches!(run.status, GraphRunStatus::Interrupted))
                .filter(|run| matches!(run.status, GraphRunStatus::Pass | GraphRunStatus::Fail))
                .and_then(|run| {
                    nodes
                        .iter()
                        .find(|n| n.id == run.node_id && n.kind == GraphNodeKind::Approval)
                        .map(|node| (run.clone(), node.clone()))
                })
        })
        .flatten();
    // A settled non-approval node resumes by replaying its verdict, gated on
    // the same conditions as the rerun cursor above: a resume of an
    // interrupted or running spec, not a directed start. A settled approval
    // gate owns the resume, so a generic settled step only applies when no
    // gate verdict does.
    let settled_step = (is_resume
        && directed.filter(|d| d.spec_id == spec.id).is_none()
        && matches!(
            spec.status,
            GraphSpecStatus::Running | GraphSpecStatus::Interrupted
        ))
    .then(|| settled_resume_step(nodes, edges, ensembles, existing_runs))
    .flatten()
    .filter(|_| settled_approval.is_none());
    if let Some((run, node)) = settled_approval {
        node_outputs = retained_node_outputs(nodes, existing_runs);
        previous_output = run.output.clone();
        match select_next_step(edges, ensembles, &run.node_id, run.status)? {
            Some(selection) => {
                cursor = selection.cursor;
                approval_routed_node_name = Some(node.name);
            }
            None => approval_terminal = Some((run, node)),
        }
    }
    Ok(SpecStartResolution {
        cursor,
        node_outputs,
        previous_output,
        iterations,
        approval_terminal,
        approval_routed_node_name,
        settled_step,
    })
}
