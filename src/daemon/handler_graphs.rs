//! MCP handler tools split out of `daemon::handler` (graph lifecycle tools and hook builders).
//! Moved verbatim; tool names, schemas, and behaviour unchanged.

use crate::daemon::handler::TaskTriggerHandler;
use crate::daemon::handler_formatting::{
    build_graph_update_response, build_id_result, internal_error,
};
use crate::daemon::handler_graph_updates::ParsedGraphUpdate;
use crate::daemon::handler_graph_updates::{
    parse_graph_hooks_param, parse_graph_update_fields, record_graph_update_narration,
    resolve_trigger_prompt_update, CRON_WITHOUT_SPECS_OR_PROMPT,
};
use crate::daemon::handler_run_exec::find_in_flight_run;
use crate::daemon::handler_specs_helpers::validate_at_least_one_bool;
use crate::daemon::handler_validate::{
    resolve_prefix_or_error, validate_absolute_dir, validate_graph_exists, validate_non_empty,
};
use crate::daemon::helpers::error_result;
use crate::daemon::params::*;
use crate::db::Database;
use crate::domain::graphs::{Graph, GraphHookEvent, GraphSpecReviewMode, GraphStatus};
use crate::domain::models::Trigger;

/// The one refusal for every `trigger_prompt`/trigger mismatch: the prompt is
/// only meaningful to a cron tick, so either give the graph a cron trigger or
/// clear the prompt.
pub(crate) const TRIGGER_PROMPT_NEEDS_CRON: &str = "set a cron trigger, or clear trigger_prompt";

/// Normalize a supplied `trigger_prompt` against the trigger the graph will
/// have: blank clears it, and a non-blank prompt on a manual/watch graph is
/// refused with [`TRIGGER_PROMPT_NEEDS_CRON`].
pub(crate) fn normalize_trigger_prompt(
    trigger: Option<&Trigger>,
    prompt: Option<&str>,
) -> Result<Option<String>, String> {
    let Some(prompt) = prompt.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if !matches!(trigger, Some(Trigger::Cron { .. })) {
        return Err(TRIGGER_PROMPT_NEEDS_CRON.to_string());
    }
    Ok(Some(prompt.to_string()))
}

pub(crate) fn parse_optional_rfc3339(
    value: Option<&str>,
    field: &str,
) -> Result<Option<chrono::DateTime<chrono::Utc>>, String> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|dt| Some(dt.with_timezone(&chrono::Utc)))
        .map_err(|_| format!("Invalid {field} timestamp '{value}': expected RFC3339."))
}
use crate::graph_engine::GRAPH_HOOK_BINDINGS;
use rmcp::model::CallToolResult;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;

