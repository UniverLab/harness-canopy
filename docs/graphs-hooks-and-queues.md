---
title: Hooks and Queues
description: Event-keyed hooks, the standalone spec backlog, and spec queues.
order: 12
---

# Hooks and Queues

## Event-keyed hooks

A graph carries hooks keyed by event, over five events: `on_completed`,
`on_failed`, `on_blocked`, `on_spec_completed`, `on_approval_requested`. More than one hook may be
registered for a single event, via `graph_edit` `update`'s `hooks` map (each key is
an event name, each value is an ordered array of hook configs). Hooks
registered for one event run in declaration order. There are three hook
modes — exactly one per hook:

- **Agent** (`platform` + `prompt`, optional `model`/`effort`/
  `timeout_minutes`): launches a CLI process with the rendered prompt.
- **Command** (`command`): runs a shell command directly with the same
  `{{...}}` placeholders substituted before execution.
- **Interactive** (`prompt` + `target_session_id` or `target_session_name`):
  enqueues a message into a live interactive session, exactly as if sent
  from the promptbuilder, marked as hook-originated. Fire-and-forget: the
  hook never reads or waits for a reply.

- `on_completed` fires exactly once when a run transitions to `completed`
  (only when the dispatch completed at least one spec). A completed →
  `graph_control` `reset` → completed cycle fires it again, once per completing run.
