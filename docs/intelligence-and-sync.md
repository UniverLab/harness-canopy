---
title: Intelligence & Sync
description: The project-scoped knowledge graph and multi-agent workspace coordination.
order: 6
---

# Intelligence & Sync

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
- **Advisor** — `advisor_ask` is the A2A counsel channel: another agent
  asks for judgment and gets actionable counsel with `[title:id]`
  citations, including confirmed gardener prunes and merges when they
  apply. Read-only (never writes specs, runs graphs, or touches repos);
  requests to operate are refused, and topics with no recorded backing
  are declared out of scope. Static help and the advisor coexist: quick
  lookups stay on search, judgment calls go to the advisor.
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

## Gardener — knowledge maintenance

The gardener prunes duplicates, merges overlaps and repairs knowledge on
the internal adversarial crew. Volume, not clock: a background pass fires
when nodes created or changed since the last pass cross
`gardener.threshold` (default 20) or when `gardener.interval_days`
(default 7) pass without one, whichever comes first. Every pass only
proposes; nothing is deleted without a recorded confirmation. See
[Gardener](cli-reference.md#gardener) for `canopy gardener run` /
`confirm` and the `gardener.*` settings.

## Maintenance — plan, review, dry-run, apply

Maintenance compacts session summaries, supersedes, archives and relates
nodes in four steps: a planner proposes, an adversarial reviewer must approve
the whole batch, a dry-run checks every referenced node, then the batch is
applied in one transaction. A run starts when a project's active session
summaries or active facts and patterns reach `maintenance.volume_threshold`,
or on demand. Every run is recorded in a run log, including rejected ones, and
nothing is ever permanently deleted. See
[Intelligence maintenance](cli-reference.md#intelligence-maintenance) for
`canopy intelligence maintain` / `maintenance-log` and the `maintenance.*`
settings. Any applied run can be undone with `canopy intelligence rollback <run_id>`,
as long as no later applied run touched the same nodes or edges.

The planner also sees a read-only digest of recent reads (the last 30 days): the most
queried nodes, pairs of nodes that are returned together often without a direct edge,
and active nodes with no reads for 30 days. It can use these to propose relations or
archives. Read events are kept locally for 30 days, with their query text, and then purged.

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

## Sync — retired

The live protocol lives only in your harness global file ([snippet](global-harness-pil.md)).
The multi-agent sync protocol (mission declaration, workspace status,
broadcast messaging, active context) is retired: the live broadcast channels
and their MCP tools are gone, and `intelligence_get_context` no longer
returns the old `sync_messages` feed. What remains is the durable history —
past missions and chatter stay in the database, still counted and removed
by `canopy clean`. Sessions coordinate through
`session_list` (see every live session), `scheduled_prompts` (wake a
session later instead of polling), `handoff_save` (hand work to a future
session with goal, state, running work, rules and the next three steps),
and `intelligence_upsert` /
`intelligence_search` (persist and find shared findings).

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