#[tool_router(router = tool_router_graphs, vis = "pub(crate)", allow_empty)]
impl TaskTriggerHandler {
    pub(crate) async fn graph_create_impl(
        &self,
        params: GraphCreateParams,
    ) -> Result<CallToolResult, McpError> {
        let name = params.name.trim();
        if let Err(e) = validate_non_empty(name, "Graph name") {
            return Ok(error_result(&e));
        }
        let workdir = params.workdir.trim();
        if let Err(e) = validate_non_empty(workdir, "Graph workdir") {
            return Ok(error_result(&e));
        }
        if let Err(e) = validate_absolute_dir(workdir) {
            return Ok(error_result(&e));
        }

        let trigger = match build_graph_trigger(&params.trigger) {
            Ok(trigger) => trigger,
            Err(e) => return Ok(error_result(&e)),
        };
        let trigger_prompt =
            match normalize_trigger_prompt(trigger.as_ref(), params.trigger_prompt.as_deref()) {
                Ok(prompt) => prompt,
                Err(e) => return Ok(error_result(&e)),
            };
        // A fresh graph has no bound specs, so a cron trigger without a
        // `trigger_prompt` could never launch — refuse it here, naming
        // `trigger_prompt` as the fix.
        if matches!(trigger, Some(Trigger::Cron { .. })) && trigger_prompt.is_none() {
            return Ok(error_result(CRON_WITHOUT_SPECS_OR_PROMPT));
        }

        let enable_at = match parse_optional_rfc3339(params.enable_at.as_deref(), "enable_at") {
            Ok(value) => value,
            Err(e) => return Ok(error_result(&e)),
        };
        let expires_at = match parse_optional_rfc3339(params.expires_at.as_deref(), "expires_at") {
            Ok(value) => value,
            Err(e) => return Ok(error_result(&e)),
        };
        let spec_review_mode =
            match crate::daemon::handler_spec_review_mode::parse_and_check_spec_review_mode_param(
                &self.db,
                params.spec_review_mode.as_deref(),
            ) {
                Ok(mode) => mode.unwrap_or_default(),
                Err(e) => return Ok(e),
            };

        let approval_mode = match crate::daemon::handler_approval_mode::parse_approval_mode_param(
            params.approval_mode.as_deref(),
        ) {
            Ok(mode) => mode.unwrap_or_default(),
            Err(e) => return Ok(e),
        };

        let lp = Graph {
            trigger_prompt,
            archived: false,
            paused_by_reconciliation: false,
            infra_node_id: params
                .infra_node_id
                .filter(|value| !value.trim().is_empty()),
            allow_dirty_start: params.allow_dirty_start,
            require_spec_type: params.require_spec_type,
            spec_review_mode,
            approval_mode,
            enabled: params.enabled,
            enable_at,
            expires_at,
            id: uuid::Uuid::new_v4().to_string(),
            name: name.to_string(),
            description: params.description.filter(|value| !value.trim().is_empty()),
            workdir: workdir.to_string(),
            status: GraphStatus::Draft,
            trigger,
            created_at: chrono::Utc::now(),
            started_at: None,
            completed_at: None,
            autorun_at: None,
            auto_continue_at: None,
            auto_continue_action: None,
            active_run_queue_id: None,
            hooks: std::collections::BTreeMap::new(),
        };

        self.db.insert_graph(&lp).map_err(internal_error)?;
        if crate::domain::project::should_auto_register(std::path::Path::new(workdir)) {
            if let Err(error) = self.db.register_project_path(std::path::Path::new(workdir)) {
                tracing::debug!("Could not register graph project at {workdir}: {error}");
            }
        }
        self.activate_graph_trigger(&lp).await;

        Ok(build_id_result(&lp.id, "graph_id"))
    }