- `on_failed` fires when the graph reaches `failed`. A cron tick refused before any node runs also fires it — with the refusal reason as the blocker — while the graph status is untouched ([Cron triggers and trigger prompts](graphs-operations.md#cron-triggers-and-trigger-prompts)).
- `on_blocked` fires when it stops with a blocker set (transition to
  `paused` with blocker data).
- `on_spec_completed` fires once per spec reaching `completed`, whether the
  specs come from the graph's own bound specs or from a queue.
- `on_approval_requested` fires when execution reaches an `approval` node
  and the graph parks in `awaiting_approval`. Its prompt placeholders are
  `{{graph_name}}`, `{{workdir}}`, `{{node}}`, `{{spec_name}}`, `{{spec_id}}`
  and `{{blocker}}` (the rendered approval prompt's first line) — the hook
  is the operator's immediate "a human decision is needed" signal.

**Hooks are not retroactive** — a hook registered after its event has
already happened does not fire. A hook that fails is recorded and never
changes the graph's own status, and never stops the remaining hooks of that
event from running.

On `on_spec_completed` and `on_failed` each hook may name `spec_ids`: the
full spec ids (or unambiguous id prefixes, resolved against the graph's
bound specs and its active run's queue members) it fires for. Omit it and
the hook fires for every spec, as before:

```json
{ "on_spec_completed": [{ "command": "notify-done.sh", "spec_ids": ["spec-a"] }] }
```

`spec_ids` must name at least one spec, and each entry must match a spec of
the graph or its queue — unknown entries are refused. `on_completed` and
`on_blocked` refuse `spec_ids`: those events are not per-spec.

Editing hooks on a running graph takes effect for that run: the engine reads
the graph's stored hooks at the moment each event fires, so a `graph_edit` `update`
landing before an event fires is the edit that fires on the current run's
remaining events — the same way ensembles, nodes and prompts already take
effect at the next dispatch. When `graph_edit` `update` changes hooks while a run is
active, its response names those remaining events. An edit made after an
event already fired does not re-fire it.

Every hook run records the event it served and which hook of that event it
was (`event`, `hook_index`), plus a copy of the exact hook config that
actually fired (`hook_config`) — so a later reader can see what ran even
after the hooks are edited again. Hook runs are readable from `graph` `get`'s
`completion_hook_runs` and `canopy graph info`'s hook-runs listing alongside
the graph's node runs.

Hooks accept the complete marker vocabulary `{{graph_name}}`, `{{workdir}}`,
`{{completed_specs}}`, `{{spec_name}}`, `{{spec_id}}`, `{{blocker}}`, and
`{{node}}`. Event context determines which values are populated:
`on_completed` provides `{{completed_specs}}` (name + one-line summary of
each spec this run completed, one per line); `on_spec_completed` provides
`{{spec_name}}` and `{{spec_id}}`; `on_failed` provides `{{blocker}}` and
`{{node}}` (the name of the node that ended the run), plus `{{spec_id}}` when
the failure belongs to a spec — the id a hook's `spec_ids` is matched
against; and `on_blocked` provides `{{blocker}}` and `{{node}}`.
Every known marker with no value for the event renders exactly `(none)` in
command, agent, interactive, and graph-idea hooks. Unknown marker names are
rejected by `graph_edit` `update` with the marker name and supported list; no hook
firing leaves a marker literal. `{{workdir}}` (and `CANOPY_HOOK_WORKDIR`)
is the workdir the firing run was launched with — the run's override when
one applies, else the graph's stored workdir.

The existing configuration keeps working, unchanged and unattended:
whatever a graph has in its `on_completed` column becomes a hook on the
`on_completed` event with no user action and no loss, and a `graph_edit` `update`
call passing today's `on_completed` shape still registers that hook.

The first intended use is a documentation-maintenance agent: on
completion, review the specs this run closed, the resulting code, and
`docs/`/`README`, then update the docs to match what actually shipped.

An interactive hook targets a session by its id (`target_session_id`),
by its name (`target_session_name`), or by both when they resolve to the
same session — a `target_session_id` holding no live UUID falls back to a
name lookup, and an id and a name resolving to different sessions refuse the
fire. Picking a finished session in the New Session dialog's Resume
session mode relaunches that same session — it keeps its id and its name even when
canopy never recorded the harness's own conversation id — so a hook
addressed to either keeps reaching it afterwards. Only when another live
session already holds the name does the resumed session take a fresh name
(keeping its id). A conversation picked out of the harness's own list that
canopy has never seen comes back as a new session with a fresh id and a
fresh generated name, and a hook configured with the old id then points at a
session that no longer exists: firing fails loudly naming the id rather than
redirecting the message anywhere else.
`target_session_name` exists for exactly this case: a name-targeted hook is
resolved against the live session set fresh on every fire — never cached —
the same set `session` (action `list`) reads. Exactly one live session with that name resolves and
delivers; zero matches fails naming the name and listing the live session
names sorted alphabetically (or `none`), and more than one match fails
listing every `name (id)` match sorted by id, rather than guessing which one
was meant. Session
names are not required to be unique, so a hook aimed at a name that two
people are using at once will fail until only one of them is live.

Both targeting modes support the same event placeholders as the other hook
modes, rendered before enqueueing. The message carries its provenance —
graph id, event, and (for a name-targeted hook) the name it was aimed at —
as structure alongside the prompt, so the recipient, and the delivery
history, can tell both that it came from a hook and which session actually
received it, without that origin being buried in the prompt text.

A message is delivered by the daemon within seconds of being enqueued, whether
or not a TUI is attached — or, when another send for the same session falls
due inside the delivery window, as part of one merged message (see
[Settings reference](cli-reference.md#settings-reference)). A message aimed at
a session the owner is typing in holds until the line is submitted or
cleared, and a held group stays whole while it collects later sends;
`scheduler.max_hold_s` caps that hold from the session's last keystroke
(`0` disables the cap). A message whose target session is gone by
then is not lost either — the prompt is preserved for recall and a
notification reports that the session was not found.

An interactive hook can run a slash command instead: set `raw: true` and
the rendered prompt is delivered exactly as typed — no paste envelope and
never merged with other sends. `raw` on any other hook mode is refused
when the hook is stored. The prompt must be a single line: a line break
in the template is refused when the hook is stored, and a line break (or
an empty message) introduced when placeholders render fails the fire and
enqueues nothing.

```json
{
  "prompt": "/compact",
  "target_session_name": "operator",
  "raw": true
}
```

A `deliver` node ([Nodes](graphs-nodes.md)) enqueues through this same
mechanism, with the same shared target rules (id falls back to a name
lookup; id plus name must resolve to the same session) and the same live-target
resolution: a missing name fails the node with `session does not exist or
is no longer live` (listing the live session names), an ambiguous name fails
it listing the `name (id)` matches sorted by id,
and nothing is enqueued in either case. Its provenance kind is `deliver`
and carries the graph, node and run ids, so a pending send in
`scheduled_prompts` `list` shows `| origin: deliver` and traces back to
the exact node run that queued it.

## Standalone spec backlog

Specs don't have to belong to a graph. The spec backlog lets you create,
list, update and delete specs independently, optionally tagging each to
a workdir for filtering:

| Tool | Description |
|---|---|
| `spec` `list` | List specs (filterable by workdir, status), each with its `intent` |
| `spec` `get` | One spec with its full description and `intent` |
| `spec_edit` `create` | Create a standalone spec, optionally with an `intent` and a `queue_id` to auto-enqueue into |
| `spec_edit` `update` | Update a spec's name, description, workdir tag, or `intent`. A conventional name is parsed like `create` (subject stored alone), and setting or changing the workdir of an unbound, never-run spec re-codes it from the new workdir's counter |
| `spec_edit` `delete` | Delete an unbound spec |
| `spec_edit` `set_status` | Admin transition: complete, skip, or reopen a standalone spec |
| `spec_edit` `approve_review` | Operator override: approve a spec whose review is `in_review`, `rejected` or `review_error`, with a mandatory recorded reason; enqueues it into its pending `queue_id` like a normal approval. Refused for node sessions |
| `spec` `section` | Extract one canonical section from a spec body |

**Intent.** A spec may carry an `intent`: one human-approved sentence, at most
500 characters, of what it must achieve. `spec_edit` `create` accepts it,
`spec_edit` `update` sets it (an empty string clears it), and `spec`
`list`/`get` return it as `null` when unset. It is optional until
spec review is active (`spec_review.enabled` on with a `crew` or `platform`
configured, default on;
[Settings reference](cli-reference.md#settings-reference)): then a create, or
an update that would leave the spec without an intent, is refused with
`intent is required while spec review is on: one human-approved sentence of
what this spec must achieve`. `spec_edit` `create` also accepts a `queue_id`:
while review is active the spec joins that queue once its review turns
`approved` (never on `rejected` or `review_error`); while inactive it joins
immediately. When the validation queue for a session drains, the session
receives exactly one message only if at least one drained spec ended
`rejected` or `review_error` — all-`approved` batches stay silent.

**Per-graph override.** Each graph carries a `spec_review_mode`: `inherit`
(the default, following the global `spec_review.enabled`), `enabled`
(always review this graph's specs, even while the global switch is off), or
`disabled` (never review them, even while the global switch is on). Set it
with `graph_edit` `create`/`update` (`spec_review_mode`), and read it back
from `graph` `get`/`list` (`spec_review_mode` plus `spec_review_effective`,
the mode resolved against the current global switch) or `canopy graph info`
(`Spec review: <mode> (effective: on|off)`, shown only when the mode is not
`inherit`). Export omits the mode when it is `inherit`; import restores it
(missing means `inherit`). Attaching a spec to a `disabled` graph approves
it immediately without waking the reviewer, and updating one there never
requires `intent`; attaching to an `enabled` graph queues review even while
the global switch is off. Turning the global switch off approves pending
specs on `inherit`/`disabled` graphs but leaves specs bound to `enabled`
graphs untouched. A `disabled` graph also runs queue members without the
review-state gate. The `CANOPY_SPEC_REVIEW_ENABLED` environment variable
overrides the global `spec_review.enabled` switch the same way the other
`CANOPY_*` settings overrides do.

**Operator override.** When a review does not converge — rounds keep raising
new wording points — the operator can close it with `spec_edit`
`approve_review` (`spec_id` + a mandatory `reason`, at most 500 characters).
It approves a spec whose review is `in_review`, `rejected` or
`review_error` — never `unreviewed` (a spec that was never reviewed cannot
skip review) or already `approved` — records the reason as the review
finding `approved by operator: <reason>` (visible through `spec` `get`/`list`
like any other finding), clears the stored `queue_id`, and enqueues the
spec into that queue exactly as a normal approval would (`queue add_spec`
is the recovery path when the enqueue itself fails). A spec bound to a
`running` graph is refused. The action belongs to the operator: any
node-bound request — one carrying a node graph identity or the `node` MCP
profile — is refused before the spec is read, whatever its run's status.
A verdict and an override can never both write: whichever lands second
finds the review state already moved and changes nothing. One accepted
consequence: a verdict from a review run that started before the override
can still land on a *later* review opened by a `spec_edit` `update`,
because verdict runs carry no run identity — the operator sees the spec
return to review after an update and approves again if needed.

Spec bodies are written in the tagged `<spec>` format — all seven canonical
section tags (`<objective>`, `<functional_requirements>`,
`<non_functional_requirements>`, `<constraints>`, `<guidelines>`, `<in_scope>`,
`<out_of_scope>`) with markdown inside each. A body that does not parse is
rejected on write with the offending tag named. Existing heading-format specs
stay readable and are reported as needing conversion; rewrite them into the
tagged format by hand.

The TUI sidebar shows backlog specs under the **Backlog** section,
filtered to the selected project's workdir.

## Idea queue

A spec-less graph (no bound specs with real names) can take any number of
plain-text **ideas** instead of one `idea` per run. Ideas need no `<spec>`
syntax and never go through `spec_review`: each one runs as its own
blank-name placeholder spec, drained FIFO, with `{{spec_content}}` rendering
the idea text.

| Tool | Description |
|---|---|
| `graph_control` `enqueue_idea` | Queue `idea` (optional `title`) on `graph_id`; `auto_start` (default true) starts draining when the graph is idle |
| `graph` `ideas` | List the graph's ideas in FIFO order, optionally filtered by `status` |
| `graph_control` `skip_idea` | Mark a pending idea skipped (refuses running or terminal ideas) |
| `graph_control` `remove_idea` | Delete a non-running idea row (refuses running ideas) |
| `graph_control` `cancel_idea` | Interrupt a running idea's run and mark it skipped with the operator's `reason` (refuses non-running ideas); the queue moves on to the next pending idea |
| `graph_control` `edit_idea` | Edit a pending idea's text (`idea`) and/or `title` before it starts (refuses running or terminal ideas, and blank text) |

Enqueueing decouples submission from execution: if the graph is already
running, the idea stays queued (`started: false`) and the live dispatch
picks it up automatically — no restart, no double execution. If the graph
is idle (`draft`, `completed`, `failed`), `auto_start: true` launches
background draining without a manual reset; `auto_start: false` (or a
`paused` graph) leaves the idea pending. A failed idea fails the graph and
leaves the remaining pending ideas untouched; a paused graph keeps its
running idea so resume continues the same item. `canopy graph enqueue`,
`canopy graph ideas [--status] [--json]`, `canopy graph skip-idea`,
`canopy graph remove-idea`, `canopy graph cancel-idea [--reason]` and
`canopy graph edit-idea [--idea] [--title]` expose the same operations on
the CLI, and `canopy graph info` prints an `Idea queue`
pending/running/completed/failed summary whenever the graph has queued
ideas. Cancelling is the way to change direction mid-run: it interrupts the
running idea's node and skips the idea with the operator's reason, so the
queue moves on to the next pending idea. Editing rewrites a pending idea's
text and/or title before it starts. Resetting a graph that still has a
`running` idea (for example after a pause) ends that idea as skipped and
names it in the reply, so the next run never resumes the stale brief. A reset
never touches the placeholder specs themselves — they are engine bookkeeping,
not specs you authored — so after a failed idea the failed idea stays `failed`,
the reply reports no specs reset, and the next `run` drains the ideas still
pending instead of colliding on the failed idea's leftover row.

A graph hook with `target_graph_id` plus `idea` decouples the same way when
its target is a non-archived spec-less graph: instead of failing on a busy
target, the rendered idea is queued — `started: false` while the target is
busy, or enqueued plus launched in the background (`started: true`) while
it is idle. Graph hooks without `idea` keep their existing behavior.

A graph node can hand ideas to another spec-less graph by its id with
`graph_control` with action `enqueue_idea`, writing the text of each idea itself, once per item.
This complements hooks, whose idea is a template rendered per event.

## Spec queues

A **queue** is an ordered list of existing specs decoupled from any one
graph. When a graph runs against a queue, it drains the queue's review-approved
pending specs (in queue order) through the graph instead of its own
bound specs; non-approved pending members are skipped and logged once:

| Tool | Description |
|---|---|
| `queue` `create` | Create an empty queue |
| `queue` `add_spec` | Append a spec to a queue — a grouped add lands after the group's last pending member and is refused if the spec is not review-approved |
| `queue` `list` | List a queue's members (or all queues), each with its `intent` |
| `queue` `remove_spec` | Remove a spec from a queue |
| `queue` `reorder` | Full replacement of a queue's order |
| `queue` `set_group` | Set or clear a member's context group |

Pass a queue to `graph_control` `run` via `queue_id` (or `canopy graph run <graph>
--queue <queue-id>`).

**Context groups.** A queue member may carry a `group` label. Grouped
specs stay together: `queue` `add_spec` with a `group` lands the spec right
after the group's last pending member, and `queue` `set_group` (or
`canopy queue group`) moves a member next to its group. `queue` `reorder`
refuses an order that would split a group's pending members, and reports
the positions that would have split it; nothing changes on refusal. Members
of one group share a warm harness session: a grouped spec resumes the
session captured by its previous successfully-completed sibling instead of
analysing the repo from cold. Ungrouped members never share a session.

Queue membership is unaffected by `graph_control` `run` — specs stay standalone.
The `graph info` CLI and `graph` `get` MCP tool show queue-driven progress
by reconstructing what ran from the run history.

A queue member that a daemon restart returned to `pending` behaves differently when its last recorded run
settled with a verdict (`pass` or `fail`). `graph_control` `continue` with `mode: retry_current_node`
then resumes along that node's edge, without running the settled node again. The reply says so with
`Resumes after settled node '<name>' (Pass), not rerun.`, or `(Fail)` when the verdict was a fail. An interrupted node, or one with no verdict,
still reruns. An explicit `run_from_node` always starts at the node it names.

**Dirty-tree guard between specs.** The launch guard that refuses a dirty
worktree at `graph_control` `run` also runs every time a queue run moves from one spec
to the next: after a completed, failed, skipped, interrupted or limit-blocked
spec alike. A refusal pauses the graph (it does not fail it) and stores the
blocker on the graph, so `graph` `get` and `graph` `list` report it and the
TUI flags the graph blocked, until a resume clears it. `on_blocked`
fires once for the pause. The blocker
lists the first 20 dirty paths and the ways out: `graph_control` `continue`
with `mode: run_from_node` on the next spec, cleaning the tree by hand and then
`graph_control` `continue` with `mode: skip_next_spec`, or `allow_dirty_start` on the graph. A directed start on that
spec is not refused again by the guard. `allow_dirty_start` lets the run
advance.

When a queue run drains all runnable members, the graph settles on its own:
`completed` if every member completed or was skipped, or `failed` — naming
the failed members in its blocker/summary — if any member failed. A graph
reported as `running` that has no node run in progress and no scheduled
resume surfaces a `consistency_warning` in `graph` `get`.

## Cron trigger timezone

Cron expressions use the host's local timezone, not UTC: `30 8 * * 1-6`
on a host in America/Bogota fires at 08:30 Bogota time, 13:30 UTC.
The timezone is shown next to the schedule in four places: the `graph`
`get` MCP tool's trigger (a `timezone` key), `canopy graph info` (for
example `trigger: cron (30 8 * * 1-6, America/Bogota (UTC-05:00))`), the
TUI graph form's cron field, and the TUI details panel. The label reports
the offset in effect when it is computed, so across a daylight-saving
change it changes with the clock.

## Approval mode

A graph's `approval_mode` setting picks what an `approval` node does to the graph. `gate` (the
default) is the behaviour above: the graph waits in `awaiting_approval` and nothing behind it moves.
`queue` parks only the item that reached the node: a bound spec, or the placeholder of an idea. The
graph stays running and takes its next item. Once no item is pending and at least one is parked,
the graph reads `awaiting_approval` with the parked items counted, and it is not completed.

A parked item's approval runs appear in the approval queue as `pending`. Deciding it does not start
anything by itself: a running graph resumes the decided item at its next item boundary, before the
next queued item, along the approval's `pass`/`always` edge on approve or the `fail`/`always` edge on
reject (the node outputs and attempt state of the item are kept, and no node before the approval runs
again). A graph in another status takes the decided item at its next dispatch (`graph_control`
`continue` or `run`). Only one item runs at a time per graph, and several decided items resume in
decision order. A resume writes a graph note `approval resumed: <node> (<spec or idea>) after
<approved|rejected>`. A decided item found at a daemon restart pauses its `awaiting_approval` graph,
and it resumes at the next dispatch in the same way.

The setting is read and written with `graph_edit` `create`/`update` (`approval_mode`; any other
value is refused with `approval_mode must be 'gate' or 'queue'.`), the TUI graph form's approval
toggle, and the graph export and import document (an absent field means `gate`). `graph` `get`
and `list` report `approval_mode` and `parked_items`; `canopy graph info` prints an
`approval:` line, and the TUI graph card shows `parked N` beside its spec counter. A cron or
watch event on a graph whose only unfinished items are parked starts the graph, which takes its
next item; a classic `awaiting_approval` graph is still not started by a trigger.

`queue` falls back to the classic gate, with a graph note `approval gate: classic because the
working tree has uncommitted changes to tracked files`, when the item's working tree has uncommitted
changes to tracked files. Untracked files never trigger the fallback, and a directory that is not a
git work tree never triggers it. Parking is skipped only for that reason, because the next item's
changes would otherwise mix with the parked item's.

A `graph_control reset` of a graph with parked items finalizes their waiting approval runs as
interrupted, returns a parked bound spec to `pending`, and ends a parked idea as `skipped` with the
reason `ended by graph reset`.
