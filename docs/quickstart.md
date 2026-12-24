---
title: Quick Start
description: Start the daemon, run the setup wizard, and launch your first agent.
order: 3
---

# Quick Start

## 1. Start the daemon

```bash
canopy daemon start
```

The daemon owns the MCP server (Streamable HTTP on port 7755 + stdio),
the cron scheduler, the file watcher engine and the database.

## 2. Configure (first time)

```bash
canopy setup
```

`canopy setup` is an interactive wizard — run it in a terminal. It
shows every registry harness with its install status and a dated
free-tier fact, pre-selects the installed ones to configure, and prompts
for the temperature unit and RAG settings, then writes
`~/.canopy/config.toml`. UniverLab announcements are on by default and
the wizard does not ask; turn them off in the F1 hub (Settings) or with
`canopy config set announcements_enabled false`.
Setup also rewrites any legacy unauthenticated canopy MCP entry (the old
URL form) to the stdio `canopy bridge` form, keeping a
`<config>.canopy-bak` backup of the pre-rewrite bytes (refreshed on every
rewrite, so only the latest backup is kept).

If no supported platform CLI is on `PATH`, setup prints `No supported
platform CLI detected on PATH.`, lists every supported platform with its
CLI binary name, and exits cleanly without writing any configuration —
install one (press `i` on its row in the harness picker, or run `canopy
setup --install <platform>`), make sure it is on your `PATH`, and re-run
`canopy setup`. You can also sign in to an installed harness by pressing
`l` on its row (or running `canopy setup --login <platform>`), and check
login status with `canopy setup --check-logins`. The sign-in step at the end
of setup lists your harnesses once and lets you pick which ones to sign in to. See
[Installation](installation.md#installing-a-harness-from-setup).

## 3. Launch the TUI

```bash
canopy
```

Opens the full-screen **Canopy Hub**. Press `Ctrl+N` (or `n`) to open the
unified launch dialog (`New Session`), which shares one frame,
working-directory picker, and keyboard/mouse flow across three modes
(each preselected from last time):

- **New agent** — a live PTY session with your chosen AI CLI: pick the
  working directory, harness, and the yolo toggle.
- **Resume session** — pick the working directory and harness, then a
  session from the inline resumable list.
- **Terminal** — a raw shell session with per-session history in the
  chosen directory.

Background work is started through graphs and the CLI instead.

## 4. Wire up your AI CLI via MCP

```bash
canopy mcp
```

The MCP wizard syncs, adds and removes canopy's MCP server entry across
all detected platforms, converting formats automatically (JSON ↔ TOML).
`Add` offers three input modes: **Paste JSON** (the snippet from the
server's README, installed verbatim under its own name), **Local command
(stdio)** (command with its arguments plus optional `KEY=VALUE` env vars),
and **Remote URL (http)** (URL plus optional `Name=Value` HTTP headers).
Entries are previewed before writing — overwrites are marked
`(replaces existing)` — and one confirm installs them everywhere.
See the [CLI reference](cli-reference.md) for details.
After that, your AI agents can call all
[42 MCP tools](mcp-tools.md) — schedule background agents, open interactive
sessions, store knowledge, coordinate with each other.

## 5. Run your first graph

No AI CLI is needed for this: a single `check` node runs `echo hello`
and finishes. Follow [Your First Graph](first-graph.md) — start the
daemon, validate and import one JSON file, run it with `--idea`, and
read its event log.

## 6. Verify

```bash
canopy doctor          # full health diagnostics
canopy daemon status   # is the daemon running?
canopy daemon logs     # tail the daemon log
```

## Where to go next

- [Agents](agents.md) — the three agent kinds.
- [Intelligence & Sync](intelligence-and-sync.md) — persistent knowledge.
- [Graphs](graphs.md) — multi-step automation.
- [RAG Pipeline](rag.md) — index and search your documents.