    pub(crate) async fn graph_update_impl(
        &self,
        params: GraphUpdateParams,
    ) -> Result<CallToolResult, McpError> {
        let graph_id = match resolve_prefix_or_error(
            &self.db,
            params.graph_id.trim(),
            Database::resolve_graph_id_by_prefix,
            "graph",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        if let Err(e) = validate_non_empty(&graph_id, "Graph ID") {
            return Ok(error_result(&e));
        }
        if let Err(e) = validate_graph_exists(&self.db, &graph_id) {
            return Ok(error_result(&e));
        }
        let existing = match self.db.get_graph(&graph_id) {
            Ok(Some(lp)) => lp,
            Ok(None) => return Ok(error_result(&format!("Graph '{graph_id}' not found."))),
            Err(e) => return Err(internal_error(e)),
        };

        let mut parsed = match parse_graph_update_fields(&params) {
            Ok(parsed) => parsed,
            Err(e) => return Ok(e),
        };
        parsed.trigger_prompt = match resolve_trigger_prompt_update(
            &self.db,
            &graph_id,
            &existing,
            parsed.trigger.as_ref(),
            &parsed.trigger_prompt,
            params.trigger.is_some(),
            params.trigger_prompt.is_some(),
        ) {
            Ok(update) => update,
            Err(e) => return Ok(e),
        };

        parsed.hooks = match parse_graph_hooks_param(&self.db, &graph_id, &params.hooks) {
            Ok(hooks) => hooks,
            Err(e) => return Ok(e),
        };

        parsed.infra_node_id = crate::daemon::handler_graph_updates::normalize_infra_node_id_param(
            &params.infra_node_id,
        );

        let spec_review_mode =
            match crate::daemon::handler_spec_review_mode::parse_and_check_spec_review_mode_param(
                &self.db,
                params.spec_review_mode.as_deref(),
            ) {
                Ok(mode) => mode,
                Err(e) => return Ok(e),
            };
        let approval_mode = match crate::daemon::handler_approval_mode::parse_approval_mode_param(
            params.approval_mode.as_deref(),
        ) {
            Ok(mode) => mode,
            Err(e) => return Ok(e),
        };

        if let Err(e) = validate_at_least_one_bool(
            &[
                parsed.name.is_some(),
                parsed.description.is_some(),
                parsed.workdir.is_some(),
                parsed.trigger.is_some(),
                params.trigger_prompt.is_some(),
                parsed.completion_hook.is_some(),
                parsed.hooks.is_some(),
                parsed.infra_node_id.is_some(),
                params.allow_dirty_start.is_some(),
                params.require_spec_type.is_some(),
                spec_review_mode.is_some(),
                approval_mode.is_some(),
                parsed.enabled.is_some(),
                parsed.enable_at.is_some(),
                parsed.expires_at.is_some(),
            ],
            "graph_edit",
        ) {
            return Ok(error_result(&e));
        }

        if let Some(mode) = approval_mode {
            if let Err(e) = self.db.update_graph_approval_mode(&graph_id, mode) {
                return Ok(error_result(&e.to_string()));
            }
        }

        self.write_graph_update(
            &graph_id,
            parsed,
            params.allow_dirty_start,
            params.require_spec_type,
            spec_review_mode,
        )
        .await
    }
}

impl TaskTriggerHandler {
    /// Write the parsed update to the store, apply the spec-review mode
    /// change, and narrate the edit — the write half of `graph_update_impl`.
    pub(crate) async fn write_graph_update(
        &self,
        graph_id: &str,
        parsed: ParsedGraphUpdate<'_>,
        allow_dirty_start: Option<bool>,
        require_spec_type: Option<bool>,
        spec_review_mode: Option<GraphSpecReviewMode>,
    ) -> Result<CallToolResult, McpError> {
        let (hooks_changed, infra_node_changed) = self
            .persist_graph_update(graph_id, parsed, allow_dirty_start, require_spec_type)
            .await?;

        if let Some(mode) = spec_review_mode {
            crate::daemon::handler_spec_review_mode::apply_spec_review_mode_update(
                &self.db, graph_id, mode,
            )?;
        }

        let active_run_note = if hooks_changed {
            remaining_hook_events_for_active_run(&self.db, graph_id)
        } else {
            None
        };
        record_graph_update_narration(
            &self.db,
            graph_id,
            hooks_changed,
            infra_node_changed,
            allow_dirty_start,
        );
        Ok(build_graph_update_response(
            graph_id,
            active_run_note.as_deref(),
        ))
    }

