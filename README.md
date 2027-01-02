<p align="center">
  <img src="https://raw.githubusercontent.com/UniverLab/.github/main/assets/banner-canopy.svg" alt="Canopy"/>
</p>

<p align="center">
  <a href="https://github.com/UniverLab/harness-canopy/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/UniverLab/harness-canopy/ci.yml?branch=main&style=for-the-badge&label=CI" alt="CI"/></a>
  <a href="https://crates.io/crates/harness-canopy"><img src="https://img.shields.io/crates/v/harness-canopy?style=for-the-badge&logo=rust&logoColor=white" alt="Crates.io"/></a>
  <img src="https://img.shields.io/badge/Status-Active-27AE60?style=for-the-badge" alt="Status"/>
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-2E8B57?style=for-the-badge" alt="License"/></a>
</p>

harness-canopy is a modern, self-contained MCP (Model Context Protocol) server and TUI for orchestrating AI agent sessions, background tasks, and file event triggers. Designed for reliability, modularity, and performance — it enables advanced scheduling, persistent knowledge graphs, multi-agent coordination, graph automation, and interactive terminal management with zero runtime dependencies.

---

### Demo

![Demo](demo/dist/demo.svg)

---

## Requirements

canopy orchestrates AI agent tools — it doesn't ship one. Before installing,
you need at least one supported **platform installed and authenticated**
on this machine. "Installed" is not enough: the most common first failure
is a platform that's present but not logged in, and canopy has no way to
tell you apart from "canopy is broken."

canopy calls each supported AI tool a **platform**. Some ship as a standalone
terminal command, such as Claude Code (`claude`); others are code editors with
a command of their own, such as Cursor (`agent`). canopy drives either kind the
same way, through the CLI binary each one exposes.

### Supported platforms

