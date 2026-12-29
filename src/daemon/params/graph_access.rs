use super::*;

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphNodeRunsListParams {
    /// Graph ID whose node runs to list.
    pub graph_id: String,
    /// Narrow to one spec's runs.
    pub spec_id: Option<String>,
    /// Narrow to one node's runs.
    pub node_id: Option<String>,
    /// Maximum number of runs to return, most recent first. Defaults to 20,
    /// capped at 200.
    pub limit: Option<u32>,
    /// Number of most-recent runs to skip before returning `limit` more —
    /// page past the default page (e.g. `offset: 20` for the next page after
    /// the default). Defaults to 0.
    pub offset: Option<u32>,
    /// Compact mode: emit id, node_name, status, iteration, spec_name, started_at, completed_at. Default: false.
    pub compact: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphNodeRunGetParams {
    /// The node run ID (the `id` field from graph's results).
    pub run_id: String,
}

/// CM46: read one graph's durable event log.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphEventsParams {
    /// Graph ID (or unambiguous id prefix) whose events to read.
    pub graph_id: String,
    /// Only events with `id` strictly greater than this — the paging cursor.
    pub since_id: Option<i64>,
    /// Only events at/after this RFC3339 timestamp. Used by `canopy graph log
    /// --since <RFC3339>`; `since_id` wins when both are given.
    pub since_ts: Option<String>,
    /// Narrow to one spec's events (id or prefix).
    pub spec_id: Option<String>,
    /// Narrow to these event kinds (e.g. `["node_finished","hook_fired"]`).
    pub kinds: Option<Vec<String>>,
    /// Maximum events to return, oldest first. Defaults to 200, capped at 200.
    pub limit: Option<u32>,
    /// When true, each event also carries its parsed `payload` JSON.
    pub include_payload: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphPreflightReviewer {
    /// CLI platform to run the reviewer with (e.g. "opencode", "claude").
    pub platform: String,
    /// Optional model for that platform. Omitted = platform default.
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphPreflightParams {
    /// Graph ID to preflight.
    pub graph_id: String,
    /// Seconds to wait for each probe's response before reporting a
    /// timeout. Defaults to 30, clamped to [5, 120].
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
    /// Optional background design-review agent: when set, names the
    /// platform+model pair that audits the graph's design. The review runs
    /// in the background and never blocks or fails the probe results.
    #[serde(default)]
    pub reviewer: Option<GraphPreflightReviewer>,
}

#[derive(Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphListParams {
    /// Optional absolute workdir filter.
    pub workdir: Option<String>,
    /// Include archived graphs in the results. Defaults to `false` — the
    /// same "browsing" view as the TUI's main Graphs list, which excludes
    /// archived graphs. An archived graph is still reachable directly by id
    /// via `graph` regardless of this flag.
    #[serde(default)]
    pub include_archived: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphArchiveParams {
    /// Graph ID to archive.
    pub graph_id: String,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionListParams {
    /// Exact session id to look up. Omit to list live sessions.
    pub session_id: Option<String>,
    /// Max rows when listing. Defaults to fit the result budget, capped at 200.
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionScreenParams {
    /// Live session id or name whose screen to read.
    pub session: String,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionOpenParams {
    /// Harness name to run, for example "claude".
    pub cli: String,
    /// Absolute workdir, or a path starting with `~`.
    pub workdir: String,
    /// Optional model for the harness.
    pub model: Option<String>,
    /// Wanted session name.
    pub name: Option<String>,
    /// First prompt to deliver once the session starts.
    pub prompt: Option<String>,
    /// Start with the harness's yolo flag, so it runs without approval
    /// prompts. False by default. Refused for a harness with no `yolo_flag`,
    /// and refused when called by an agent running inside a graph node.
    #[serde(default)]
    pub yolo: Option<bool>,
    /// Resume this harness conversation instead of starting a fresh one. The
    /// stored session records this conversation id. Refused when it is
    /// already open in a live session, and when the harness cannot resume a
    /// given conversation.
    #[serde(default)]
    pub conversation_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionRenameParams {
    /// Live session id or name to rename.
    pub target: String,
    /// New session name (1-32 chars, lowercase a-z, digits, '-').
    pub new_name: String,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionSetConversationParams {
    /// Stored interactive session id or name.
    pub target: String,
    /// Harness conversation id to bind.
    pub conversation_id: String,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ScheduledPromptCreateParams {
    /// The prompt text to deliver. Plain text only — delivered to the target
    /// session exactly as typed, the same as a promptbuilder send.
    pub prompt: String,
    /// Target interactive session id. Omit to schedule to your own session.
    /// May also carry a live session name when no live session has that exact UUID.
    pub target_session_id: Option<String>,
    /// Target interactive session name. Resolved to a single live interactive session.
    pub target_session_name: Option<String>,
    /// ISO 8601 absolute time to fire at. Mutually exclusive with `in_seconds`.
    pub at: Option<String>,
    /// Relative delay in whole seconds. Mutually exclusive with `at`.
    pub in_seconds: Option<i64>,
    /// When true, deliver the prompt exactly as typed: no paste envelope and
    /// never grouped with other deliveries, so slash commands such as /compact
    /// run. Single line only. Omit or false for the normal delivery.
    pub raw: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ScheduledPromptListParams {
    /// Session id to list pending scheduled sends for. Omit for your own session.
    pub session_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ScheduledPromptCancelParams {
    /// Scheduled prompt id, as returned by the scheduled_prompts create action.
    pub id: String,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphRestoreParams {
    /// Graph ID to restore from the archive back to the main list.
    pub graph_id: String,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphRunParams {
    /// Graph ID.
    pub graph_id: String,
    /// Optional queue ID. When set, the graph runs the queue's pending specs (in
    /// queue order) through the graph instead of its own bound specs.
    /// Queue membership is unaffected — specs stay standalone.
    pub queue_id: Option<String>,
    /// Optional absolute workdir override for this run only. Wins over the
    /// graph's own `workdir`; the graph's `workdir` is left unchanged.
    pub workdir: Option<String>,
    /// Optional free-form text fed to nodes as `{{spec_content}}` when the graph
    /// has no bound specs and no queue. The graph must still have a top-level
    /// graph. Mutually exclusive with `queue_id`.
    pub idea: Option<String>,
    /// Sandbox mode is removed: passing true fails the run with a
    /// redirect to the harness global instruction file (see
    /// `docs/global-harness-pil.md`). Kept so old callers fail loudly
    /// instead of silently changing behaviour.
    pub sandbox: Option<bool>,
    /// When set, start the first spec this run executes at this graph node
    /// instead of at the graph's Start node: a node id, an unambiguous node-id
    /// prefix, a node name, or an ensemble name. Only the first spec is
    /// directed; later specs begin at Start as usual.
    #[serde(default)]
    pub start_node_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphPauseParams {
    /// Graph ID.
    pub graph_id: String,
    /// If true, immediately terminate the running node and mark it as
    /// interrupted. If false (default), wait for the running node to
    /// complete naturally before pausing.
    #[serde(default)]
    pub interrupt: Option<bool>,
    /// Optional operator reason for the pause, at most 500 characters. Blank
    /// counts as absent. With `interrupt` it is written into each interrupted
    /// run's summary and the activity entry; it is recorded either way.
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphResetParams {
    /// Graph ID.
    pub graph_id: String,
    /// Specific spec IDs to reset to pending, even if already completed.
    /// Omit to reset every spec that isn't already completed, leaving
    /// completed specs untouched so graph_control run resumes at the first pending one.
    pub specs: Option<Vec<String>>,
    /// When true, delete every spec_note of the reset specs. Default false
    /// preserves notes across a reset (they are keyed by spec, not run).
    #[serde(default)]
    pub clear_notes: bool,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphApproveParams {
    /// Graph ID parked in `awaiting_approval`.
    pub graph_id: String,
    /// Optional human note recorded on the approval decision and passed to
    /// downstream nodes as `{{previous_output}}`/`{{previous_feedback}}`.
    #[serde(default)]
    pub comment: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphRejectParams {
    /// Graph ID parked in `awaiting_approval`.
    pub graph_id: String,
    /// Optional human note recorded on the rejection and routed to `fail`
    /// edges as `{{previous_feedback}}`.
    #[serde(default)]
    pub comment: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphContinueParams {
    /// Graph ID.
    pub graph_id: String,
    /// Continue mode: retry_current_node, skip_next_spec or run_from_node.
    /// (Named `mode`, not `action`: `action` is the dispatch key of the
    /// `graph_control` tool, and one JSON object cannot carry it twice.)
    pub mode: String,
    /// Action argument for `run_from_node`: the node (id, unambiguous id prefix,
    /// node name, or ensemble name) the directed run starts at.
    #[serde(default)]
    pub node_id: Option<String>,
    /// Action argument for `run_from_node`: the spec to start at that node.
    /// Defaults to the graph's current spec.
    #[serde(default)]
    pub spec_id: Option<String>,
    /// Optional absolute workdir for the continued run. Wins over the run's
    /// workdir; without it the run keeps the workdir it was launched with
    /// (never the graph's stored workdir).
    #[serde(default)]
    pub workdir: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphScheduleAutorunParams {
    /// Graph ID.
    pub graph_id: String,
    /// ISO 8601 timestamp at which the graph should resume, e.g.
    /// "2026-07-10T09:00:00Z". Fires once, then the schedule is cleared.
    /// Omit (or pass null) to cancel any pending autorun schedule instead of
    /// setting a new one. Mutually exclusive with `quota_reset_message` —
    /// prefer that field for a quota-limit CLI message instead of computing
    /// the timestamp yourself.
    pub at: Option<String>,
    /// Raw CLI quota-limit message, e.g. "You've hit your session limit ·
    /// resets 1pm (America/Bogota)". When set, the engine parses the stated
    /// local reset time and timezone itself and computes the UTC resume
    /// instant deterministically (plus a small safety margin) instead of
    /// requiring you to do that arithmetic — this is the preferred way to
    /// reschedule after a quota failure. Mutually exclusive with `at`.
    pub quota_reset_message: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphScheduleContinueParams {
    /// Graph ID.
    pub graph_id: String,
    /// ISO 8601 timestamp at which a still-paused graph should auto-continue,
    /// e.g. "2026-07-10T09:00:00Z". Fires once, then the schedule is
    /// cleared. Omit (or pass null) to cancel any pending auto-continue
    /// schedule instead of setting a new one.
    pub at: Option<String>,
    /// `graph_control continue` mode to apply when it fires: retry_current_node or
    /// skip_next_spec. Defaults to retry_current_node when omitted.
    /// (Named `mode`, not `action`: `action` is the dispatch key of the
    /// `graph_control` tool, and one JSON object cannot carry it twice.)
    pub mode: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphCompleteNodeParams {
    /// The exact node run ID this report belongs to. Omit it inside a node
    /// run: it is read from the CANOPY_NODE_RUN_ID environment variable the
    /// engine sets on every agent process. Required so a report can never
    /// be misattributed to a different, newer attempt at the same node.
    pub run_id: Option<String>,
    /// Graph node ID. Omit it inside a node run: it is read from the
    /// CANOPY_NODE_ID environment variable alongside `run_id`.
    pub node_id: Option<String>,
    /// pass or fail.
    pub status: String,
    /// Node output payload.
    pub output: String,
    /// Human-readable summary.
    pub summary: String,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphReportBlockerParams {
    /// The exact node run ID this report belongs to. Omit it inside a node
    /// run: it is read from the CANOPY_NODE_RUN_ID environment variable the
    /// engine sets on every agent process. Required so a report can never
    /// be misattributed to a different, newer attempt at the same node.
    pub run_id: Option<String>,
    /// Graph node ID. Omit it inside a node run: it is read from the
    /// CANOPY_NODE_ID environment variable alongside `run_id`.
    pub node_id: Option<String>,
    /// Human-readable blocker description.
    pub description: String,
}

/// CM47: write or replace one spec note. Exactly one of `run_id` / `spec_id`
/// must be present: `run_id` resolves the owner from the active run (the
/// node, or that node's ensemble), `spec_id` alone writes the `operator` note.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SpecNoteWriteParams {
    /// The active run's id (from the [REPORTING] block). Refused when the run
    /// is no longer running. Mutually exclusive with `spec_id`.
    pub run_id: Option<String>,
    /// Spec id for the `operator` note (no run). For the operator only; a node
    /// agent must pass `run_id`. Mutually exclusive with `run_id`.
    pub spec_id: Option<String>,
    /// Note body, at most 2500 characters. Replaces the caller's previous note.
    pub body: String,
}

/// CM47: read every note of one spec, newest first.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SpecNotesGetParams {
    /// Spec ID (or unambiguous id prefix) whose notes to read.
    pub spec_id: String,
}

#[derive(Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphMetricsParams {
    /// Window start: RFC 3339 instant or duration like `7d`, `30m`.
    /// Defaults to `7d`.
    pub since: Option<String>,
    /// Narrow to one graph (name or id/prefix).
    pub graph_id: Option<String>,
    /// Grouping: `graph` (default), `node`, or `model`.
    pub by: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphScheduleRunParams {
    /// Graph ID (or unambiguous id prefix).
    pub graph_id: String,
    /// RFC 3339 timestamp in the future at which the graph should run once.
    pub at: String,
    /// Optional free-form text fed to nodes as `{{spec_content}}`. Mutually exclusive with `queue_id`.
    pub idea: Option<String>,
    /// Optional queue ID to run instead of bound specs. Mutually exclusive with `idea`.
    pub queue_id: Option<String>,
    /// Optional absolute workdir override for this run.
    pub workdir: Option<String>,
    /// Policy when `at` was missed while the daemon was offline: `"skip"` (default) or `"run"`.
    pub on_miss: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphListScheduledRunsParams {
    /// Optional graph ID (or prefix) filter.
    pub graph_id: Option<String>,
    /// Optional status filter: `"pending"`, `"fired"`, `"missed"`, or `"cancelled"`.
    pub status: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphScheduledRunIdParams {
    /// Scheduled run ID.
    pub id: String,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphEnqueueIdeaParams {
    /// Graph ID.
    pub graph_id: String,
    /// Plain-text idea to queue; no `<spec>` syntax, no `spec_review`.
    pub idea: String,
    /// Optional short title for the queued idea.
    #[serde(default)]
    pub title: Option<String>,
    /// Start draining automatically when the graph is idle. Defaults to true.
    #[serde(default)]
    pub auto_start: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphEnqueueIdeaToolParams {
    /// Graph ID.
    pub graph_id: String,
    /// Plain-text idea to queue; no `<spec>` syntax, no `spec_review`.
    pub idea: String,
    /// Optional short title for the queued idea.
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphIdeasListParams {
    /// Graph ID.
    pub graph_id: String,
    /// Only ideas in this status
    /// (`pending`, `running`, `completed`, `failed`, `skipped`).
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphIdeaActionParams {
    /// Graph ID.
    pub graph_id: String,
    /// Idea ID (full or unambiguous prefix within the graph).
    pub idea_id: String,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphCancelIdeaParams {
    /// Graph ID.
    pub graph_id: String,
    /// Idea ID (full or unambiguous prefix within the graph).
    pub idea_id: String,
    /// Operator reason recorded on the skipped idea.
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphEditIdeaParams {
    /// Graph ID.
    pub graph_id: String,
    /// Idea ID (full or unambiguous prefix within the graph).
    pub idea_id: String,
    /// Replacement idea text (must not be blank).
    #[serde(default)]
    pub idea: Option<String>,
    /// Replacement short title.
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct QueueCreateParams {
    /// Human-readable queue name.
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct QueueAddSpecParams {
    /// Existing queue ID.
    pub queue_id: String,
    /// Existing spec ID to add to the queue.
    pub spec_id: String,
    /// Optional context group. Specs sharing a group in the same queue reuse
    /// one warm harness session: a grouped spec resumes the session captured
    /// by the previous successfully-completed sibling in the group instead of
    /// re-analyzing the repo from cold. Omit for an independent, ungrouped
    /// member.
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct QueueListParams {
    /// Existing queue ID. Omit to list every queue (summary only, no members).
    pub queue_id: Option<String>,
    /// Include full spec descriptions in queue member listings. Default: false (compact — id, name, status, position, group only).
    pub include_descriptions: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct QueueRemoveSpecParams {
    /// Existing queue ID.
    pub queue_id: String,
    /// Spec ID to remove from the queue.
    pub spec_id: String,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct GraphRemoveSpecParams {
    /// Existing graph ID.
    pub graph_id: String,
    /// Spec ID to unbind from the graph.
    pub spec_id: String,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct QueueReorderParams {
    /// Existing queue ID.
    pub queue_id: String,
    /// Full list of spec IDs currently in the queue, in the desired final
    /// order. Must be a total permutation of the queue's current members —
    /// every spec id exactly once.
    pub spec_ids: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct QueueSetGroupParams {
    /// Existing queue ID.
    pub queue_id: String,
    /// Existing queue member's spec ID.
    pub spec_id: String,
    /// Context group to assign. Omit or pass `null` to clear (ungroup) the
    /// member.
    #[serde(default)]
    pub group: Option<String>,
}

/// Model-invoked handoff ("relevo"): one structured record saved and
/// delivered through the scheduled-delivery path in a single call.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct HandoffSaveParams {
    /// The handoff goal: what the future session must achieve (max 500 chars).
    pub goal: String,
    /// Current state: session, graph, spec and run ids plus where work stands.
    pub state: String,
    /// Running work plus where it reports back.
    pub running_work: String,
    /// Address the future session reports back to.
    pub report_back: String,
    /// Rules the future session must follow.
    pub rules: String,
    /// The next steps, in order: one to five.
    pub steps: Vec<String>,
    /// ISO 8601 absolute time to deliver at. Mutually exclusive with `in_seconds`.
    pub at: Option<String>,
    /// Relative delay in whole seconds. Mutually exclusive with `at`.
    pub in_seconds: Option<i64>,
    /// Target interactive session id. Omit to deliver to the owning session.
    pub target_session_id: Option<String>,
    /// Target interactive session name. Omit to deliver to the owning session.
    pub target_session_name: Option<String>,
    /// When true, every interactive graph hook that names the calling session
    /// by name is retargeted to the receiving session's name in the same call.
    /// Omit or false to transfer nothing.
    #[serde(default)]
    pub transfer_graph_hooks: Option<bool>,
}

/// Filters for `handoff_list`. Both are optional and combine with AND.
#[derive(Debug, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct HandoffListParams {
    /// Only handoffs addressed to this receiver session id.
    #[serde(default)]
    pub receiver_session_id: Option<String>,
    /// Only handoffs with this status: `pending` or `received`.
    #[serde(default)]
    pub status: Option<String>,
}

/// Addresses one handoff by id (`handoff_get`, `handoff_mark_received`).
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct HandoffIdParams {
    /// Handoff id, as returned by `handoff_save`.
    pub id: String,
}
