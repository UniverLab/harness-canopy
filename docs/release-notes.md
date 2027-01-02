---
title: Release notes
description: Notable changes to Canopy.
---

# Release notes

## 3.4.0

### Read this before upgrading
- **The database file is now `canopy.db`.** `background_agents.db` is migrated automatically on first start; only one process migrates it and an empty `canopy.db` never replaces data. A window of an older Canopy that opens the database after the upgrade fails with `no such table: daemon_state` and leaves an empty `background_agents.db`; that file does not affect your data.
- **Sandbox mode is gone.** `canopy sandbox …` answers with a redirection and a graph with `sandbox: true` is refused. The global instruction block is kept in the harness global files (one `canopy` block, true in any folder); the PIL protocol lives only there.
- **Messages between sessions start with a fixed header** (`origin → destination`). The format of that first line changed: anything that parses the old header must be updated.
- **The gardener is retired.** Its second maintenance pipeline (identical-title proposals, `gardener_proposals`) is removed. `canopy gardener run` runs Intelligence maintenance for every project; `canopy gardener confirm` exits with an error, so confirm maintenance proposals with `canopy intelligence confirm <run_id>`. If you had `gardener.enabled = false`, the automatic pass stays off until you write `maintenance.enabled` in `config.toml`. The old `gardener.*` keys are still accepted; `threshold` and `interval_days` no longer do anything.
- **The MCP surface has fewer tools.** `session` (actions list, open, rename, set_conversation, screen, handoff_save) replaces the separate `session_*` tools and `handoff_save`; `help` is one tool with a docs lane and an experience lane. The old names keep working for one version as deprecated aliases (hidden from `tools/list`, their answers carry a deprecation notice).
- **Linux binary built on a glibc 2.35 baseline** (smoke-tested on Debian bookworm), so it runs on older distributions.

### Remote (phone and browser)
- Push notifications for graphs (finished, failed, blocked, waiting for approval) and for a file an agent sends to the phone; every device chooses which kinds of push it gets, and the notification centre keeps the last 30 days.
- Preview tunnel: `canopy remote forward <port>` serves a local preview (for example `facet preview`) to the paired phone; a guest cannot use it.
- MCP gateway and OAuth: an AI chat can connect to this computer; a grant is accepted only when `remote.mcp_oauth` allows it, only `read` and `orchestrate` can ever be used (whatever the relay says), the client name is shown without control characters, and tokens revoke in one step. Workspace tool (`exec`, `read`, `edit`) works only behind a human approval.
- Quick prompts are served to the browser and a chosen one is sent at once, never on top of unsent text; browser dictation can be transcribed with a command the owner configures.
- Shelf: a download resumes from a given part and never starves the terminal; a lost screen is resent after output was dropped for a slow client; terminal output is paced by what the link has really sent; the relay's TURN credentials are reused for most of their lifetime; removing a device tells the relay; a new invite registers a guest's new browser.

### Sessions and TUI
- The progress bar on a graph card is split into one segment per node of the running spec: the current node in the theme colour, passed nodes muted, pending nodes dim; neighbours of the same state merge when the nodes do not fit.
- Graph diagram: forward-only rails, return edges drawn straight, shown for the node under the mouse or in execution, each with its own label on its own lane.
- The terminal input box shows the whole command as it grows (up to 8 rows).
- The activity panel keeps the width you chose; a quick prompt goes out at once; the mouse wheel scrolls the Automation graphs list without changing the selection.
- The first prompt of a new session is delivered even when the start screen never stops moving (after 15 s); a session still waiting behind a startup question is marked in `session` `list`.
- The TUI no longer waits for the disk on the drawing thread, and helper programs stay away from its terminal.

### Graphs and agents
- `canopy skill` installs one `canopy` skill per installed harness during setup; skills can be read without installing them.
- Graph preflight warns when the working copy is on the default branch; a run is refused when the working copy is on a different branch than the one it started on; a paused graph resumes at the next node (also after a daemon restart); a directed run can start past a failure the spec already recovered from; a deliver node without outgoing edge validates; a check command that hands a marker to another shell is refused.
- Handoff in one call with scheduled delivery; graph hooks follow the receiving session.
- Intelligence: gardener pipeline with adversarial review, dry-run, atomic apply and per-run rollback; archived and superseded notes are hidden from reads by default; query telemetry.
- Crews with global overrides, an advisor agent, and spec review against recorded decisions.
- The platform probe no longer calls a platform without quota reachable: an echo of the prompt or a usage/quota error is not reachable.
- Projects: those whose path is missing are marked and remap candidates are suggested; `project` `list` and `unregister` work over MCP.

### Setup, install and docs
- `canopy setup` asks only what needs an answer, shows the platforms as a table that uses the whole terminal, signs in from one list and never offers a login that cannot run; announcements are on by default; only config backups canopy created are pruned.
- `canopy doctor` reports only real problems and never mistakes one harness for another.
- The install script is served from the latest release, not from the main branch; the platform list comes from the registry.
- On WSL, announcements and desktop notifications sent by the daemon are delivered.
- Fixes: a stopping daemon is waited for as long as its shutdown can take; session output keeps flowing while the database waits for the disk.

### Also in this release
- **Retired the multi-agent sync protocol.** Mission declaration, workspace status, broadcast messaging and active context are gone, along with their MCP tools, and `intelligence_get_context` no longer returns the old sync feed. Past missions and chatter stay in the database and are still counted and removed by `canopy clean`. For coordination, use `session` (actions `list` and `handoff_save`), `scheduled_prompts`, and `intelligence_upsert` / `intelligence_search`.
- **Removed identities/seeds/nursery.** The seed identity model, MCP `identity` tool, TUI seed picker, seed prompt injection, and seed transport headers/env vars were removed. On first start after upgrade, an existing `~/.canopy/seeds/` directory is moved once to `~/.canopy/seeds-retired-<YYYY-MM-DD>/` for manual recovery. Sessions that were launched with a seed keep running and resume without seed injection. Identity-related config keys are ignored.

### Fixed
- New Muse 1.5 sessions are registered again and can be resumed (installed 3.3.x: new Muse sessions did not resume).
