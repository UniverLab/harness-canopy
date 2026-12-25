---
title: Graphs
description: The DAG graph engine — specs, nodes, edges, gates and lifecycle.
order: 7
---

# Graphs

The graph engine runs multi-step processes as a DAG, combining agent
invocations, shell checks and validation gates.

## Structure

```
Graph
└── Spec (ordered)
    └── Node ──Edge(pass/fail/always)──▶ Node
```

- **Specs** — ordered units of work inside a graph.
- **Nodes** — seven kinds:
  - `agent` — invokes a CLI tool with a prompt template.
  - `check` — executes a shell command.
  - `gate` — validates previous output (e.g. `output_contains`).
  - `join` — structured convergence node that closes a `Router(subset|all)` parallel block. Config is `policy` (`all`/`quorum`/`race`/`best_effort`, default `all`), `min_pass` (required on `quorum`), `fail_fast` (default `true`, except `false` on `best_effort`; `race` must fail fast, `best_effort` must not), and `output` (`collect`, or `winner` on `race` only). Every wired `Router(subset|all)` converges onto exactly one paired `join`; approval gates and commits belong before the router or after the join, never inside the block. The ensemble-owned form is displayed as `quorum` and remains engine-managed.
  - `deliver` — hands a rendered prompt to a live interactive session,
    the node form of a `send_to_session` background agent. Config is
    exactly one of `target_session_name`/`target_session_id` plus a
    non-empty `prompt_template` (router decision markers); no platform,
    model or crew, no quota, and at most one outgoing edge besides an
    `error` edge (which does not count); none ends the run there.
  - `router` — classifies and routes by token matching with fallback.
    With `"decision": true` in its config, a router instead asks the
    platform's decision model (a fast typed-choice classifier such as
    `typesafe/jev`, invoked in print mode with the request JSON on stdin)
    which declared route to take — no agent is spawned. Routes map onto the
    model's `criteria` as label/description pairs; the rendered
    `prompt_template` (with `{{previous_output}}` also available) becomes
    the request state, and an optional `"min_confidence"` (0–1, default 0)
    sends low-confidence answers to the declared fallback. The platform must
    declare a decision-model invocation (`decision_args`) in the registry or
    the node is refused.

    With `"mode": "value"` a router is deterministic: it reads a value the
    engine already knows, with no model call, and matches it case-sensitively
    against its routes. `mode` is optional and takes only `"model"` (the
    default, both behaviours above) or `"value"`:

    ```json
    {
      "mode": "value",
      "source": "spec_type",
      "routes": [{ "label": "feat" }, { "label": "fix" }],
      "default_route": "fix"
    }
    ```

    `source` is one of `spec_type`, `spec_scope` and `previous_output` (the previous node's
    trimmed stdout for a check node, or the same text a model router receives
    for any other node). A value router declares 1–8 routes whose labels are
    the values that select them (`description` is optional and unused), an
    optional `default_route` naming one of those labels, and no `fallback`,
    `decision` or `min_confidence` — those are model-router fields and are
    refused. Every route needs exactly one outgoing edge. A value that
    matches no route takes `default_route` or fails the node; no silent
    fallback and no platform is required.

    Two orthogonal axes extend this legacy `mode` shape without changing
    it. `decider` (`deterministic` reads a value, `stochastic` asks the
    model; when omitted, `mode: "value"` means deterministic and
    `mode: "model"` or no `mode` means stochastic) selects how the branch
    set is chosen. If both fields are supplied they must agree.
    `fanout` (`one` routes exclusively, the default; `subset` fires a
    selected set; `all` broadcasts unconditionally) selects how many
    branches fire. Unknown axis values and `stochastic`+`all` are refused.
    The `one` combinations retain the legacy value-router and model-router
    rules described above. For `subset` and `all`:

    - `deterministic`+`subset` requires `source` to be `previous_output`
      or `previous_output.<dot.path>` with non-empty field segments, and
      2–8 unique, non-empty route labels (descriptions are optional).
      Either `default_route` or `fallback` may name a declared route, but
      not both. `decision`, `min_confidence`, `platform` and `cli` are
      refused.
    - `stochastic`+`subset` requires 2–8 routes with non-empty
      descriptions, a `fallback` naming one of them, and a valid
      `platform` or `cli`. `decision: true` is refused because a
      single-token decision cannot choose a set of labels.
    - `deterministic`+`all` requires 2–8 unique, non-empty route labels
      (descriptions are optional). It accepts no `source`, `platform`,
      `cli`, `fallback`, `default_route`, `decision` or `min_confidence`.

    A wired `subset`/`all` router must pair with exactly one structured
    `join`; every route branch must converge there. Branches may contain
    internal retry cycles, exclusive (`one`) routers and ensembles, but cannot
    escape the block or be entered from outside. Approval nodes, nested
    parallel blocks and `commit_rights: true` on a branch node or ensemble
    are refused. For `quorum`, `min_pass` cannot exceed the router's route
    count. These router/join shapes can be authored, imported and
    structurally validated now; parallel branch execution is not yet
    implemented.
- **Edges** — connect nodes with routing conditions: `pass`, `fail`,
  `always`.
- **Node MCP profile** — agent and ensemble nodes launched by the graph
  engine receive a fixed set of 11 tools in `tools/list`
  (`CANOPY_MCP_PROFILE=node`); check nodes, hooks, and other sessions keep
  the full list. See [MCP Tools](mcp-tools.md).

## Read next

- [Template Variables](graphs-templates.md) — the placeholders agent prompts and
  check commands expand.
- [Ensembles](graphs-ensembles.md) — parallel, cascade, round-robin and random member
  groups, crews, and availability at dispatch.
- [Execution](graphs-execution.md) — commit rights, the self-report
  requirement, the infra-retry budget, the execution limit, lifecycle,
  deterministic commits and spec notes.
- [Isolation](graphs-isolation.md) — concurrency, named mutexes, and the removed sandbox mode.
- [Hooks and Queues](graphs-hooks-and-queues.md) — event-keyed hooks, the
  standalone spec backlog, and spec queues.
- [Sharing Graphs](graphs-sharing.md) — export and import, validate before you
  share, and install a graph from the catalogue.
- [Node Documents](graphs-nodes.md) — reusable node documents: install, list,
  add to a graph, remove.
- [Graph Operations](graphs-operations.md) — archive and restore, node run
  history, the event log, and tuning the engine.

The graph tools live in [MCP Tools](mcp-tools.md).
