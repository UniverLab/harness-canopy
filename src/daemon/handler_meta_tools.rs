//! Response builders split out of `daemon::handler_meta` (file-size gate).
//! Moved verbatim; tool names, schemas, and behaviour unchanged.

/// Async spawn response body: the running handle plus `"notify"` — the
/// notified session's name, or `"none"` when nobody is notified (FR6).
/// `notify_name` is the `prepare_spawn_notify` name resolved above.
pub(crate) fn async_spawn_json(
    id: &str,
    notify_name: Option<&str>,
    effort_not_applied: Option<&str>,
) -> serde_json::Value {
    let mut json = serde_json::json!({
        "id": id,
        "status": "running",
        "handle": id,
    });
    json["notify"] = match notify_name {
        Some(name) => serde_json::json!(name),
        None => serde_json::json!("none"),
    };
    if let Some(reason) = effort_not_applied {
        json["effort_not_applied"] = serde_json::json!(reason);
    }
    json
}

/// Blocking spawn response body: identical shape to `subagent` `collect`
/// (guideline), plus the wait accounting FR3 requires on timeouts.
pub(crate) fn blocking_spawn_json(
    blocking_result: crate::daemon::subagent::BlockingSpawnResult,
    timeout_minutes: u64,
) -> serde_json::Value {
    let result = blocking_result.result;
    let mut json = serde_json::json!({
        "id": result.id,
        "status": result.status,
        "exit_code": result.exit_code,
        "stdout": result.stdout,
        "stderr": result.stderr,
        "mcp_surface": result.mcp_surface,
        "platform": result.platform,
        "model": result.model,
        "waited_secs": blocking_result.waited_secs,
        "waited_minutes": timeout_minutes,
        "timed_out": blocking_result.timed_out,
    });
    if let Some(reason) = blocking_result.effort_not_applied {
        json["effort_not_applied"] = serde_json::json!(reason);
    }
    json
}

/// The consolidated tool map every `get_tools` scope serves: one line per tool,
/// each naming the tool, its actions, and what it is for. Alphabetical by
/// tool name, matching the canonical listing. The sync protocol is retired,
/// so every scope carries the same map — the scopes differ only in their
/// protocol steps.
fn tool_map_entries() -> Vec<&'static str> {
    vec![
        "agent — list, get, logs, status; read background agents, logs, and daemon health",
        "agent_edit — add, watch, update, remove, enable, disable, schedule, run; manage background agents",
        "agent_report — report a run's execution status (the only way to report a run)",
        "approval — list, get, approve, reject; list, inspect and decide pending approvals across graphs",
        "calendar — list_events, create_event, update_event, delete_event, list_milestones, create_milestone, update_milestone, delete_milestone; manage personal calendar events and project milestones",
        "catalogue — search; search the community graphs catalogue before building your own",
        "config — get, list, set, reset; read and change canopy settings",
        "crew — list, get, create, update, delete, assignments; manage crews and read harness/model assignments",
        "get_tools — this map: the right tools and protocol per scope",
        "graph — list, get, export, validate, audit, events, node_runs, node_run, metrics; read graphs, specs, runs, events, metrics",
        "graph_complete_node — complete an active graph node",
        "graph_control — run, pause, continue, reset, preflight, schedule_continue, schedule_autorun, schedule_run, list_scheduled_runs, cancel_scheduled_run, run_scheduled_run; run and manage graph execution",
        "graph_edge — add, update, delete; wire graph nodes",
        "graph_edit — create, update, archive, restore, import, install, attach_spec, detach_spec, update_spec; author graphs and specs",
        "graph_ensemble — add, update, delete, copy; author multi-member ensembles",
        "graph_node — add, update, delete, copy; author graph nodes",
        "graph_report_blocker — report a blocker for an active graph node",
        "handoff_get — read one handoff record in full by id; read-only",
        "handoff_list — list handoff records, newest first, filtered by receiver_session_id and status (pending or received); read-only",
        "handoff_mark_received — mark one handoff received, recording when and by which session; one call, repeats change nothing",
        "harness — models, probe, probe_recent, refresh_registry, roster_list, roster_set, roster_clear, roster_check; inspect catalogs, probe liveness, manage the roster",
        "help — how Canopy works (tools, CLI, configuration, concepts) from the embedded docs with sources, or judgment questions routed to the advisor; read-only",
        "intelligence_admin — delete_node, delete_relation, walk, list_projects, link_projects; prune the knowledge graph and link projects",
        "intelligence_get_context — curated project context for session start",
        "intelligence_search — full-text search across intelligence nodes",
        "intelligence_upsert — persist a fact, pattern, or session summary",
        "node — list, get, install, remove; manage shareable node documents",
        "project — list, register, remap, search, unregister, update; manage the project registry",
        "queue — create, list, add_spec, remove_spec, reorder, set_group; author ordered spec queues",
        "rag — search, compact; semantic search over indexed content and vector-store maintenance",
        "remote — status, disconnect, trust_remove; remote control of this hub from the browser",
        "scheduled_prompts — create, list, cancel; schedule a prompt for future delivery, list and cancel pending scheduled sends",
        "session — list, open, rename, set_conversation, screen, handoff_save; list, open and rename interactive sessions, read a live screen, and save handoffs",
        "shelf — send, list, read, delete; copy files onto a session's shelf, read them back and delete your own files for good",
        "spec — list, get, section, notes; read specs, sections, and notes",
        "spec_edit — create, update, delete, set_status, note_write; author and transition specs",
        "subagent — spawn, collect; launch ephemeral subagents and collect their results",
    ]
}