canopy supports the platforms of the [platform registry](https://github.com/UniverLab/canopy-registry/blob/main/index.toml).
`canopy setup` shows that list on your machine, with what is installed.

### Check that a platform is usable

```bash
canopy doctor
```

Its "Harnesses" line confirms each configured platform's binary is present
and executable on `PATH` — **it does not check that you're logged in.**
To check login status across installed platforms, run
`canopy setup --check-logins` (or open `canopy setup`, where installed
rows show their status and `l` opens the vendor login flow in a
terminal). Platforms without a registry check command report
`not verifiable`; check those with the platform's own command, e.g.
`claude auth status` or `codex login status`.

### If no platform is installed

If no supported platform CLI is on `PATH`, `canopy setup` prints `No
supported platform CLI detected on PATH.` — meaning no platform is
installed at all, not that an installed one is failing to respond (if a
platform is installed but its binary is not on `PATH`, setup still
cannot see it; to check whether an installed platform actually answers,
run `canopy doctor` — a non-interactive report that needs no terminal —
or `harness probe`). It then lists every supported platform with its CLI
binary name, and exits cleanly without writing any configuration.
Install one of the listed binaries — press `i` on its row in the
harness picker, or run `canopy setup --install <platform>` — make sure
it is on your `PATH`, then re-run `canopy setup`.

---

## Installation

**Linux / macOS:**

```bash
curl -fsSL https://install.univerlab.org/canopy | sh
```

The address redirects to the install script on GitHub.

The script verifies the release signature with [minisign](https://jedisct1.github.io/minisign/) against the release public key (`RWRDOZx1ameWKtWCHDVp3YmIsBiJszM2U4SJbCMkZ8/iSkW9Pi1yWzDD`), then checks the SHA-256 checksum; either failure aborts the install. Without minisign on your machine, the script uses a temporary copy whose checksum it pins.

Or via cargo: `cargo install harness-canopy` (the binary is `canopy`). Prefer the script: release binaries carry two patched dependencies that cargo leaves out of published crates, including the fix that keeps remote control connected over a relay.
See [`docs/installation.md`](docs/installation.md) for all methods and first-time setup. To see every connection canopy makes before you install, read [Network and privacy](docs/network-and-privacy.md).
New here? Run your first graph in five minutes with [`docs/first-graph.md`](docs/first-graph.md) — no AI CLI needed.

## Install the skill

Install the Canopy skill for any agent with `npx skills add UniverLab/harness-canopy`; it is the Canopy protocol entry point for any agent.

## Glama

Canopy is listed on Glama, where you can see the server's quality score and try its tools in the MCP Inspector.

<a href="https://glama.ai/mcp/servers/UniverLab/harness-canopy"><img width="380" height="200" src="https://glama.ai/mcp/servers/UniverLab/harness-canopy/badge" alt="Canopy MCP server on Glama" /></a>

## MCP registry

Canopy is published to the official MCP Registry (`registry.modelcontextprotocol.io`) as `io.github.UniverLab/canopy`. Clients start the server over stdio by running `canopy bridge` (the `.mcpb` release bundle configures `server/canopy` with `["bridge"]`).

---

## Documentation

Full documentation lives in [`docs/`](docs/): installation, quick start,
[your first graph](docs/first-graph.md), the
TUI, agents, intelligence, graphs, the RAG
pipeline, all MCP tools, the complete CLI reference,
and [network and privacy](docs/network-and-privacy.md).

## Contributing

docs/ is published at univerlab.org/canopy/docs and holds user documentation only; design records are kept outside the repository.

### Building

Build from source with plain `cargo build --release`. The repository pins the Rust toolchain to `1.100.1` in `rust-toolchain.toml` (while `Cargo.toml` keeps `rust-version = "1.91"` as the minimum supported version). Raising the pinned version is a deliberate change to `rust-toolchain.toml`.

---


## Features

### 🎯 Core Platform

- **🚀 High-Performance Scheduler** — Event-driven cron scheduler using Tokio with zero polling overhead. Computes precise wake-up times and sleeps until needed; CPU usage drops to near-zero when idle.
- **📊 Real-time File Watcher** — Instantly reacts to file system events (create, modify, delete, move) using the `notify` crate with configurable debouncing, recursive directory monitoring, and macOS FSEvents compatibility.
- **💾 Persistent State** — All tasks, watchers, execution logs, agent state, sync messages, intelligence nodes, graphs, and projects are stored in an embedded SQLite database with WAL mode and automatic schema migration.
- **🔄 Auto-Update** — `canopy update` checks GitHub releases for a newer stable version, asks first (default no), refuses cargo installs, verifies the release's minisign signature and SHA-256 before replacing the executable, and restarts the daemon. `canopy update --check` exits 0 (up to date), 1 (update available), or 2 (check failed).
- **🔔 Cross-Platform Notifications** — Native desktop notifications for task completions, failures, watcher triggers, and calendar reminders (paired with global non-blocking TUI toasts offering `[Dismiss]` and `[Snooze 5m]`). Auto-detects platform: WSL (PowerShell toasts with AUMID), macOS (`osascript`), Linux (`notify-send`).

### 🤖 Agent Management

- **Interactive PTY Agents** — Each agent runs in a dedicated pseudo-terminal with full vt100 emulation, 24-bit color support, cursor positioning, and interactive applications.
- **Terminal Sessions** — Raw shell sessions with per-session command history (TOML-backed), cross-session autocomplete search, and Warp-like input mode for efficient command entry.
- **Background Agents** — Cron-scheduled and file-watcher-triggered agents with configurable timeouts, automatic retries, execution logging (5 MB rotation), and per-run status tracking.
- **Platform Liveness Probe** — `harness` `probe` tests whether a platform+model pair can actually respond before the `graph_control` run action spends real quota on it. Probes the exact pair a node would use, not just the platform default.
- **Context Transfer** — Transfer a bounded summary (up to 12,000 characters) — header, visible screen tail (up to 120 lines), and last user prompt (up to 1,500 characters) — between agents while preserving session state and scrollback history.
- **Prompt Builder** — Structured prompt templates with configurable sections (instruction, context, resources, examples), section picker, and @-mention agent references. The session-start Canopy protocol rides on the first prompt of an interactive session only — persisted per session across restarts and resumes.
- **Launchpad** — Start new interactive sessions with previous mission recovery, mission input, and auto-injected context.

### 🧠 Intelligence V2 — Knowledge Graph

- **Project-Scoped Knowledge** — Store facts, patterns, and session summaries scoped to individual projects via `project_hash` (SHA-256 of canonical workdir path, truncated to 8 hex). Auto-detected from the session workdir — agents never need to set it manually.
- **Full-Text Search** — Search intelligence nodes by query and optional kind filter across all projects. Archived and superseded nodes are hidden unless `include_inactive` is passed.
- **Lifecycle** — Every node is `active`, `archived` or `superseded`. `intelligence_admin` `archive`, `supersede` (with a `replacement_id` in the same project) and `restore` change the state and never delete a row; reads hide inactive nodes by default.
- **Graph Walk** — Traverse the knowledge graph from any node up to a configurable depth, returning connected facts, patterns, and cross-references.
- **Project Relationships** — Link projects with typed relations (`depends_on`, `complements`, `extends`, `publishes`; `relates_to` accepted as legacy, `contains` derived) and query related projects for context enrichment.
- **Context Retrieval** — `intelligence_get_context` auto-detects the project, returns a curated mix of session knowledge, project facts, and related-project summaries.

### 🔄 Multi-Agent Coordination

The sync protocol tools are retired. Sessions coordinate through
`session` with action `list` (see every live session), `scheduled_prompts` (wake a
session later instead of polling), `session` with action `handoff_save` (hand work to a future
session with goal, state, running work, rules and one to five next steps),
and `intelligence_upsert` /
`intelligence_search` (persist and find shared findings).

### 🔀 Graph DAG Engine

- **Ordered Specs** — Graphs contain sequenced `Spec`s, each with `Node`s connected by `Edge`s with routing conditions (`pass`/`fail`/`always`).
- **Standalone Spec Backlog** — Specs exist independently from graphs; tag them to a workdir for filtering, and give each a short human-approved `intent` (required only while spec review is active; review is enabled by default but inactive until a reviewer is configured). Managed via `spec` (`list`, `get`) and `spec_edit` (`create`, `update`, `delete`).
- **Spec Queues** — Ordered queues of existing specs that a graph drains one by one. Append and reorder while a graph is running via `queue` (`create`, `add_spec`, `list`, `remove_spec`, `reorder`, `set_group`).
- **Node Kinds** — `agent` nodes invoke CLI tools with prompt templates; `check` nodes execute shell commands; `gate` nodes validate previous output (e.g., `output_contains`); `router` nodes use `decider` (`deterministic`/`stochastic`) and `fanout` (`one`/`subset`/`all`, default `one`) to route; `join` nodes define structured convergence for a `subset`/`all` router; `deliver` nodes hand a rendered prompt to a live interactive session; `approval` nodes park the graph in `awaiting_approval` until a human settles it via `graph_control` `approve`/`reject` (or `canopy graph approve`/`reject`); parked queue items are decided in the F1 hub's `Approvals` tab (`F1`, then `7`). Ensemble-owned joins remain engine-managed. Structured parallel blocks execute branches concurrently and settle at their Join policy; see [Graph execution](docs/graphs-execution.md#parallel-routerjoin-blocks).
- **Ensembles** — `graph_ensemble` `add` creates a parallel group of 2-8 agent-node members sharing one prompt (or per-member prompt overrides for specialist panels), plus a wait-all quorum that consolidates their outputs and routes onward, in a single MCP call. `graph_ensemble` `update` edits the shared prompt, member list, quorum/exit config, and entry wiring (including multi-source entry and chaining a quorum into another ensemble) as one unit; `graph_ensemble` `delete` removes the whole unit. See [docs/graphs-ensembles.md](docs/graphs-ensembles.md#ensembles).
- **Node Documents** — Reusable versioned `{name, kind, config}` templates installed from the catalogue (`node` `install`) and referenced by name in `graph_node` `add`. Six builtins are embedded in the binary; list them with `node` `list`.
- **Spec-less Cron Graphs** — A graph with a cron trigger and a `trigger_prompt` runs its nodes on every tick with the prompt as input (`{{spec_content}}`), no specs bound. A check-then-agent shape stays quiet: a check that finds nothing completes the run as `idle` (no failure hook, no attempt counted), while a check that finds news routes to the agent. See [docs/graphs-operations.md](docs/graphs-operations.md#cron-triggers-and-trigger-prompts).
- **Full Lifecycle** — Create, update, run, pause, continue (retry or skip), approve/reject parked approvals, reset, complete nodes, and report blockers for human intervention. `graph_control` `schedule_autorun` resumes failed/completed graphs at a future time, and `schedule_run` schedules a one-shot run at an RFC 3339 timestamp (`on_miss`: `skip` or `run`). Archive and restore graphs without losing history. Export and import graph designs as shareable JSON documents, and validate one — graph or single node — before installing it (`graph` `validate`, `canopy graph validate`). Copy nodes and ensembles within or across graphs. View node run history for failure diagnosis.
- **Event-keyed Hooks** — Agent execution, direct shell commands, or interactive messages into a live session on `on_completed`, `on_failed`, `on_blocked`, `on_spec_completed`, and `on_approval_requested` (e.g. documentation maintenance fires once per completion; a failing graph at midnight puts a message in the operator's session, delivered within seconds whether or not a TUI is attached). Several hooks can serve one event in order; on `on_spec_completed` and `on_failed` a hook may name the specs it fires for, so one spec can be awaited without polling; hooks are not retroactive and never change the graph's status.
- **Template Variables** — Graph prompts support `{{graph_name}}`, `{{workdir}}`, `{{spec_id}}`, `{{spec_name}}`, `{{spec_content}}`, `{{spec_code}}`, `{{spec_type}}`, `{{spec_scope}}`, `{{spec_commit_message}}`, `{{node_id}}`, `{{previous_feedback}}`, `{{output:<node>}}` (another node's recorded output, by node name), and `{{spec_start_head}}` (git HEAD at spec start, for check nodes). A prompt template carrying a placeholder nothing can bind — including `{{output:<name>}}` that names an ensemble rather than a node — is refused when the graph is written, not when a member tries to spawn.
- **MCP Tools** — Complete authoring, inspection, runtime, spec, queue, and node-document management.

### 📚 Personal RAG Pipeline

- **Semantic Search** — Embed and query personal documents (Markdown, MDX, PDF) with local ONNX models (fastembed/BGE, multilingual-e5). No cloud provider, no API key.
- **Language-Aware Chunking** — Markdown split by headings with paragraph fallback, similarity-aware merging, and overlap for context preservation.
- **PDF Extraction** — Isolated subprocess prevents parser crashes from taking down the daemon, with HTML detection and raw-text salvage fallback.
- **Auto-Ingestion** — Background watcher monitors configured RAG roots with 3-second debounce, enqueues changes, and reconciles orphan chunks on startup.
- **Per-Agent Rate Limiting** — 10 calls/minute sliding window per agent.
- **`.canopy/ragignore`** — Regex-based exclusion patterns for files and directories.

### 🖥️ Interactive TUI (Canopy Hub)

- **NewAgentDialog** — Unified launch dialog (New agent, Resume session, or Terminal) sharing one frame, working-directory picker, and keyboard/mouse flow, with last time's choices preselected (the directory starts in the selected session's working directory, else the last launch directory), deterministic harness ordering (last-used first, then 7-day use), and direct resume by harness conversation id.
- **Detachable Sessions** — Sessions run in the daemon, not the TUI: quitting the TUI leaves them running, reopening it reattaches to them live with screen and scrollback, a daemon restart respawns every session still listed as active under the same id and name (a terminal comes back with a clean pane and a fresh prompt), sessions started or closed elsewhere update the sidebar live, and a dropped daemon connection reconnects on its own (0.5 s doubling to 5 s) and re-lists what the daemon still has.
- **Scheduled Delivery** — `Shift+Enter` (Kitty keyboard protocol) sends prompts at a chosen time instead of immediately.
- **Session Shelf** — an agent copies up to 10 files per call (any type, 20 MiB each; content sniffing only decides how it is displayed; only files inside its own workdir, the target session's workdir when `session_id` names a resolvable session, or the shelf directory — secrets such as the daemon token and key files are always refused with `forbidden`) onto its session's shelf with the `shelf` with action `send` MCP tool, lists a shelf with `shelf` with action `list`, and reads one file with `shelf` with action `read` (text or base64, capped at 1 MiB). A trusted remote guest with the `upload` grant sends files into its granted sessions over the session protocol's `shelf_put_*` frames. The F1 hub's `Shelf` tab (`Shelf (N)` when files are unseen) lists every shelf newest first with unseen, comment-count, and decision badges, toasts each arrival as `📎 <name> — <from>`, and filters (`f`), comments (`c`), approves (`a`), requests changes (`r`), opens (`Enter`/`Space`), marks (`m`/`A`), deletes (`d`), or copies the path (`Y`) of the listed files, with `canopy shelf list`/`open`/`delete` reaching the same files from the CLI. The owner's review (seen, comments, `approved`/`changes_requested`) reaches the sending session as one batched message unless `shelf.feedback_notice` is off, and the session re-reads it with `shelf` with action `feedback`.
- **System Dashboard** — CPU, memory, disk, GPU (NVIDIA/Linux/macOS), temperatures with amber/red alert thresholds; a metric without a reading is omitted rather than shown as `n/a`. WSL queries Windows host metrics via PowerShell. Where ACPI thermal zones report nothing on Windows/WSL, `canopy doctor` prints an informational note: run LibreHardwareMonitor (WMI on) to expose CPU temperature.
- **Live Graph View** — Real-time vertical main-path graph view with full-bar kind-tinted node rows, rounded state cards (active with amber `▼` caret, failed with `t output`, approval with `a approve · R reject`), side-by-side (or indented) forks, a right-hand rounded-border detail card from 100 columns upward (rounds, ensemble members, waits, approval prompt, exits) with off-path `Not taken` / `Unreachable` lists below it, a recovery-node `on error →` summary and `── log ───` aligned event log, a narrow left-rail layout under 64 columns, `following`/`inspecting` modes (`f` or `Esc` returns to `following`), and 16-color / `NO_COLOR` support.
- **Agent Status Colors** — Green for working (recent output), blue for idle, red for failed, gray for exited.
- **Projects Sidebar** — Sections for active graphs, backlog specs, and graph history, filterable by project workdir.
- **Graph Editor** — Inline node config JSON editing with validation.
- **RAG Transfer Modal** — Send semantic search results to other agents as injected context.
- **Context Transfer** — Two-step modal (preview → agent picker) to toggle parts (`↑↓`, `Space`) and inject a bounded context summary between sessions.
- **Brian's Brain** — 3-state cellular automaton drawn as Braille glyphs; the cursor seeds clusters along its path at a fixed step rate.
- **Whimsg** — Animated kaomoji status messages with typing effects: curated forest-voice phrases and deliberate jokes, or a real-event message naming the agent, graph, or spec that just happened.
- **Gamification** — Achievement-style missions across 5 categories (Environment, Intelligence, Projects, Graph, SysInfo) tracked automatically during normal TUI operation; list them read-only with `canopy missions [--json]`.

### 🔧 Additional Features

- **Prompt Template Engine** — Background agent prompts support `{{TIMESTAMP}}`, `{{TASK_ID}}`, `{{LOG_PATH}}`, `{{FILE_PATH}}`, `{{EVENT_TYPE}}` placeholders.
- **Project Registry** — Automatic project index keyed by workdir hash. README descriptions extracted from project roots (min 20 words, before first `##` heading). List, register, remap, search, update, check health, and unregister via the `project` MCP tool (`list`, `register`, `remap`, `search`, `update`, `check_health`, `unregister`). Registry health runs at daemon startup and on demand: a project whose directory is gone is marked `missing_path` (never deleted, history intact) with a remap candidate when exactly one same-named `.git` directory is found, surfaced via `health_warnings` in `intelligence_get_context` and a `[missing]` badge in the TUI.
- **Action Protocol Advisor** — `get_tools` MCP tool returns scope-sensitive action protocols (`session_start`, `file_write`, `test_run`, `close_session`, `multi_agent`) with risk levels and recommended tool sets.
- **Remote Access** — `canopy remote login` signs this host in to GitHub with the OAuth device flow (no browser on the host, no scopes), printing the code to enter at github.com/login/device and storing `{token, login, id}` in `~/.canopy/remote/github.json` (mode 0600); `canopy remote status [--json]` reports the signed-in login, whether remote control is enabled, the relay URL, the STUN fallback (`stun_fallback:`, the configured URL or `none`; `null` in `--json` when unconfigured), the relay phase (`relay:`, the daemon's live phase when it answers), the last relay error and reconnect time, and a `config invalid, ...` line while `config.toml` fails to parse (the last valid config stays live), and `canopy remote logout` deletes the identity. `canopy remote on [--yes]`/`off` turns the daemon's relay WebSocket on or off (P-256 host key in `~/.canopy/remote/host_key`); `on` asks `Type 'yes' to confirm` unless `--yes` is passed. `canopy remote pair [--yes]` prints a one-time `XXXXX-XXXXX` code with its `<relay_url>/pair#<code>` link and a terminal QR code so a browser pairs once for ten minutes (confirmation or `--yes`); it refuses with the fix and writes no code while signed out, while remote is off, or while the relay is not connected. `canopy remote devices [--json]` lists the paired browsers, `canopy remote revoke <device_id> [--yes]` deletes one and drops its live connection (confirmation or `--yes`), and `canopy remote disconnect <device_id>` drops one's live connection while keeping the pairing. `canopy remote invite <login> [--days N]` issues a dotted `CNR-….<secret>` guest invite code for a GitHub login (printed once, door-hash plus secret at rest, 7 days unless told otherwise — the login still needs a trust grant; the first device to redeem it keeps access until the invite expires or is revoked), `canopy remote invites [--json]` lists the invites with expiry and state, and `canopy remote uninvite <code-or-login>` revokes one code or every live invite for a login, and `canopy remote forward <port> | --list | --close <port>` enters a listening `127.0.0.1` port into the phone tunnel forward list (at most four per host, in memory only, idle ones close after 15 minutes). `canopy remote mcp token create|list|revoke` manages scoped (`read`, `orchestrate`, and the opt-in `workspace`, which lets a cloud agent run commands and edit files in one registered project and needs `--allow-workspace-risk`) bearer tokens for Remote MCP on `remote.univerlab.org`: the secret is printed once, only its hash is stored, and each token expires (30 days by default) or can be revoked. See [docs/network-and-privacy.md](docs/network-and-privacy.md#remote-mcp). A paired browser then reaches the session hub directly over a signed WebRTC data channel — the relay only carries signaling — where terminal sessions are first-class for the owner — they list, attach and spawn like agent sessions — and `spawn`, `kill`, `graphs`, `graph_watch`, `graph_control`, `catalog`, `compose`, `resumable_list`, `session_resume`, `dir_list`, `resize`, `resize_release`, `host.metrics`, `host.metrics.watch`, the push frames (`push_key`, `push_subscribe`, `push_unsubscribe`, `push_prefs`, `push_prefs_set`, which set each device's choice per push kind and advertise the `push_kinds` feature), the notification frames (`notifications_list`, `notifications_read`) and the tunnel frames (`tunnel_ports`, `tunnel_open`, `tunnel_close`, `http_req`, `http_cancel`) the dictation frames (`transcribe`, `transcribe_cancel`, run through the owner's `[remote] transcribe_command`) and the guest-management frames (`guests`, `guest_permission`, `guest_sessions`, `guest_expiry`, `guest_remove`, which list the trusted guests — including invited logins that never entered — and change their permissions and time limits or stop sharing) are owner-only (`forbidden` for guests). The token never appears in logs, errors, or status output. The F1 hub's `Remote` tab (`F1`, then `5`) offers the same from the TUI.
- **Setup Wizard** — Interactive `canopy setup` shows every registry harness with its install status and a dated free-tier fact, pre-selects the installed ones, and configures binary paths, model flags, headless modes, environment variables, and temperature units; press `i` on a missing harness to run its vendor installer after a confirmation screen, or use `canopy setup --install <platform> [--yes]`. `canopy setup --list-harnesses [--json]` prints the same inventory non-interactively. Does not ask about UniverLab announcements, which are on by default (turn them off in the F1 hub or with `canopy config set announcements_enabled false`). Generates `~/.canopy/config.toml`. It also rewrites legacy unauthenticated URL-form canopy MCP entries to the stdio `canopy bridge` form, with a `.canopy-bak` backup of the pre-rewrite bytes, refreshed on every rewrite.
- **On-Demand Registry Refresh** — `canopy registry refresh` applies platform registry metadata and new CLIs to `config.toml` now, ignoring the 24-hour window the TUI's background refresh uses at startup. Executable CLI changes (command lines, flags, environment variables) are held in `registry-pending.json` until approved via `canopy registry pending` and `canopy registry apply` (or dropped with `canopy registry discard`). Reports the CLI fields it changed, the local overrides it kept, the changes held for approval, the platforms added, updated or removed, and the source commit (or branch fallback / local path) it read from. The `harness` `refresh_registry` action runs the refresh from an agent session (there is no MCP action to apply held changes).
- **MCP Wizard** — `canopy mcp` subcommand for syncing, adding, and removing MCP server entries across all detected platforms with automatic format conversion (JSON ↔ TOML). It also rewrites legacy unauthenticated URL-form canopy MCP entries to the stdio `canopy bridge` form on start.
- **Skills** — Installs the embedded `canopy` skill into each harness (`canopy skill install`), reads all other skills live via `canopy skill list` / `canopy skill get <name>` without copying them into harnesses, and migrates legacy skill copies in one pass (store-carried names deleted, others become `canopy skill get <name>` redirect stubs, leftovers reported).
- **Doctor Diagnostics** — `canopy doctor` checks data directory, database, config, harnesses, RAG status, file watchers, daemon process, registry connectivity, and auto-update health.
- **Desktop Notifications** — Cross-platform alerts for task completions, failures, watcher triggers, calendar reminders, RAG indexing events, and graph lifecycle (started, spec completed, finished with outcome, blocker, hook failure).

---

## MCP Tools (37)

Graph-node sessions (agent and ensemble nodes launched by the graph engine) receive a fixed node profile of 11 tools via `CANOPY_MCP_PROFILE=node`, so every node stays well under the 128-tool cap of OpenAI-compatible providers. All other sessions — the orchestrator, check nodes, hooks, TUI, subagents, and background agents — keep the full tool list. Deprecated aliases of consolidated tools are hidden from the list; see [MCP tools](docs/mcp-tools.md#consolidated-surface).

| Tools | Category |
|---|---|
| `agent`, `agent_edit`, `agent_report`, `subagent` | **Agent management** (4) |
| `harness` | **Harness** (1) |
| `intelligence_get_context`, `intelligence_upsert`, `intelligence_search`, `intelligence_admin` | **Intelligence** (4) |
| `graph`, `graph_edit`, `graph_node`, `graph_edge`, `graph_ensemble`, `graph_control`, `graph_complete_node`, `graph_report_blocker` | **Graph engine** (8) |
| `approval` | **Approval queue** (1) — list, inspect and decide pending approvals across graphs; operator-only |
| `crew` | **Crews** (1) |
| `config` | **Configuration** (1) |
| `spec`, `spec_edit` | **Spec backlog** (2) |
| `queue` | **Spec queues** (1) |
| `node` | **Node documents** (1) |
| `catalogue` | **Catalogue** (1) |
| `project` | **Project** (1) |
| `rag` | **RAG** (1) |
| `get_tools`, `help` | **Protocol** (2) |
| `session`, `shelf` | **Interactive sessions and shelf** (2) |
| `scheduled_prompts` | **Scheduled prompts** (1) |
| `handoff_get`, `handoff_list`, `handoff_mark_received` | **Handoff** (3) |
| `remote` | **Remote control** (1) |
| `calendar` | **Calendar** (1) |

---

## Architecture Overview

- **Daemon** — Owns the MCP server (Streamable HTTP on port 7755 + stdio), scheduler, watcher engine, and database. Exposes all MCP tools.
- **Scheduler** — Computes next fire times for all active tasks, sleeping until needed. Wakes instantly on changes.
- **Watcher Engine** — Reacts to file system events, triggering tasks as defined.
- **Executor** — Runs tasks and agents, manages locking, logs, and status.
- **Intelligence V2** — Project-scoped knowledge graph with node/edge CRUD, deletion tools, graph walk, project relationships.
- **Sync History** — Durable mission and chatter store kept as history (still counted by `canopy clean`); the live broadcast protocol is retired and the TUI activity panel stacks graph and subagent cards, upcoming schedule, and recent events.
- **Graph Engine** — DAG execution engine: agent/check/gate/router/deliver/approval node runners, iteration limits, pause/continue, human approval gates (`awaiting_approval` with `approve`/`reject`), blocker reporting, spec queues, node documents, scheduled autorun, archive/restore, export/import, node run history, and copy tools.
- **RAG Pipeline** — Background ingestion, language-aware chunking, embedding client, vector store, and rate-limited search.
- **TUI** — Full-screen ratatui terminal UI for managing agents, viewing output, graphs, and system metrics in real time.
- **Gamification** — Mission tracker with 24 achievements across 5 categories, persisted in the database.
- **Skills Manager** — Global skills directory with cross-platform symlinks and integrity validation.

---

## Main Modules

- `application/` — Application ports and abstractions
- `autoupdate/` — Self-update system (GitHub releases)
- `daemon/` — MCP server, handler, params, RAG CLI, doctor
- `db/` — SQLite persistence and migrations (agents, runs, sessions, sync, intelligence, graphs, projects, groups, state)
- `domain/` — Core models: Agent, Trigger, WatchEvent, Project, Graph, GraphSpec, Queue, GraphNode, SyncMessage, IntelligenceNode
- `executor/` — Task and agent execution logic
- `rag/` — RAG pipeline (ingestion, chunking, embedding, vector store, rate limiting)
- `scheduler/` — Internal cron scheduler with template variables
- `tui/` — Terminal UI: agent management, dialogs, sidebar, system dashboard, context transfer
- `watchers/` — File system watcher engine
- `graph_engine/` — DAG graph execution engine

---

## Data Storage

On Unix, `~/.canopy/` is private to the user: `~/.canopy/` and `~/.canopy/logs/` are created and kept at mode `0700`, new database and log files are created `0600`, and daemon/TUI startup recursively strips group and world permission bits from existing entries without changing the process umask.

| Data | Location | Format |
|------|----------|--------|
| Structured data | `~/.canopy/canopy.db` | SQLite (WAL mode) |
| Vector embeddings | `~/.canopy/rag/vectors.lancedb` | LanceDB |
| Terminal history | `~/.canopy/terminals/<name>/history.toml` | TOML |
| Configuration | `~/.canopy/config.toml` | TOML |
| Agent logs | `~/.canopy/logs/<id>.log` | Text (5 MB rotation) |
| TUI log | `~/.canopy/logs/tui.log` | Text (append-only) |
| TUI panic log | `~/.canopy/logs/tui-panic.log` | Text (append-only) |
| TUI perf log | `~/.canopy/logs/tui-perf.log` | Text (5 MB rotation, only while `tui.perf_log` is on) |
| Daemon log (detached spawn / launchd) | `~/.canopy/daemon.log` | Text; the systemd unit logs to the user journal instead (`journalctl --user -u canopy.service`) |
| RAG indexed files | `~/.canopy/rag/` | Markdown, PDF |

---

## Usage

1. **Start the daemon:**
   ```bash
   canopy daemon start
   ```

2. **Configure (first time):**
   ```bash
   canopy setup
   ```
   Choose AI CLI platforms, model flags, temperature units, and RAG settings. Generates `~/.canopy/config.toml`.

3. **Launch the TUI:**
   ```bash
   canopy
   ```
   Opens the full-screen Canopy Hub. Press `Ctrl+N` or `n` to open the unified launch dialog (New agent, Resume session, or Terminal) with last time's choices preselected.

4. **Check health:**
   ```bash
   canopy doctor
   ```

5. **Manage MCP servers across platforms:**
   ```bash
   canopy mcp
   ```

6. **RAG indexing:**
   ```bash
   canopy rag auto-index start   # Start background watcher
   canopy rag auto-index stop    # Stop
   canopy rag report             # Per-file indexing report
   ```

7. **Install a graph from the catalogue:**
   ```bash
   canopy graph install my-graph   # Review the commands and prompts it runs, confirm, then import it as a new local graph
   ```

All state persists in `~/.canopy/`. The TUI shows an update notice at most every 24 hours — `canopy update` installs it.

---

## Tech Stack

|Rust 2021| Tokio | Axum | rusqlite | LanceDB | notify | vt100 | ratatui | clap | serde | tracing | fastembed |

---

## License

Licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Releases up to 3.0.1 were published under MIT only.

---

An experiment of [UniverLab](https://github.com/UniverLab) — an open computational laboratory.
Made with ❤️ by [JheisonMB](https://github.com/JheisonMB)