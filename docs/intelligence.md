---
title: Intelligence
description: The project-scoped knowledge graph, advisor and workspace activity.
order: 6
---

# Intelligence

## Intelligence — the knowledge graph

Canopy persists what agents learn, scoped to projects.

- **Project scoping** — knowledge is keyed by `project_hash` (SHA-256 of
  the canonical workdir path, truncated to 8 hex chars), auto-detected
  from the session workdir. Sandbox mode is removed, so sessions always
  run in the project workdir itself and there is no worktree mapping.
  Agents never set it manually.
- **Node kinds** — facts, patterns and session summaries.
- **Writes** — `intelligence_upsert` is all-or-nothing. A relation whose
  target cannot be resolved fails the whole call and leaves no half-written
  node behind. A relation target may be a short id prefix, which is resolved
  to the full id before anything is written.
- **Full-text search** — `intelligence_search` queries nodes by text and
  optional kind filter across all projects.
- **Advisor** — `help` (experience lane) is the A2A counsel channel: another agent
  asks for judgment and gets actionable counsel with `[title:id]`
  citations, including confirmed legacy gardener proposals when they
  apply. Read-only (never writes specs, runs graphs, or touches repos);
  requests to operate are refused, and when Intelligence has nothing on
  the question the docs lane answers instead, with a `note` saying the
  passages come from the documentation. Static help and the advisor
  coexist: quick lookups stay on search, judgment calls go to the
  advisor.
- **Graph walk** — `intelligence_admin` `walk` traverses from any node up
  to a configurable depth, returning connected facts, patterns and
  cross-references.
- **Lifecycle** — every node is `active`, `archived` or `superseded`.
  Nothing is deleted by these states: an archived or superseded node stays
  in the store. Reads hide the inactive ones by default: `intelligence_search`,
  `intelligence_get_context`, `intelligence_admin` `walk` and the project
  knowledge lists. Pass `include_inactive: true` to see them. An included
  inactive node carries its `lifecycle` and, when superseded, `superseded_by`
  (the id of its replacement). `intelligence_admin` actions: `archive`
  (`node_id`), `supersede` (`node_id`, `replacement_id`: the replacement must
  be in the same project, and a supersede that would close a replacement
  cycle or name the node itself is refused) and `restore` (`node_id`, back
  to `active`). Restoring keeps the earlier `superseded_by` history. Status
  (`noted`, `verified`, and so on) is separate from lifecycle.
- **Project relationships** — `intelligence_admin` `link_projects` links projects
  with typed relations (`depends_on`, `complements`, `extends`, `publishes`;
  `relates_to` accepted as legacy; `contains` is derived from registry paths
  and cannot be hand-linked). Scoped reads traverse outbound edges (each hit
  marked with `via_project` + `via_relation`, `contains` hops read as
  `inherited:contains`), and full context warns about inbound `depends_on`
  dependents via `dependency_impact`.