pub(crate) fn build_get_tools_response(scope: &str) -> serde_json::Value {
    let mut out = match scope {
        "session_start" => serde_json::json!({
            "scope": "session_start",
            "risk": "low",
            "protocol": [
                "1. Call intelligence_get_context(scope=\"light\") to load workspace brief.",
                "2. If this workdir is new here, call project register to register it.",
                "3. Use intelligence_search to find prior art before starting.",
                "4. Respond to the user with context in hand."
            ],
        }),
        "file_write" => serde_json::json!({
            "scope": "file_write",
            "risk": "high",
            "protocol": [
                "1. Read the file (or the surrounding code) before modifying it.",
                "2. Modify the file.",
                "3. Run the smallest check that covers the change."
            ],
        }),
        "test_run" => serde_json::json!({
            "scope": "test_run",
            "risk": "medium",
            "protocol": [
                "1. Note which suite or command you are running.",
                "2. Run the tests.",
                "3. On failure, fix or report the failure before moving on."
            ],
        }),
        "close_session" => serde_json::json!({
            "scope": "close_session",
            "risk": "low",
            "protocol": [
                "1. Call intelligence_upsert(kind=\"fact\", title=\"Session summary: <mission>\", body=\"<what was done>\", \
                   metadata={\"type\": \"session_summary\", workdir, summary, ...}) — store the session summary in project context.",
                "2. Do NOT manually call any close/shutdown tool — daemon handles it."
            ],
        }),
        "multi_agent" => serde_json::json!({
            "scope": "multi_agent",
            "risk": "varies",
            "protocol": [
                "1. Call session with action list to see every live session before addressing one.",
                "2. Use scheduled_prompts to wake another session (or your future self) instead of polling.",
                "3. Persist shared findings with intelligence_upsert so other agents find them via intelligence_search.",
                "4. Write only the message body in a scheduled prompt; never add a sender or 'from' line: the engine adds the header."
            ],
        }),
        _ => unreachable!(),
    };
    if let Some(obj) = out.as_object_mut() {
        obj.insert(
            "deprecated_aliases".to_string(),
            serde_json::json!([
                "advisor_ask → help with lane experience",
                "graph_enqueue_idea → graph_control with action enqueue_idea",
                "handoff_save → session with action handoff_save",
                "session_list → session with action list",
                "session_open → session with action open",
                "session_rename → session with action rename",
                "session_set_conversation → session with action set_conversation",
                "session_screen → session with action screen",
                "session_send_file → shelf with action send",
                "session_list_files → shelf with action list",
                "session_read_file → shelf with action read"
            ]),
        );
        obj.insert(
            "tools".to_string(),
            serde_json::Value::Array(
                tool_map_entries()
                    .into_iter()
                    .map(|entry| serde_json::Value::String(entry.to_string()))
                    .collect(),
            ),
        );
    }
    out
}

pub(crate) fn rag_result_json(r: &crate::rag::vector_store::SearchResult) -> serde_json::Value {
    serde_json::json!({
        "source": r.file_path,
        "content": r.content,
        "distance": r.distance,
    })
}