    /// Reconcile a graph's live trigger wiring after create/update: wake the
    /// cron scheduler for cron graphs, and start the file watcher for watch
    /// graphs when the trigger is currently active. Manual graphs need no wiring.
    pub(crate) async fn activate_graph_trigger(&self, lp: &Graph) {
        if lp.is_cron() {
            self.scheduler_notify.notify_one();
        } else if lp.is_watch() {
            if lp.enabled && !lp.is_expired() {
                if let Err(e) = self.watcher_engine.start_graph_watcher(lp).await {
                    tracing::warn!("Graph '{}' saved but watcher failed to start: {}", lp.id, e);
                }
            } else {
                let _ = self.watcher_engine.stop_graph_watcher(&lp.id).await;
            }
        } else {
            self.scheduler_notify.notify_one();
        }
    }
}

/// Build a graph [`Trigger`] from MCP parameters, reusing the same cron/watch
/// validation as agents. Returns `Ok(None)` for a manual graph (no trigger or
/// `kind = "manual"`), and an `Err(message)` for invalid input.
pub(crate) fn build_graph_trigger(
    params: &Option<GraphTriggerParams>,
) -> Result<Option<Trigger>, String> {
    let Some(params) = params else {
        return Ok(None);
    };

    match params.kind.trim().to_ascii_lowercase().as_str() {
        "" | "manual" => Ok(None),
        "cron" => {
            let schedule = params
                .schedule
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or("A cron trigger requires a 'schedule' expression.")?;
            if !crate::scheduler::validate_cron(schedule) {
                return Err(format!("Invalid cron expression: '{schedule}'."));
            }
            Ok(Some(Trigger::Cron {
                schedule_expr: schedule.to_string(),
            }))
        }
        "watch" => {
            let path = params
                .path
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or("A watch trigger requires a 'path'.")?;
            if !std::path::Path::new(path).is_absolute() {
                return Err("Watch trigger 'path' must be absolute.".into());
            }
            let event_strs = params
                .events
                .clone()
                .filter(|events| !events.is_empty())
                .ok_or("A watch trigger requires at least one event.")?;
            let events = crate::domain::models::WatchEvent::parse_list(&event_strs)?;
            Ok(Some(Trigger::Watch {
                path: path.to_string(),
                events,
                debounce_seconds: params.debounce_seconds.unwrap_or(2),
                recursive: params.recursive.unwrap_or(false),
            }))
        }
        other => Err(format!(
            "Unknown trigger kind '{other}'. Use 'cron', 'watch', or 'manual'."
        )),
    }
}

/// CM45: when a `graph_edit` changes hooks while a run is active, name the
/// events that run will still fire under the new hooks — the events the
/// just-applied map configures that have not already fired since the run
/// started. Returns `None` when no run is active, when nothing was configured,
/// or when every configured event has already fired this run (FR2: hooks are
/// never retroactive).
fn remaining_hook_events_for_active_run(db: &Database, graph_id: &str) -> Option<String> {
    let lp = db.get_graph(graph_id).ok().flatten()?;
    let active = matches!(lp.status, GraphStatus::Running | GraphStatus::Pausing)
        || find_in_flight_run(db, graph_id).ok().flatten().is_some();
    if !active {
        return None;
    }
    let fired: std::collections::HashSet<GraphHookEvent> = db
        .list_graph_completion_hook_runs(graph_id)
        .unwrap_or_default()
        .into_iter()
        .filter(|run| lp.started_at.is_none_or(|start| run.started_at >= start))
        .map(|run| run.event)
        .collect();
    let remaining: Vec<&str> = lp
        .hooks
        .keys()
        .filter(|event| !fired.contains(event))
        .map(|event| event.as_str())
        .collect();
    if remaining.is_empty() {
        return None;
    }
    Some(format!(
        "A run is active; the new hooks apply to the current run's remaining events: {}.",
        remaining.join(", ")
    ))
}

/// Build a validated [`crate::domain::graphs::GraphCompletionHook`] from MCP
/// params — an agent payload (platform + prompt), a command, an
/// interactive message (prompt + target_session_id), or a graph launch
/// (target_graph_id). Exactly one mode must be configured; any other
/// combination is rejected.
pub(crate) fn validate_graph_hook_templates(
    params: &GraphCompletionHookParams,
) -> Result<(), String> {
    let templates = [
        ("prompt", params.prompt.as_deref()),
        ("command", params.command.as_deref()),
        ("idea", params.idea.as_deref()),
    ];
    for (field, template) in templates {
        let Some(template) = template else {
            continue;
        };
        let unknown =
            crate::domain::prompts::unbindable_placeholders(template, GRAPH_HOOK_BINDINGS);
        if !unknown.is_empty() {
            return Err(format!(
                "Hook {field} contains unknown placeholder(s): {}. Supported graph hook placeholders: {}.",
                unknown.join(", "),
                GRAPH_HOOK_BINDINGS
                    .iter()
                    .map(|name| format!("{{{{{name}}}}}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    Ok(())
}

pub(crate) fn build_graph_completion_hook(
    params: &GraphCompletionHookParams,
) -> Result<crate::domain::graphs::GraphCompletionHook, String> {
    validate_graph_hook_templates(params)?;
    let modes = graph_hook_modes(params);

    if params.raw == Some(true) && !modes.target && !modes.target_name {
        return Err(
            "Hook 'raw' applies only to interactive hooks (prompt + target_session_id or target_session_name)."
                .to_string(),
        );
    }

    if modes.target_graph {
        return build_graph_hook_target(params, &modes);
    }

    // CM27: 'target_session_id' and 'target_session_name' are alternative
    // ways to say the same thing (an interactive hook's destination) — never
    // both, and if the caller clearly means an interactive hook (they set
    // `prompt` but no other mode), never neither either. One message covers
    // both misconfigurations because "set exactly one of X or Y" is true
    // whether zero or two of them are set.
    if modes.target && modes.target_name {
        return Err(
            "Interactive hook requires exactly one of 'target_session_id' \
             or 'target_session_name', not both."
                .to_string(),
        );
    }
    if modes.prompt
        && !modes.target
        && !modes.target_name
        && params.platform.is_none()
        && params.command.is_none()
        && !non_blank(params.crew.as_deref())
    {
        return Err(
            "Interactive hook requires exactly one of 'target_session_id' \
             or 'target_session_name'."
                .to_string(),
        );
    }

    if modes.target || modes.target_name {
        return build_interactive_graph_hook(params, &modes);
    }

    if (modes.platform || modes.crew) && modes.command {
        return Err("Hook cannot have both a 'command' and an agent payload \
             ('platform'/'crew'/'prompt'). Configure exactly one."
            .to_string());
    }
    if !modes.platform && !modes.crew && !modes.command {
        return Err("Hook must have either a 'command', an agent payload \
             ('platform'/'crew' + 'prompt'), an interactive payload \
             ('target_session_id' + 'prompt'), or a graph payload \
             ('target_graph_id'). Configure exactly one."
            .to_string());
    }

    if modes.platform || modes.crew {
        return build_agent_graph_hook(params);
    }

    build_command_graph_hook(params)
}

/// Which hook mode the params select. Computed once from trimmed non-empty
/// presence, so every validation and builder below reads the same
/// booleans — at most one mode may be configured.
pub(crate) struct GraphHookModes {
    /// `target_graph_id` set — the graph-launch mode.
    pub(crate) target_graph: bool,
    /// `target_session_id` set — interactive mode, by id.
    pub(crate) target: bool,
    /// `target_session_name` set — interactive mode, by name.
    pub(crate) target_name: bool,
    /// `platform` set — agent payload mode.
    pub(crate) platform: bool,
    /// CM49: `crew` set — agent payload mode (the alternative to `platform`).
    pub(crate) crew: bool,
    /// `command` set — shell command mode.
    pub(crate) command: bool,
    /// `prompt` set — the payload text.
    pub(crate) prompt: bool,
    /// `model` set — agent payload model override.
    pub(crate) model: bool,
    /// `effort` set — agent payload effort override.
    pub(crate) effort: bool,
}

/// Trimmed non-empty presence — the same test every hook field is judged by.
pub(crate) fn non_blank(value: Option<&str>) -> bool {
    value.is_some_and(|s| !s.trim().is_empty())
}

pub(crate) fn graph_hook_modes(params: &GraphCompletionHookParams) -> GraphHookModes {
    GraphHookModes {
        target_graph: non_blank(params.target_graph_id.as_deref()),
        target: non_blank(params.target_session_id.as_deref()),
        target_name: non_blank(params.target_session_name.as_deref()),
        platform: non_blank(params.platform.as_deref()),
        crew: non_blank(params.crew.as_deref()),
        command: non_blank(params.command.as_deref()),
        prompt: non_blank(params.prompt.as_deref()),
        model: non_blank(params.model.as_deref()),
        effort: non_blank(params.effort.as_deref()),
    }
}

/// The graph-launch hook: `target_graph_id`, optionally paired with exactly
/// one of `queue_id`/`idea`. Exclusivity against every other mode's fields
/// is checked before anything else, exactly as the planner has always done.
pub(crate) fn build_graph_hook_target(
    params: &GraphCompletionHookParams,
    modes: &GraphHookModes,
) -> Result<crate::domain::graphs::GraphCompletionHook, String> {
    if modes.platform
        || modes.crew
        || modes.command
        || modes.target
        || modes.target_name
        || modes.model
        || modes.effort
    {
        return Err(
            "Graph hook ('target_graph_id') must not set 'platform', 'crew', 'command', \
             'target_session_id', 'target_session_name', 'model', or 'effort'. Configure exactly one hook mode."
                .to_string(),
        );
    }
    let queue_id = params
        .queue_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let idea = params
        .idea
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if queue_id.is_some() && idea.is_some() {
        return Err("Graph hook: 'queue_id' and 'idea' are mutually exclusive.".to_string());
    }
    let target_graph_id = params
        .target_graph_id
        .as_deref()
        .unwrap()
        .trim()
        .to_string();

    Ok(crate::domain::graphs::GraphCompletionHook {
        platform: None,
        model: None,
        effort: None,
        prompt: None,
        command: None,
        target_session_id: None,
        target_session_name: None,
        timeout_minutes: None,
        target_graph_id: Some(target_graph_id),
        queue_id,
        workdir_override: params
            .workdir_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        idea,

        crew: None,
        spec_ids: None,
        raw: None,
    })
}

/// The interactive hook: a prompt plus exactly one of `target_session_id`/
/// `target_session_name`, and no agent/command fields (the caller has
/// already rejected both-or-neither targets and a targetless prompt).
pub(crate) fn build_interactive_graph_hook(
    params: &GraphCompletionHookParams,
    modes: &GraphHookModes,
) -> Result<crate::domain::graphs::GraphCompletionHook, String> {
    if modes.platform || modes.crew || modes.command || modes.model || modes.effort {
        return Err(
            "Interactive hook ('target_session_id'/'target_session_name' + 'prompt') must not \
             set 'platform', 'crew', 'model', 'effort', or 'command'. Configure exactly one hook mode."
                .to_string(),
        );
    }
    if !modes.prompt {
        return Err("Interactive hook 'prompt' must not be empty.".to_string());
    }
    if params.raw == Some(true)
        && params
            .prompt
            .as_deref()
            .is_some_and(|prompt| prompt.contains('\n') || prompt.contains('\r'))
    {
        return Err(
            "Hook 'raw' prompts must be a single line: a line break would submit the text early. Remove the line breaks or turn raw off."
                .to_string(),
        );
    }
    let (target_session_id, target_session_name) = if modes.target {
        (
            Some(
                params
                    .target_session_id
                    .as_deref()
                    .unwrap()
                    .trim()
                    .to_string(),
            ),
            None,
        )
    } else {
        (
            None,
            Some(
                params
                    .target_session_name
                    .as_deref()
                    .unwrap()
                    .trim()
                    .to_string(),
            ),
        )
    };
    let prompt = params.prompt.as_deref().unwrap().trim().to_string();

    Ok(crate::domain::graphs::GraphCompletionHook {
        platform: None,
        model: None,
        effort: None,
        prompt: Some(prompt),
        command: None,
        target_session_id,
        timeout_minutes: params.timeout_minutes,
        target_graph_id: None,
        queue_id: None,
        workdir_override: None,
        idea: None,
        target_session_name,

        crew: None,
        spec_ids: None,
        raw: params.raw,
    })
}

/// The agent hook: `platform` or `crew` (exactly one) + prompt (+ optional
/// model/effort). A prompt that is empty once trimmed is rejected, not
/// silently dropped.
pub(crate) fn build_agent_graph_hook(
    params: &GraphCompletionHookParams,
) -> Result<crate::domain::graphs::GraphCompletionHook, String> {
    let platform = params
        .platform
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let crew = params
        .crew
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    if platform.is_some() && crew.is_some() {
        return Err("Agent hook must have either 'platform' or 'crew', never both.".to_string());
    }
    if platform.is_none() && crew.is_none() {
        return Err("Agent hook must have a 'platform' or a 'crew'.".to_string());
    }
    let prompt = params
        .prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Agent hook 'prompt' must not be empty.".to_string())?
        .to_string();
    let model = params
        .model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let effort = params
        .effort
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);

    Ok(crate::domain::graphs::GraphCompletionHook {
        platform,
        crew,
        model,
        effort,
        prompt: Some(prompt),
        command: None,
        target_session_id: None,
        target_session_name: None,
        timeout_minutes: params.timeout_minutes,
        target_graph_id: None,
        queue_id: None,
        workdir_override: None,
        idea: None,
        spec_ids: None,
        raw: None,
    })
}

/// The command hook — the last mode standing once every other one has been
/// rejected: a non-blank command, nothing else set.
pub(crate) fn build_command_graph_hook(
    params: &GraphCompletionHookParams,
) -> Result<crate::domain::graphs::GraphCompletionHook, String> {
    let command = params.command.as_deref().unwrap().trim().to_string();
    Ok(crate::domain::graphs::GraphCompletionHook {
        platform: None,
        model: None,
        effort: None,
        prompt: None,
        command: Some(command),
        target_session_id: None,
        target_session_name: None,
        timeout_minutes: params.timeout_minutes,
        target_graph_id: None,
        queue_id: None,
        workdir_override: None,
        idea: None,

        crew: None,
        spec_ids: None,
        raw: None,
    })
}