- **Context retrieval** — `intelligence_get_context` auto-detects the
  project and returns a curated mix of session knowledge, project facts
  and related-project summaries (`scope`: `light` or `full`). In `light`
  scope, output stays under 12,000 characters: nodes return a 300-char
  `body_excerpt` (with `metadata` omitted and `title` capped at 120 chars),
  `knowledge` and `project_knowledge` are capped at 5 nodes, `activity`
  trims `message` (200 chars) and `payload` (300 chars), any
  dropped items are counted in `truncated`, and `hint` points to
  `intelligence_search` for full node bodies; `full` returns complete nodes.
  In `light` scope, facts and patterns come in a pinned order that stays the same
  between maintenance runs (see [Intelligence maintenance](cli-reference.md#intelligence-maintenance)).

## Gardener — retired

The gardener's own pipeline is retired: its second pass over identical
titles, its proposals and its `confirm` are gone. Intelligence maintenance
(below) is the one pipeline that proposes and applies on confirmation.

- `canopy gardener run` runs the maintenance pass now for every project
  that has active nodes, whatever the trigger and the settings.
- `canopy gardener confirm <id>` exits with an error. Use
  `canopy intelligence proposals --project <hash>` to list the maintenance
  proposals and `canopy intelligence confirm <run_id>` to apply one.
  Confirmed legacy gardener proposals stay readable by the advisor.

The automatic pass follows `maintenance.enabled`. Once that key is written
in `config.toml` it decides alone and `gardener.enabled` is ignored. While
it is not written, `gardener.enabled = false` keeps the automatic pass off,
so an upgrade does not switch it on. The retired `gardener.*` keys are still
accepted; `threshold` and `interval_days` no longer do anything. See the
[Gardener](cli-reference.md#gardener) section and the Settings reference.

## Maintenance — plan, review, dry-run, apply

Maintenance compacts session summaries, supersedes, archives and relates
nodes in four steps: a planner proposes, an adversarial reviewer must approve
the whole batch, a dry-run checks every referenced node, then the approved batch
becomes a **proposal**. Nothing is applied without a confirmation: an operator lists
the proposals of a project, then confirms one to apply it or dismisses it. A
confirmation dry-runs the stored plan against the current graph again and refuses,
recording the run as `rejected_dry_run`, when a node the plan names was archived,
superseded or edited after the review. Proposals are a per-project list of their own;
they are not graph approvals and do not use the approval queue. The reviewer sees the plan's operations in order, and
under each one the nodes that operation names with their bodies (a compaction also
shows its proposed replacement). A named id the project does not have is flagged
as not found, so the reviewer can reject that operation. Maintenance never touches a
project's structural `project` node: the planner is not shown those nodes, and a plan
that names one, or a node of another project, is rejected by the dry-run with no change
to the graph. A run starts when at least `maintenance.volume_threshold` nodes of a
project changed since its last run, or on demand. A project with at least one
changed node also runs after seven days since its last run. A project that
never ran starts on the volume alone. Every run is recorded in a run log, including
rejected ones, and nothing is ever permanently deleted. See
[Intelligence maintenance](cli-reference.md#intelligence-maintenance) for
`canopy intelligence maintain`, `proposals`, `confirm`, `dismiss` and `maintenance-log`
and the `maintenance.*` settings. Any applied run can be undone with `canopy intelligence rollback <run_id>`,
as long as no later applied run touched the same nodes or edges.

The planner sees every active node of the project except its `project` node, in batches that each fit one prompt. A node body longer than 4 000 characters is shown cut, and the planner may not compact it or supersede it as the old node. An operation that pairs nodes from two different batches is dropped and noted in the run's review notes, so a duplicate across batches is not merged in that run. It also sees a read-only digest of recent reads (the last 30 days): the most
queried nodes, and pairs of nodes that are returned together often without a direct edge.
The digest never names a `project` node. Active nodes with no reads for 30 days are listed as dead only once telemetry has
covered 30 days, counted from the first read event ever recorded, and only when the
node itself is at least 30 days old. A `project` node is never listed as dead. Until then the digest says there is not yet
enough evidence and lists no dead nodes. The planner may archive only the nodes
the digest names. It can use these to propose relations or archives. Read events
are kept locally for 30 days, with their query text, and then purged; the start of
telemetry is kept separately, so purging does not shorten the 30-day coverage.

## Project registry

Canopy registers a project only explicitly: a `.canopy-project` marker file
in the directory root enables automatic registration, or call `project`
`register` with the directory path. Registration derives `contains`
edges from registry paths automatically. `project` `list`, `project` `search` and
`project` `update` expose the registry to agents; registry noise is removable
via `project` `unregister` / `canopy clean`, and `project` `remap` moves a project
(including its graph node) after a directory rename or move.

Registry health is checked on every daemon start and on demand via
`project` `check_health` or `canopy project check-health`: a project whose
directory still exists is `ok`, one whose directory is gone becomes
`missing_path` — never deleted, history intact. A missing project gains a
remap candidate when exactly one same-named directory containing `.git` is
found among the former parent's children or the direct children of the
`[project]` `scan_roots` (empty by default). Each `ok` → `missing_path`
transition writes one warn-level activity entry, and `health_warnings` in
`intelligence_get_context` plus a `[missing]` badge in the TUI surface it
until the directory is back.

## Workspace activity

Recent workspace activity is still surfaced: `intelligence_get_context`
returns the latest activity-log entries under `activity` in both scopes,
and prompts sent from the TUI carry an `active missions` block built from
the same log.

The graph engine narrates itself into this same history: graph lifecycle
transitions, spec starts/completions, node and ensemble terminal states, and
hook firings are written directly into the activity log, attributed as
`graph:<name>`.

## Action protocol advisor

`get_tools` returns scope-sensitive action protocols (`session_start`,
`file_write`, `test_run`, `close_session`, `multi_agent`) with risk
levels and recommended tool sets — a built-in playbook agents consult
before acting. It stays the protocol and schema discovery tool; for how
Canopy works or for judgment questions, call `help` ([MCP Tools](mcp-tools.md)).
