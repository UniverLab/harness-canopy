---
title: Agents
description: Interactive PTY agents, background cron/watcher agents, and terminal sessions.
order: 5
---

# Agents

Canopy manages three kinds of agents.

## Interactive agents

Each interactive agent runs your chosen AI CLI in a dedicated
pseudo-terminal with full vt100 emulation, 24-bit color and cursor
positioning — anything that works in a terminal works inside canopy.
Agents can also open an interactive session through the `session` tool (action `open`)
MCP tool; see [MCP tools](mcp-tools.md) for its parameters and limits.

The daemon hosts those pseudo-terminals, so an interactive session outlives
the TUI that started it: quitting the TUI (`F10` or closing the window) keeps
every running session alive, and the next TUI attaches to it with its screen
and scrollback intact. Restarting the daemon does end its sessions — they
are its children — but as soon as the new daemon starts it brings back every
session the database still lists as active, under the same id and name; a
session that ended while no TUI was open is not reopened. Closing a session
in the TUI ends it.

## Background agents

Background agents run unattended, triggered by:

- **Cron schedules** — an event-driven Tokio scheduler computes precise
  wake-up times and sleeps until needed; near-zero CPU when idle.
- **File events** — create/modify/delete/move events via the `notify`
  crate, with configurable debouncing and recursive directory monitoring.

They support configurable timeouts, automatic retries, execution logging
(5 MB rotation) and per-run status tracking. Prompts support template
variables: `{{TIMESTAMP}}`, `{{TASK_ID}}`, `{{LOG_PATH}}`,
`{{FILE_PATH}}`, `{{EVENT_TYPE}}`.

Execution runs on the graph engine: each background agent owns one
spec-less graph (named after the agent) with the same trigger, so
scheduled and event-driven work share one execution path. The agent
tools, CLI and TUI are unchanged — the backing graph is an
implementation detail, and `agent list`/`get` report run data from it.

Background agents are managed from the TUI or by other agents through the
[agent MCP tools](mcp-tools.md) (`agent_edit` `add`, `agent_edit` `watch`,
`agent_edit` `run`, `agent` `status`, …).

### Send to a session

A background agent can deliver its prompt into a *live interactive session*
instead of running a CLI headlessly. Set `delivery_action` to `send_to_session` (`action` is the tool's dispatch key, so the delivery parameter is named `delivery_action`) and give
a target session — by **name** is recommended, because the name is resolved
against the live sessions on every fire, and a resumed session keeps
both its id and its name — only a name held by another live session mints
a fresh name, keeping the id. A conversation picked out of the harness's own
list that canopy has never seen starts a fresh session with a new id and a
new generated name (see
[Graphs](graphs-hooks-and-queues.md#event-keyed-hooks)). Every time the agent's cron or watch
trigger fires, canopy enqueues the prompt as a scheduled send to that session,
and the daemon delivers it within seconds of its fire time. When two or more
sends become due for the same session close together, they arrive as one
message in `fire_at` order, each part preceded by its origin, instead of
several messages back to back (see
[Settings reference](cli-reference.md#settings-reference) for the window setting,
layout, and size caps). Delivery does not
need a TUI: a message that fires while nobody is watching still reaches a live
session. If the target session is gone by the time it is due, the prompt is
preserved for recall in that project (the same recall the schedule dialog
offers) and a notification says the session was not found, rather than the
message being dropped silently. If a fire is already waiting for the same
target, a new fire replaces that message rather than piling up a second one.

If the user is typing in the target session when the send fires, delivery
waits until they submit or clear the line instead of cutting into what they
typed; a held group stays unsplit and keeps collecting later sends. The
hold is capped by `scheduler.max_hold_s` (default 600,
`0` disables): once the session has gone that many seconds without a
keystroke, the group is delivered anyway, even with unsubmitted text on the
line, and a fresh keystroke restarts the count. A send held for
over a minute raises one `Scheduled send held` notification naming the
session.

Cron example (MCP call):

```json
{"tool":"agent_edit","arguments":{"action":"add","id":"hourly-orchestrator-nudge","schedule":"0 * * * *","delivery_action":"send_to_session","target_session_name":"orchestrator","prompt":"Check the release board and report anything blocked."}}
```

Watch example:

```json
{"tool":"agent_edit","arguments":{"action":"watch","id":"spec-changed-nudge","path":"/abs/path/to/specs","events":["modify","create"],"delivery_action":"send_to_session","target_session_name":"orchestrator","prompt":"A spec changed; re-read it and update the plan."}}
```

Omit both target fields to target the calling session. Use `agent_edit` `run` to
deliver once now.

## Terminal sessions

Raw shell sessions with per-session command history (TOML-backed),
cross-session autocomplete search and a Warp-like input mode.

An agent can read a live terminal session's screen with the
`session` tool (action `screen`) (which reports `kind: "terminal"` and the
shell binary as `cli`), and can send it a command line with
`scheduled_prompts` `create` targeting the terminal by id or name —
the text runs in the shell as if typed, always delivered raw with the
same typing hold as agent sessions.

## Context transfer

A bounded summary (up to 12,000 characters) — any combination of header,
visible screen tail (up to 120 lines), and last user prompt (up to 1,500
characters) — can be transferred between agents while preserving session
state and scrollback history, from the TUI or as part of automated flows.
