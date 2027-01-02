---
title: MCP Tools
description: All 37 MCP tools exposed by the canopy daemon, by category.
order: 17
---

# MCP Tools

The daemon advertises **37 MCP tools** over Streamable HTTP (port 7755) and
stdio. Connect any MCP-capable AI CLI with `canopy mcp`. Canopy is also
listed in the official MCP Registry (`registry.modelcontextprotocol.io`) as
`io.github.UniverLab/canopy` with `.mcpb` release bundles that launch
`canopy bridge` over stdio (see
[Installation: MCP registry](installation.md#mcp-registry)).

Every HTTP request under `/mcp` must present the daemon token as an
`Authorization: Bearer <token>` header, where the token is the content of
`~/.canopy/daemon.token` (created at daemon start, mode 0600). Requests
with no header, a wrong token or a malformed header get `401` with
`WWW-Authenticate: Bearer realm="canopy"` and the body
`{"error":"missing or invalid daemon token"}` — the body is never read
before authentication. `canopy bridge`, the TUI and the `canopy graph` /
`canopy spec` CLI paths send the header automatically; external MCP
clients configured over HTTP must add it themselves. Existing harness MCP
configs that still use the old unauthenticated URL form are rewritten to
the stdio `canopy bridge` form by `canopy setup` and `canopy mcp`, with a
`<config>.canopy-bak` backup holding the pre-rewrite bytes, refreshed on
every rewrite so only the latest backup is kept. If a harness cannot carry the
adapted bridge entry without dropping required data or lacks a valid required
transport value, migration skips that harness without writing a backup and
reports the field name.

Cross-harness MCP sync normalizes each server read from a harness to a neutral
shape (undoing `fields_mapping`, stripping `required_fields`,
`required_field_defaults` keys, `server_extras`, and `type`/`transport`
bookkeeping keys, splitting merged `command` arrays, and keeping extra fields
only when every target allows them); adding a server strips `type`/`transport`
bookkeeping keys. Sync, add, setup, and legacy `canopy` migration share the same
checked adapter: `required_field_defaults` overrides matching against
`required_fields` (and skips rather than falling back to `required_fields` when
the server's transport kind has no configured default); without defaults, canopy
matches semantically by transport kind and skips if no valid value exists; and
any target that would drop a non-empty `url`, `command`, `args`, `headers`, or
`env` or leave neither `command` nor `url` is skipped rather than written
(never printing header or env values). Editing JSON files that contain `//` or
`/* */` comments outside strings (such as `opencode.jsonc`) splices only the
touched entry so comments, key order, and untouched keys survive, leaving
uneditable JSONC or unparsable JSON files untouched with an error. See
[CLI Reference](cli-reference.md) for the summary counts, skip messages, and
table rules.

HTTP sessions are bounded: a session with no request for 30 minutes is closed,
and at most 64 live sessions are kept — when a 65th client initializes, the
least recently used session is closed and the daemon logs one
`mcp session evicted: cap (live=64)` INFO line. A request on an expired or
evicted session gets the session-not-found `404`; `canopy bridge` replays its
captured `initialize` on that 404, so it reconnects on its own.

Writes wait up to 5 seconds for a concurrent writer. If the database is still
busy after that, the call fails with `<tool>: database busy after 5 s — nothing
was written, retry`. Nothing changed, so retry the same call.

Resource tools (every tool that dispatches on `action` — `spec`, `graph`,
`agent`, …) publish **typed parameters** in their MCP input schema: `action`
is a string enum of the tool's actions, and every parameter any action
accepts is declared with its JSON type and description, so MCP clients build
correctly typed arguments from `tools/list` alone. The root schema's only
`required` is `action` — which parameters a call needs depends on its action
and is listed in the tool description (and in every refusal message). As a
tolerance for clients that stringify arguments, a string that parses to a
declared object, array, integer, number or boolean (e.g. `"5"` for a
`limit`) is coerced back to that type before validation; anything else is
refused with the usual per-field error. A parameter an action does not
declare is ignored when its value is an empty placeholder — `null`, `""`,
`[]` or `{}`; any other undeclared value is refused. In the published
schema, a parameter that only some actions declare also accepts `null`, so
a strict client can send every property on every call.

Graph-node sessions (agent and ensemble nodes launched by the graph engine) get
a fixed node profile of 11 tools in `tools/list` (`CANOPY_MCP_PROFILE=node`), so
every node stays under the 128-tool cap of OpenAI-compatible providers. Calls to
any other tool still work. All other sessions keep the full list.

## Consolidated surface

The tool surface is consolidated: one tool per area, with the operation in `action`. `get_tools` advertises the consolidated surface only: 37 tools. Deprecated aliases are hidden from `tools/list` and are not counted; each one keeps working for one version and answers with its own result followed by a deprecation notice naming the new tool and action.

| Tool | Actions |
| --- | --- |
| `session` | `list`, `open`, `rename`, `set_conversation`, `screen`, `handoff_save` |
| `shelf` | `send`, `list`, `read`, `delete`, `feedback` |
| `graph_control` | includes `enqueue_idea` (a graph node may only use this action of `graph_control`) |
| `help` | docs and experience lanes (`lane`); experience takes an optional `project_hash` |

Deprecated aliases keep working for one version. Each has the same parameters and behaviour as the action it names, and its response carries one extra text block: `DEPRECATED: ... Call <new tool> with action <action> instead.` Aliases are hidden from `tools/list` and are not counted in the surface.

| Deprecated alias | Use instead |
| --- | --- |
| `session_list` | `session` with `action: list` |
| `session_open` | `session` with `action: open` |
| `session_rename` | `session` with `action: rename` |
| `session_set_conversation` | `session` with `action: set_conversation` |
| `session_screen` | `session` with `action: screen` |
| `handoff_save` | `session` with `action: handoff_save` |
| `session_send_file` | `shelf` with `action: send` |
| `session_list_files` | `shelf` with `action: list` |
| `session_read_file` | `shelf` with `action: read` |
| `graph_enqueue_idea` | `graph_control` with `action: enqueue_idea` |
| `advisor_ask` | `help` (experience lane) |

`sandbox` is removed and has no alias.

## Agent management (4)

| Tool | Description |
|---|---|
| `agent` | Read agents, logs, and daemon health. Actions: `list`, `get` (needs `id` — the full stored definition as JSON, including the untruncated prompt), `logs` (`id`, optional `lines`/`since`), `status` — pass `action` plus the params the refusal/table lists |
| `agent_edit` | Create, change, and run agents. Actions: `add` (`id`, `prompt`, `schedule` — a 5-field cron expression), `watch` (`id`, `path`, `events`, `prompt`), `update`, `remove`, `enable`, `disable`, `schedule` (`id`, `at` — a one-shot enable at a future ISO 8601 time), `run` — the old one-operation agent tools, now one tool with an `action` parameter and the same per-action params, except `action` itself, renamed `delivery_action` (`headless` or `send_to_session`); an omitted `cli` resolves to the first available member of the `facet-spec-review` crew, failing loudly when the crew is missing or exhausted |
| `agent_report` | Report execution status for scheduled tasks — the only way to report a run |
| `subagent` | Launch ephemeral subagents and collect their results. Actions: `spawn` (`prompt`, optional `cli`/`workdir`/`model`/`effort`/`mcp_servers`/`timeout_minutes`/`ttl_minutes`/`blocking` — async by default, or `blocking: true` to wait and return the result directly; optional `notify_session`, a live interactive session id or name to notify when a non-blocking subagent ends — omitted from a live session defaults to that session, omitted from anywhere else notifies nobody, and `blocking: true` with `notify_session` is refused), `collect` (`id`) — pass `action` plus the params the refusal/table lists. An async `spawn` response carries `"notify"` (the notified session's name, or `"none"`). The completion notice arrives as a scheduled prompt — `[subagent <id>] status: <finished\|failed\|timed_out> (<elapsed>s)`, the first 2,000 chars of output (stdout on success, else stderr, falling back to stdout when stderr is empty), and `full result: subagent collect <id>` — through the same delivery rules as every other automated message; the full result stays collectable until its TTL. A notify target in another workdir is refused at spawn time naming both workdirs. An omitted `cli` on `spawn` uses the first available member of the `facet-spec-review` crew and fails naming the crew when none is available |

## Harness (1)

| Tool | Description |
|---|---|
| `harness` | Inspect model catalogs, probe platform liveness, refresh the platform registry, and manage the availability roster. Actions: `models` (optional `platform`/`refresh`/`full` — every returned model id copies verbatim into a model field), `probe` (test platform+model liveness before a `graph_control` `run`; reachable means the model answered; an echo of the prompt or a usage/quota error is not reachable, and its error line is reported), `probe_recent` (sweep recently-used platform+model pairs before a run), `refresh_registry` (fetch the platform registry and apply metadata/new-CLI updates to config.toml now, ignoring the 24-hour interval; takes no parameters and returns the report as JSON — `changed` and `kept` per platform, the `added`, `updated` and `deleted` platform names, `pending` executable changes held for human approval via `canopy registry apply`, `up_to_date`, and `source` naming where the registry was read from), `roster_list`, `roster_set`, `roster_clear`, `roster_check` — pass `action` plus the params the refusal/table lists. Probes spend real tokens/quota: call them explicitly, never automatically or on a schedule |

The roster declares which platform/model pairs may run. The engine consults
it at dispatch — an unavailable member is skipped, an unavailable single node
or agent hook blocks the spec — and never infers availability from failures,
exit codes or quota messages. Only the `roster_*` actions (and the CLI, which calls them)
write the table.

The most specific entry that has not expired wins: exact model, then the
longest `*` prefix, then the platform-wide entry; expired entries are
skipped. An `unavailable` entry past its `until` reads as available
(expired) — when every matching entry is expired the most specific one is
reported with `expired: true`, and expiry is evaluated at read time, never
by a timer.

When `harness` `models` is called with `platform`, it runs that platform's
`models_list_cmd` if declared in the registry (accepting both one-id-per-line
and `<id><TAB><label>` listings while skipping status lines that contain
spaces) and falls back to the `models.dev` catalogue if no ids are returned.
If the platform has neither a `models_list_cmd` nor a catalogue provider
mapping, the error names both gaps and suggests omitting `platform` to list
all providers.

## Intelligence (4)

| Tool | Description |
|---|---|
| `intelligence_get_context` | Curated project context for session start (`scope`: `light` or `full`). `light` stays under 12,000 characters: replaces `body` with a 300-char `body_excerpt`, drops `metadata`, caps `knowledge` and `project_knowledge` at 5 nodes, trims `activity` `message` (200 chars) and `payload` (300 chars), adds a `truncated` count when items are dropped, and includes a `hint` to read full nodes with `intelligence_search`; `full` returns complete nodes. `light` returns facts and patterns in a pinned order that stays stable between maintenance runs (new queries do not reorder it), and skips a pinned node that is no longer active. `include_inactive: true` also returns archived and superseded nodes, each with its `lifecycle` and, when superseded, `superseded_by`. Both scopes include a top-level `health_warnings` array when a project in scope is `missing_path` (each entry carries `project_hash`, `path`, `status`, the suggested `remap_candidate` when one exists, and a `project remap` hint); the key is omitted entirely on a healthy registry |
| `intelligence_upsert` | Persist a fact, pattern or session summary |
| `intelligence_search` | Full-text search across nodes. Archived and superseded nodes are hidden unless `include_inactive: true`, which also shows each one's `lifecycle` and, when superseded, `superseded_by` |
| `intelligence_admin` | Prune and link the knowledge graph. Actions: `delete_node` (`node_id`, optional `project_hash`), `delete_relation` (`edge_id`, optional `project_hash`), `walk` (`node_id`, optional `depth`/`compact`/`include_inactive`), `list_projects` (optional `query`/`limit`), `link_projects` (`from_project_hash`, `to_project_hash`, optional `relation`/`weight`), `archive` (`node_id`), `supersede` (`node_id`, `replacement_id`), `restore` (`node_id`), `maintenance_proposals` (`project_hash`) — lists the project's proposed maintenance runs with their operations, node titles and rationale, `maintenance_confirm` (`run_id`) and `maintenance_dismiss` (`run_id`) — confirm applies a proposed run and dismiss drops it; both are operator-only and refused for node sessions — the lifecycle actions remove no rows — pass `action` plus the params the refusal/table lists |
| `advisor_ask` | Deprecated alias of `help` (experience lane); answers the same as that action and adds a deprecation notice. Hidden from `tools/list`. |

The multi-agent sync tools are retired: coordination now goes through
`session` with action `list` (see every live session), `scheduled_prompts` (wake a
session later instead of polling), and `intelligence_upsert` /
`intelligence_search` (persist and find shared findings).

## Graph engine (8)

| Tool | Description |
|---|---|
| `graph` | Read graphs, specs, node runs, events, and metrics. Actions: `list`, `get`, `export`, `validate`, `audit`, `events`, `node_runs`, `node_run`, `metrics`, `ideas` — pass `action` plus the params the refusal/table lists (e.g. `get` needs `graph_id`; `node_run` needs `run_id`). `audit` reports `flagged_nodes`, `commit_rights_nodes`, `commit_rights_ensembles`, `infra_config_overrides`, `unbound_to_crew`/`unbound_to_crew_total` (non-archived agent nodes, ensembles, and agent hooks not bound to a crew), and `cron_without_specs_or_prompt` (cron graphs with no bound specs and no `trigger_prompt`, whose ticks are refused). `get` also accepts `compact` — a summary sized for agent context: counts, hook fields, and one-line node/ensemble/spec listings with no configs or prompts — and `node_id`/`ensemble`, which return the full record of one node (by id or unique id prefix) or ensemble (by id, unique id prefix, or exact name); `compact` cannot be combined with `node_id` or `ensemble`, and the two selectors are mutually exclusive. `get` and `list` also return trigger lifecycle fields `enabled`, `enable_at`, `expires_at`, the derived `log_path` (`~/.canopy/logs/graph-<id>.log`), and derived `last_run_at`/`last_run_ok` for the newest run (any launch source). `get` also reports `sandbox: null` (sandbox mode is removed). `get` and `list` report `pending_approval` — the parked approval (`run_id`, `node_id`, `node_name`, `spec_id`, `prompt`, `artifacts`, `requested_at`) when the graph is `awaiting_approval`, else `null`. `get` and `list` also report `spec_review_mode` (`inherit`|`enabled`|`disabled`) and the resolved `spec_review_effective` ([Per-graph override](graphs-hooks-and-queues.md)). `get` and `list` also report `approval_mode` (`gate`|`queue`, see [Approval mode](graphs-hooks-and-queues.md#approval-mode)) and `parked_items`, the number of items parked at an approval node. `metrics` (optional: `since` default `7d`, `graph_id`, `by` default `graph`) aggregates run counts, pass rate, and durations over `graph_runs` without loading `input`/`output`, returning `{window:{since,until}, by, groups:[{key,runs,passed,failed,interrupted,waiting,error,running,pass_rate,duration_s:{avg,p95,max}}]}. `ideas` (required `graph_id`, optional `status`) lists a spec-less graph's queued ideas in FIFO order — see [Idea queue](graphs-hooks-and-queues.md#idea-queue) |
| `graph_edit` | Create, change, and archive graphs and their specs. Actions: `create`, `update`, `archive`, `restore`, `import`, `install` (with `as`/`replace` for bundled presets owned by another source), `attach_spec`, `detach_spec`, `update_spec` — the old one-operation graph authoring tools, now one tool with an `action` parameter and the same per-action params. `create` accepts `enabled` (default `true`), `enable_at` and `expires_at` (RFC3339). `update` accepts `enabled`, and `enable_at`/`expires_at` as tri-state fields (omit to leave unchanged, `null` to clear, value to set). `create`/`update` also accept `spec_review_mode` (`inherit` default, `enabled`, `disabled` — any other value is refused; `enabled` is refused while no usable reviewer is configured, and switching a graph to an effectively-off mode approves its pending specs). `create`/`update` also accept `approval_mode` (`gate`, the default, or `queue`: an item that reaches an approval node is parked and the graph takes its next item; any other value is refused, see graphs-execution). `attach_spec` and `update_spec` parse a conventional name and enforce the same subject rules as `spec_edit` (empty, multi-line, or repeated-header subjects are refused). When spec review is effectively on for the owning graph, `attach_spec` creates a spec queued for review (it may be unreviewed) and content changes through `update_spec` reset its review state; when the validation queue for your session drains, you receive exactly one message with the verdict and findings (only when at least one drained spec ended `rejected` or `review_error`) |
| `graph_node` | Author graph nodes. Actions: `add` (kind+config, or node document + `config_overrides`), `update`, `delete`, `copy`. Never completes a node or reports a blocker — node sessions keep using `graph_complete_node` / `graph_report_blocker` |
| `graph_edge` | Wire graph nodes. Actions: `add`, `update`, `delete` (params unchanged: `from_node`/`to_node`/`condition`/`route`, `edge_id`, …) |
| `graph_ensemble` | Author multi-member ensembles (parallel, cascade, round_robin, random). Actions: `add`, `update`, `delete`, `copy`; `add`/`update` accept `read_only` (fingerprint the workdir on every member run and fail with `read_only_violation` on changes; refused together with `commit_rights`). Other params: `members`, `min_pass`, `on_pass_to`, … |
| `graph_control` | Run and manage graph execution. Actions: `run` (optional `workdir` override for the run), `pause` (optional `interrupt`, `reason`: `interrupt=true` cancels the run in flight and the graph stays resumable with `continue`; `reason` is an optional note of at most 500 characters, recorded in the activity log and, with `interrupt`, in the interrupted run's summary), `continue` (required `mode`: retry_current_node / skip_next_spec / run_from_node; if the current node is an ensemble member or join, `retry_current_node` restarts the ensemble; optional `workdir` to replace the run's workdir), `approve` (required `graph_id`, optional `comment` — approve a graph parked in `awaiting_approval`: settles the pending approval run pass and resumes along the `pass`/`always` edge), `reject` (required `graph_id`, optional `comment` — reject a graph parked in `awaiting_approval`: settles the pending run fail and resumes along the `fail`/`always` edge, or fails the spec when no fail edge matches), `reset` (allowed on an `awaiting_approval` graph; `run`/`continue`/`pause` refuse one and name the pending approval node; also ends an idea left `running` by an interrupted or paused run, naming it in the reply, so the next run does not resume the stale brief), `preflight`, `schedule_continue` (optional `mode`: retry_current_node / skip_next_spec), `schedule_autorun`, `schedule_run` (required `graph_id`, `at` RFC 3339; optional `idea`, `queue_id`, `workdir`, `on_miss`: `skip`\|`run` default `skip`), `list_scheduled_runs` (optional `graph_id`, `status`), `cancel_scheduled_run` (`id`), `run_scheduled_run` (`id` — manually launch a `missed` or `pending` scheduled run), `enqueue_idea` (required `graph_id`, `idea`; optional `title`, `auto_start` default true — queues a plain-text idea for a spec-less graph: a busy graph stays queued with `started: false` for its live dispatch to drain, an idle one starts draining in the background with `started: true`), `skip_idea` (required `graph_id`, `idea_id` — marks a pending idea skipped), `remove_idea` (required `graph_id`, `idea_id` — deletes a non-running idea row), `cancel_idea` (required `graph_id`, `idea_id`; optional `reason` — interrupts a running idea's run and marks it skipped with the reason, so the queue moves on to the next pending idea), `edit_idea` (required `graph_id`, `idea_id`; optional `idea`/`title` — edits a pending idea's text and/or title before it starts). Manual `run`/`continue` still work for a disabled trigger graph and never append to the per-graph log. The workdir a run is launched with is persisted with the run and every continuation of it keeps using it; `graph` `get`/`list` show it as `run_workdir` when it differs from the stored workdir. A bound-spec run (no `queue_id`) refuses if a pending bound spec is not review-approved |
| `graph_complete_node` | Complete an active graph node. `run_id`/`node_id` may be omitted inside a node run — they resolve from the `CANOPY_NODE_RUN_ID`/`CANOPY_NODE_ID` environment the engine sets on every agent process; a supplied id with the right 8-char prefix but a wrong tail is corrected to the environment's run (the reply says `Corrected ...`), while any other unknown id fails naming the env run id |
| `graph_report_blocker` | Report a blocker for an active graph node (same optional-ids resolution and prefix correction as `graph_complete_node`) |
| `approval` | The operator's global approval queue. Actions: `list` (optional `graph_id` — an id, an unambiguous id prefix or an exact graph name; `status` `pending` (default), `approved` or `rejected`; `limit` default 50, at most 200; oldest first, each item with a 200-character `summary`), `get` (required `approval_id`; full `prompt` and `artifacts`), `approve` / `reject` (required `approval_id`, optional `comment` — settle one approval by its id and resume its graph, as `graph_control` `approve`/`reject` do). Operator-only: a node-bound request is refused for every action. See [graph execution](graphs-execution.md#approval-queue). |
| `graph_enqueue_idea` | Deprecated alias of `graph_control` with `action: enqueue_idea`; answers the same as that action and adds a deprecation notice. Hidden from `tools/list`. |

A `graph_control` `pause` with `interrupt=true` is how an operator cancels the run in flight: the running node is stopped, the graph stays resumable with `continue`, and the optional `reason` is recorded (`operator requested interrupt: <reason>`). It also settles at once a run of the graph that is waiting for a retry or parked for an approval: the run is recorded `interrupted`, and a parked approval is closed without a decision (see [graph operations](graphs-operations.md)). A plain `pause` keeps its behaviour and does not close a parked approval.

A `graph_control` `pause` while a node runs records a pending pause instead
of pausing at once: `graph` `get`/`list` keep reporting status `running`
with `pause_pending: true` and the waited-for node names in
`pause_waiting_for`, a second `pause` is a no-op answering `pause already
pending`, and `continue`/`run` cancel it — see
[Pending pauses](graphs-operations.md#pending-pauses).

## Crews (1)

| Tool | Description |
|---|---|
| `crew` | Manage crews and read every graph's harness/model assignments. Actions: `list` (every crew with version, effective members with `from`, own members, includes and binding counts), `get` (one crew and every binding of it), `create` (from an ordered member list, seeded from an ensemble's members, or composed from other crews — pass exactly one of `members`, `from_ensemble` or `includes` alone, or `members` plus `includes`; each member passes exactly one of `platform` or `model_ref`, and `get`/`list` show `model_ref` on tracking members and `from` on every effective member), `update` (replace the member list, the include list, the description, and/or rename — an empty `includes` list clears it; bound ensembles pick it up at their next dispatch — the reply's `sync` array names each bound ensemble, a `running`/`pausing` graph's as `DeferredRunningGraph`, "applies at next dispatch"), `delete` (refused while any ensemble, node or hook still binds it, or another crew includes it), `resolve` (one consumer's effective crew — `consumer` is `spec_review`, `help`, `gardener` or `gardener_review`; `spec_review` and `gardener` show the base plus that consumer's override, every value labelled `base`, `override` or `default`; every consumer then ends with an `internal_model:` block giving `harness`, `model`, `crew`, `mode`, `min_pass`, `timeout_secs` and `enabled`, each with its source), `model_set` (create or replace a named `platform`/`model` entry; rewrites every tracking member and bumps each touched crew and its includers once — the reply's `crews_updated` names them and `sync` follows the same `DeferredRunningGraph` rule as `update`), `model_list` (every entry with the crews referencing it), `model_delete` (refused while any crew references it, naming every crew), `assignments` (every graph's harness/model assignments with platform, model, timeout, crew, `crew_version_current`/`crew_pending` — the latter marks an ensemble member applying a newer crew version at its next dispatch — and availability; `unbound: true` returns only agent nodes, ensemble members and hooks carrying a literal platform/model instead of a crew; `group_by: "pair"` summarises per platform/model pair — no prompt text is returned) — pass `action` plus the params the refusal/table lists |

## Configuration (1)

| Tool | Description |
|---|---|
| `config` | Read and change canopy settings. Actions: `get` (one setting by its dotted key, e.g. `clean.retention_days`), `list` (every setting with group, kind, default, effective value, source, apply mode and status; optional `group` filter), `set` (validated against the setting's type and range first — nothing is written on refusal; returns the new effective value and what the user must do: `applied`, `applies on next run`, `restart the daemon`, or `restart the TUI`), `reset` (one setting back to its registry default) — pass `action` plus the params the refusal/table lists. The built-in adversarial spec review is configured here through `spec_review.enabled` (default `true`), `spec_review.crew`, `spec_review.platform`, `spec_review.model`, `spec_review.max_parallel` and `spec_review.timeout_seconds` (30-1800, default 300), plus the shared `[internal_model]` target (`internal_model.default.harness/model/crew/timeout_secs/mode/min_pass`, with per-capability `[internal_model.overrides.<capability>]` partial overrides for `spec_review`, `help`, `gardener` and `gardener_review`; the old names `adversarial_reviewer` and `intelligence_pruner` still work as aliases). Each capability's own keys `internal_model.<capability>.harness/model/crew/mode/min_pass/timeout_secs/enabled` are stored under `[internal_model.overrides.<capability>]`, and `config list` and `config get` show each value's source: `exception`, `default`, `legacy:<key>` or `builtin`, plus per-consumer crew overrides (`spec_review.crew_override.*`, `gardener.crew_override.*` — model swap, added members, timeout tweaks without copying the crew; `crew resolve` shows the effective result); `gardener.enabled = false` keeps the automatic maintenance pass off while `maintenance.enabled` is not written in `config.toml`; the retired `gardener.*` keys are still accepted; the review runs only while a reviewer (`crew` or `platform`) is configured, and enabling it is refused while neither is set, the crew is missing, the platform is not in the platform registry, or its platform/model pair is unavailable in the roster ([Settings reference](cli-reference.md#settings-reference)) |

Every authoring tool that stores prompt text — `graph_node` `add`,
`graph_node` `update`, `graph_ensemble` `add`, `graph_ensemble` `update`,
`graph_edit` `import` — refuses a template whose `{{…}}` placeholder nothing can
bind, naming the node or ensemble, the placeholder and the forms accepted;
`{{output:<name>}}` must name a node in the same graph, never an ensemble
(use its quorum node), and a literal marker must be escaped as `\{{...}}`.
`graph_control` `preflight` reports templates written before this validation as
`graph_warnings`.

See [Graphs](graphs.md).

<!-- RETIRED-VOCAB-BEGIN: 2.x alias history — this subsection names the retired term on purpose. -->

### Deprecated names (2.x)

Kept callable for the whole 3.x line, but excluded from tool listings
(`tools/list`) so nothing new adopts them — call the 3.x name instead. Not
counted in the 37 tools above.

| Deprecated name | Renamed to (3.0.0) |
|---|---|
| `loop_complete_node` | `graph_complete_node` |
| `loop_report_blocker` | `graph_report_blocker` |

A successful call through either carries an extra `deprecated`
field naming the rename. No other `loop_*` tool has a 3.x alias — every
other 2.x `loop_*` MCP tool name and the `canopy loop` CLI subcommand
(now `canopy graph`) are gone for good; `graph_control` `preflight` and `canopy
doctor` both warn if a stored prompt or hook still mentions one.

<!-- RETIRED-VOCAB-END -->

### Hook placeholders and shell safety

Command hooks substitute event-bound `{{...}}` markers as POSIX shell-quoted
single-quoted literals: each value is wrapped in `'...'`, with internal `'`
escaped as `'\''`. This keeps values containing shell syntax in one safe word;
`'{{spec_name}}'` and `{{spec_name}}` both remain valid. The same values are
available as `CANOPY_HOOK_LOOP_NAME` (alias `CANOPY_HOOK_GRAPH_NAME`),
`CANOPY_HOOK_WORKDIR`, `CANOPY_HOOK_SPEC_NAME`, `CANOPY_HOOK_SPEC_ID`,
`CANOPY_HOOK_COMPLETED_SPECS`, `CANOPY_HOOK_NODE`, `CANOPY_HOOK_BLOCKER`, and
`CANOPY_HOOK_EVENT` environment variables, so hooks can use
`"$CANOPY_HOOK_SPEC_NAME"` without interpolation.
Agent, interactive, and graph-idea hooks substitute the same markers without
shell quoting. A known marker with no value for the event renders `(none)` in
all hook modes. Unknown marker names are rejected during `graph_edit` `update`, so a
hook never fires with a marker left literal.

An interactive hook targets a session by `target_session_id`, by
`target_session_name`, or by both when they resolve to the same session (a
`target_session_id` holding no live UUID falls back to a name lookup) — see [Graphs](graphs-hooks-and-queues.md#event-keyed-hooks)
for how name resolution and its failure modes work. `session` with action
`list` remains the way to see both the names and ids of every live session a hook can
target.

## Named mutexes

A node (agent, check, gate) or ensemble declares the shared resources it
needs with `mutex: ["cpu"]`; the engine grants each resource to one node run
at a time across all graphs of the daemon, and the others wait in a visible
FIFO queue without burning their timeout. Each name must match
`^[a-z][a-z0-9-]{0,31}$`. The lease is held per node run (per member run for
an ensemble) and released when the run ends for any reason. Inspect the live
leases and FIFO waiters with `canopy mutex list [--json]`.

## Spec backlog (2)

Every tool that takes a `spec_id` also accepts the spec's code (e.g. `FIX-7`),
resolved within the caller's or the graph's workdir.

| Tool | Description |
|---|---|
| `spec` | Read specs, sections, and notes. Actions: `list` (filterable by workdir, status, and `spec_type`, with limit/offset pagination; each spec carries its `intent`, `review_state`, and `review_findings`), `get` (one spec with its full description, `intent`, `review_state`, and `review_findings`), `section` (one canonical section from a spec body), `notes` (every note of a spec, newest first, with owner, author model, `updated_at` and body) — pass `action` plus the params the refusal/table lists |
| `spec_edit` | Create, change, and transition specs. Actions: `create` (a standalone spec — supports `spec_type`/`spec_scope` for automatic code generation and deterministic commit messages; a conventional name such as `fix(tui): open F1` sets the type and scope and stores the subject alone, while an untyped create still succeeds but returns a `warning`; a create without a `workdir` adds a `warning_workdir` line because its code was drawn from the empty-workdir counter), `update` (a conventional name is parsed exactly like `create`: explicit `spec_type`/`spec_scope` win, the stored name is the subject alone, and a type change never re-codes a spec that already has a code; setting or changing `workdir` on an unbound spec with no run re-codes it from the new workdir's counter, while a graph-bound or already-run spec keeps its code), `delete` (refused while bound to a graph), `set_status` (admin transition: complete, skip, or reopen), `approve_review` (operator override: approve a spec whose review is open, rejected or errored, with a mandatory `reason` recorded as the finding `approved by operator: <reason>`; the spec is enqueued into its pending `queue_id` like a normal approval — refused for node sessions), `note_write` (`run_id` + `body`, or `spec_id` + `body` for the `operator` note — `spec_id` is for the operator only: a caller bound to an active node run is refused and told to write its own note with `run_id`; body ≤ 2 500 chars). The stored subject is refused when it is empty, contains a line break, or still begins with a Conventional Commits header (the repeated `fix(tui): fix(tui): ...` prefix), naming the corrected subject — the same shared rule as `graph_edit` `attach_spec`/`update_spec`. `create` and `update` accept a short `intent` (≤ 500 chars) describing what the spec must achieve: required while spec review is effectively on (the global `spec_review.enabled` switch for standalone specs, the owning graph's resolved `spec_review_mode` for bound ones), optional otherwise. When spec review is effectively on, `create` queues the spec for review and content changes through `update` reset its review state; `review_state` and `review_findings` are read-only. `create` also accepts an optional `queue_id`: the spec is appended to that queue once its review turns `approved` (never on `rejected` or `review_error`), or immediately while review is inactive. The built-in reviewer is a universal gate and returns an `approved` or `rejected` verdict with findings, without assigning a tier. When the validation queue for your session drains, you receive exactly one message carrying the verdict and findings — but only if at least one drained spec ended `rejected` or `review_error`; an all-`approved` batch stays silent (specs with no recorded session produce no message) |

Spec bodies use the tagged `<spec>` format with all seven canonical section
tags — `<objective>`, `<functional_requirements>`,
`<non_functional_requirements>`, `<constraints>`, `<guidelines>`, `<in_scope>`,
`<out_of_scope>` — with markdown inside each section. Writes that do not parse
are rejected naming the offending tag; legacy heading-format bodies remain
readable.

## Spec queues (1)

| Tool | Description |
|---|---|
| `queue` | Author ordered spec queues. Actions: `create`, `list` (a queue's members, or all queues), `add_spec` (a grouped add lands after the group's last pending member, and is refused if the spec is not review-approved), `remove_spec`, `reorder` (full replacement of the order), `set_group` — pass `action` plus the params the refusal/table lists |

## Node documents (1)

| Tool | Description |
|---|---|
| `node` | Manage shareable node documents. Actions: `list` (installed documents and the builtins embedded in the binary, marking each `installed` or `builtin` with the catalogue entry that installed it), `get` (one document with its kind, source, and full config), `install` (a node document from the catalogue by `ref` — a bare `<slug>` is the official UniverLab entry, `<owner>/<repo>/<slug>` a community one, each with an optional `@<ref>` — with its bundled preset; `as?`, `replace?`, `overwrite_presets?`, `accept?`. A name already installed from another source is refused: pass `as` to install under another local name, or `replace: true` to overwrite. Without `accept: true` it writes nothing and returns `{needs_review: true, review}` (commands, prompts, attention marks) for the agent to show its user first; with `accept: true` it installs and echoes the review), `remove` (an installed document; a builtin with no override is refused) — pass `action` plus the params the refusal/table lists ([Nodes](graphs-nodes.md#nodes)) |

Node documents replaced the retired blueprint tools outright: `graph_node`
and `graph_ensemble` `add` take `node`, `kind` + `config`, or — for
ensembles — a crew.

## Catalogue (1)

| Tool | Description |
|---|---|
| `catalogue` | Search the community graphs catalogue before building your own. Actions: `search` (`q`, optional `sort`/`page`/`limit` — free-text search over community graphs and nodes; `sort` is `top` (default) or `new`, `page` starts at 1, `limit` (default 10, max 50) truncates the returned page client-side and deeper access uses `page`; returns `items` with `q`/`sort`/`page`/`total`/`truncated`, each item carrying kind, slug, `repo` (owner/repo), `official`, stars and description — the install ref is the bare slug when official, else `repo/slug` — plus the model verdict when the catalogue exposes it) — pass `action` plus the params the refusal/table lists |

## Calendar (1)

| Tool | Description |
|---|---|
| `calendar` | Manage personal calendar events and per-project roadmap milestones. Actions: `list_events` (optional `from`, `to`, `include_dismissed` default `false`), `create_event` (`title`, `at`, optional `notes`, `recurrence` `none` (default)/`daily`/`weekly`/`monthly`, `lead_minutes` >= 0 default `10`), `update_event` (`id`, optional `title`, `notes`, `at`, `recurrence`, `lead_minutes`, `snoozed_until`, `dismissed_at`), `delete_event` (`id`), `list_milestones` (optional `project_path`, `status` `planned`/`active`/`done`), `create_milestone` (`project_path`, `title`, optional `notes`, `due_at`, `status` default `planned`), `update_milestone` (`id`, optional `title`, `notes`, `due_at`, `status`), `delete_milestone` (`id`), `export_ics` (optional `include_milestones` default `false`) — timestamps are RFC 3339; pass `action` plus the params the refusal/table lists |

## Project (1)

| Tool | Description |
|---|---|
| `project` | Manage the project registry. This is the only supported way for external clients to list, register and unregister projects: never read or write the database file (`~/.canopy/canopy.db`) directly. Actions: `list` (optional `include_stale` default `true` — list every registered project, ordered by name then hash), `register` (`path` — explicitly register a directory, no marker file needed), `remap` (`project_hash`, `new_path`, optional `dry_run`/`force` — remap a moved/renamed workdir instead of orphaning history), `search` (`query` — search by name/description), `unregister` (`project_hash` or `path`, exactly one — remove a project from the registry), `update` (`project_hash`, optional `description`/`tags`), `check_health` (no params — re-check every project against the disk; missing ones gain a remap candidate when exactly one is found, returns `checked`, `newly_changed` and `missing`) — pass `action` plus the params the refusal/table lists |

## RAG (1)

| Tool | Description |
|---|---|
| `rag` | Search indexed personal content and maintain the vector store. Actions: `search` (`query`, optional `agent_id`/`limit` — semantic search, rate-limited), `compact` (merge fragments and prune old versions now) — pass `action` plus the params the refusal/table lists |

## Protocol (2)

| Tool | Description |
|---|---|
| `get_tools` | Scope-sensitive action protocols with recommended tool sets; the `session_start` scope also returns the caller's own session id. Protocol and schema discovery only: for how Canopy works or judgment questions, use `help` |
| `help` | Read-only. `question` (required), optional `topic` hint and `lane` (`docs` or `experience`; omit to route automatically). The docs lane answers how Canopy works (tools, CLI, configuration, concepts) with excerpts from the embedded documentation and their sources, with no model involved unless the `help` role is configured, which then writes a short answer from those excerpts (falling back to the excerpts on any failure); a Spanish question first gets English search words from one call to that role, falling back to the built-in Spanish vocabulary on any failure. When no passage matches the question the lane answers that the documentation does not cover it and returns no excerpts. The experience lane answers judgment, trade-off and lab-experience questions from Intelligence (formerly `advisor_ask`, now `help` with `lane: experience`): for each cited node it returns the passage of at most 600 characters that matches the question best, with the citations, a node counting only when its title and body share at least half of the question's meaning words and at least two of them (stop words removed, endings folded), ranked by BM25 with the title weighing more. When no node or gardener proposal answers the question, the answer comes from the docs lane instead: `lane` is `docs`, `excerpts` and `sources` hold the passages found, and a `note` says that Intelligence has nothing on the question (in English or Spanish, following the question). The answer has no `system` field. Never operates anything: a question that orders an operation (writing specs, running graphs, touching repos — including polite forms like "can you run the graph?") is refused, in the question's own language. An answer may end with a `suggestion` field: one tip about the Remote or dictation, chosen from local settings, which the answer text ends with too (or the field alone when the answer is empty or null) |

## Interactive sessions (1)

| Tool | Description |
|---|---|
| `session` | Work with interactive agent sessions and handoffs. Actions: `list`, `open`, `rename`, `set_conversation`, `screen`, `handoff_save` — pass `action` plus the parameters listed for that action in the tool schema. Action `list` marks a session whose first prompt has waited more than fifteen seconds behind a startup question on screen with `| pending first prompt: startup question on screen`. Action `open` delivers its `prompt` once the harness has drawn its screen and no startup question such as a folder-trust prompt is showing, and then either its output has been quiet for two seconds or fifteen seconds have passed since the session started, so an animated start screen never blocks it. Replaces the `session_*` tools below and `handoff_save`, which stay as deprecated aliases for one version |
| `session_list` | Deprecated alias of `session` with `action: list`; answers the same as that action and adds a deprecation notice. Hidden from `tools/list`. |
| `session_open` | Deprecated alias of `session` with `action: open`; answers the same as that action and adds a deprecation notice. Hidden from `tools/list`. |
| `session_rename` | Deprecated alias of `session` with `action: rename`; answers the same as that action and adds a deprecation notice. Hidden from `tools/list`. |
| `session_set_conversation` | Deprecated alias of `session` with `action: set_conversation`; answers the same as that action and adds a deprecation notice. Hidden from `tools/list`. |
| `session_screen` | Deprecated alias of `session` with `action: screen`; answers the same as that action and adds a deprecation notice. Hidden from `tools/list`. |

## Open a session from an agent with a first prompt

An agent opens a new interactive session with the `session` tool and action `open`. The session appears in the TUI like one a person opened. Its arguments are:

- `cli`: the harness to run, by name.
- `workdir`: the working folder, as an absolute path or a path starting with `~`.
- `prompt` (optional): the first task. Canopy sends it to the session as its first prompt.
- `name`, `model`, `yolo` and `conversation_id` (optional): the session's name, the model, the harness's yolo flag, and a harness conversation to resume instead of starting fresh.

The answer carries `prompt_status`, which says when the first prompt goes out:

- `delivered`: the prompt was sent at once.
- `pending`: the prompt is held until the harness has drawn its screen with no startup question on it (such as a folder-trust prompt) and its output has been quiet for two seconds, or fifteen seconds have passed since the session started. Canopy sends it then.

To message the session later, use a scheduled prompt.

## Scheduled prompts (1)

| Tool | Description |
|---|---|
| `scheduled_prompts` | Schedule a prompt for future delivery to a session (own session by default), and list and cancel pending scheduled sends. Actions: `create` (`prompt`, exactly one of `at`/`in_seconds`, optional `target_session_id` or `target_session_name`, optional `raw`; `target_session_id` may also carry a live session name when no live session has that UUID; if both are given they must resolve to the same session; when `raw: true`, the prompt is delivered exact-as-typed with no paste envelope and never merged with other sends so slash commands run, single-line only — e.g. `{"action":"create","prompt":"/compact","raw":true,"in_seconds":5}`), `list` (a session's pending sends, soonest first; optional `session_id`; a held send shows `| held:<Ns>` for how long it has waited; a pending first prompt held by a startup question on screen for more than fifteen seconds shows `| reason: startup question on screen`), `cancel` (`id`) — pass `action` plus the params the refusal/table lists. `create` also accepts a live terminal session as the target (by id or name): the text is delivered as a command line the shell runs as if typed, and delivery to a terminal is always raw whatever `raw` says — no paste envelope, never grouped with other sends — with the same typing hold as agent sessions. Name resolution is deterministic: an ambiguous name is refused listing `name (id)` matches sorted by id (a name held by both an agent session and a terminal lists every id), an unknown name is refused listing live session names sorted alphabetically (or `none`). |

## Handoff (3)

| Tool | Description |
|---|---|
| `handoff_save` | Deprecated alias of `session` with `action: handoff_save`; answers the same as that action and adds a deprecation notice. Hidden from `tools/list`. |
| `handoff_list` | List handoff records, newest first. Optional `receiver_session_id` and `status` (`pending` or `received`) filters combine. Read-only. |
| `handoff_get` | Read one handoff record in full by `id`: goal, state, running work, report-back address, rules, numbered next steps, status, and who received it and when. Read-only. |
| `handoff_mark_received` | Mark one handoff received with one call. Records when and by which session (the calling session). Repeating the call on a received handoff changes nothing and reports the original acknowledgement. |

## Session shelf (1)

| Tool | Description |
|---|---|
| `shelf` | Session file tray. Actions: `send`, `list`, `read`, `delete`, `feedback` — pass `action` plus the parameters listed for that action in the tool schema. `list` includes each file's `seen`, `seen_at`, `comment_count`, and `decision`. A file whose bytes no longer match its recorded size lists with `damaged: true` (and carries no `path` on owner remote/protocol frames), and `read` refuses it with a `damaged` error reporting the expected and found sizes (it can still be deleted). `delete` removes one file of your own session's shelf for good; an unknown file id, or one that belongs to another session, is refused; `feedback` (all optional: `file_id`, `session_id`, `new_only`) reads the owner's review of sent files when the owner asks — each file with `seen_at`, the decision and the comments, every one with its time and origin and `by: owner`. A decision covers that exact file, identified by its `sha256`, and nothing else: a file replaced by a new version starts with no decision. `new_only` returns only what the calling session has not read yet. Comments and decisions also reach the sending session as one batched message 2 minutes after the latest one (each new one restarts the wait) unless `shelf.feedback_notice` is off; what the sending session reads with `feedback` is taken out of that pending message, and a message left empty is not sent. No MCP tool, no CLI command inside a Canopy session and no graph node can create or change a seen mark, a comment or a decision — only the owner's surfaces write them. To delete shelf files when the owner asks, run `canopy shelf delete <file-id>...` or `canopy shelf delete --all <session> --yes` in a terminal (`--all` needs `--yes` outside a terminal). Replaces the `session_*_file` and `session_list_files` tools below, which stay as deprecated aliases for one version |
| `session_send_file` | Deprecated alias of `shelf` with `action: send`; answers the same as that action and adds a deprecation notice. Hidden from `tools/list`. |
| `session_list_files` | Deprecated alias of `shelf` with `action: list`; answers the same as that action and adds a deprecation notice. Hidden from `tools/list`. |
| `session_read_file` | Deprecated alias of `shelf` with `action: read`; answers the same as that action and adds a deprecation notice. Hidden from `tools/list`. |

## Remote control (1)

| Tool | Description |
|---|---|
| `remote` | Remote control of this hub from the browser. Actions: `status` (sign-in state, whether remote is enabled, the relay URL, the relay phase — `connected`, `connecting`, `token rejected: sign in again`, `relay rejected: see remote status`, `off` — the live device ids and every paired device with its paired-at and last-seen times and live flag), `disconnect` (`device_id`: close the paired device's live peer at once, keeping the pairing so it may reconnect), `trust_remove` (`login`: forget a GitHub profile and close its live guest peers at once; returns `{ "removed": "<login>", "closed": <n> }` where `n` is the number of guest peers closed), `notify` (`title`: 1 to 80 characters, `body`: 1 to 200, `kind`: `needs_you`, `review_ready` or `finished`; plain text, control characters become spaces. Use it only for something the owner must know outside the session: a decision only they can take, a review that is ready, or a long job that finished. Never for routine progress. The caller is the session that makes the call; graph nodes are refused, since graphs already notify the owner. At most 6 calls per session in any 10 minutes. The message is kept in the notification centre and pushed to each paired device that has the `agent_message` switch on; returns `{ "sent": true, "devices": <n> }`, where `n` may be 0). Pairing a device, trusting a guest, revoking a device and switching remote on are not agent actions: use the CLI or the TUI |
