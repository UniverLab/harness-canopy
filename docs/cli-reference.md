---
title: CLI Reference
description: Every canopy command and flag.
order: 18
---

# CLI Reference

```
canopy [command] [options]
```

Running `canopy` with no command opens the [TUI](tui.md) (running setup
first if needed, and checking for updates (notice only — run `canopy update`
to install)).

## Daemon

| Command | Description |
|---|---|
| `canopy daemon start` | Start the daemon (MCP server, scheduler, watchers) |
| `canopy daemon stop` | Stop the daemon |
| `canopy daemon status` | Show daemon status and version; warns when the running daemon is not this CLI's version |
| `canopy daemon restart` | Restart the daemon |
| `canopy daemon logs` | Show the last 50 lines of the running daemon's own log — the systemd journal (`journalctl --user -u canopy.service`) under the installed unit, the log file under launchd or a detached spawn |
| `canopy daemon install-service` | Register as a system service |
| `canopy daemon uninstall-service` | Remove the system service |
| `canopy daemon health-check` | Run the daily database integrity check and backup now, instead of waiting for the daemon to find an idle moment (see [Installation](installation.md#health-check)) |

After a crash the pid file can name a pid the OS has since reused for an
unrelated program. `daemon start`, `daemon stop` and `daemon status` believe
the pid file only when that pid is alive **and** listening on the daemon's
port. A stale file is removed by `start` (`removed a stale pid file (pid N)`)
and by a `stop` that finds nothing to signal (`Daemon is not running
(removed a stale pid file, pid N)`); `stop` never signals an unbelieved pid.
`canopy daemon stop` waits up to 30 seconds for the daemon to disappear and returns as soon as it is gone; when the daemon is still shutting down after those 30 seconds, `stop` keeps the pid file and says so instead of reporting a failure. Before exiting, on Unix the daemon sends `SIGHUP` to every running session's process group (agent or terminal) and waits up to 3 seconds for them to exit cleanly (killing any survivors after that grace), while leaving their rows resumable for the next start. For a daemon that is not managed by systemd or launchd, `canopy daemon restart` waits the same 30 seconds and, if the old daemon is still alive then, starts nothing and prints one line naming its pid.
An `INCONSISTENT` `daemon status` adds a `Stale pid file` line naming the
fix. `daemon start` prints `Daemon started on port N (managed by systemd)` (or
`launchd` on macOS) when it started the installed unit through the service
manager, and `Daemon started on port N (detached)` when no unit or manager
owned the start and it spawned the daemon itself. It prints
`Daemon already listening on port N` and starts nothing when something already
listens on the port. A `degraded` user manager (for example a failed unrelated
user service) still counts as managed. It prints a `Daemon started` line only once something
listens on the port: a directly spawned daemon that dies during start fails
with `daemon exited during start: <line>` plus the lines it wrote since the
spawn, and one that never listens within 20 s fails with
`daemon did not become ready in 20 s`. When the port is held by a process
this daemon did not start, `daemon start` (and a managed `daemon restart`)
fails without signalling it: `port N is held by pid P (...), which this
daemon did not start; ...` — stop it with `canopy daemon stop` or pick
another port with `--port`. If the database is damaged, `daemon start`
fails before any spawn or pid-file handling, names the backup (or that none
exists) and the restore command, and leaves the damaged file untouched; see
[Health check](installation.md#health-check).

`daemon logs`, the `Logs:` line after `daemon start`, the TUI's failed-start
"Check logs" hint and failed-start diagnostics all name the log the running
daemon actually writes. Under the installed systemd user unit that is the
journal (`journalctl --user -u canopy.service`, read with `-n 50 --no-pager`);
under launchd or a detached spawn it is `~/.canopy/daemon.log`. The choice
comes from the service-manager state, never from a file's age. When
`~/.canopy/daemon.log` exists but is not the running daemon's log,
`daemon logs` prints a `Note:` naming it as an old log with its last-modified
time and shows none of its contents; if the journal cannot be read it reports
that error and does not fall back to the old file.

## Updates

| Command | Description |
|---|---|
| `canopy update` | Check the latest stable release, ask `Update to <tag>? [y/N]` (default no), and install it atomically; prints `canopy <current> → <latest>` or `canopy <current> is up to date` |
| `canopy update --check` | Print the update status without changing anything; exits 0 when up to date, 1 when an update exists, and 2 when the check could not complete (network, DNS, TLS, HTTP error, or unparsable response — one stderr line names the cause) |
| `canopy update --yes` | Install without the confirmation prompt |

A cargo-installed binary is never overwritten: `canopy update` prints
`installed with cargo — run: cargo install harness-canopy --force`.
After a successful replacement, a running systemd-managed daemon is restarted
with `systemctl --user restart canopy.service`; an unmanaged daemon uses the
normal `canopy daemon stop/start` path. If a graph is running, update asks
before restarting and otherwise leaves the daemon untouched and prints the
command to run later.

Plain `canopy update` exits 2 on the same lookup errors.

Before replacing the executable, `canopy update` verifies the release: the
`SHA256SUMS.txt.minisig` minisign signature must be valid for
`SHA256SUMS.txt` under the release public key compiled into the binary (with
trusted comment `canopy <tag>`), and the archive's SHA-256 must match its
checksums entry. A failure aborts with an error naming the check
(`signature invalid:`, `trusted comment mismatch:`, `checksum entry
missing:`, `checksum mismatch:`, or `signature missing:`). Releases before
`v3.3.0` predate signing and install with `warning: release <tag> is
unsigned; installing without signature verification`. There is no override
for `canopy update`. See
[Signature verification](installation.md#signature-verification).

## Setup & diagnostics

| Command | Description |
|---|---|
| `canopy setup` | Interactive setup wizard — shows every registry harness with install status, login status, and a dated free-tier fact, pre-selects installed harnesses for configuration, and generates `~/.canopy/config.toml`. An uninstalled harness (binary no longer on PATH) is dropped from the config on its own; one still referenced by a crew, graph node, graph hook or scheduled agent is kept and `canopy doctor` warns about it once |
| `canopy setup --local-registry <path>` | Use a local registry directory (for registry development) |
| `canopy setup --force-skills` | Also remove legacy skill copies that were edited locally when cleaning up copies earlier versions installed (default: edited copies are kept with a notice) |
| `canopy setup --list-harnesses` | List every registry harness non-interactively, one row each: `installed` / `not installed` / `installed (not responding)`, the dated `free tier` fact, and `docs_url` when not installed; installed harnesses are the ones the wizard pre-selects |
| `canopy setup --list-harnesses --json` | Same list as JSON (`name`, `installed`, `binary_path`, `free_tier`, `free_tier_checked_at`, `free_tier_source`, `docs_url`), for scripts |
| `canopy setup --install <platform>` | Install a missing harness using its vendor's official installer after showing the exact command, `source_url`, and confirmation prompt |
| `canopy setup --install <platform> --yes` | Skip the interactive `[y/N]` prompt (still prints the exact command and `source_url` before running; required non-interactively) |
| `canopy setup --login <platform>` | Run a harness's vendor login command in a local PTY and verify authentication (requires an interactive terminal) |
| `canopy setup --check-logins` | Check authentication status for every installed harness; prints one line per harness and exits 1 if any verifiable harness is not authenticated |
| `canopy mcp` | MCP wizard — sync/add/remove canopy's MCP entry across platforms |
| `canopy mcp --local-registry <path>` | Run the MCP wizard against a local registry directory instead of GitHub (same flag as `canopy setup --local-registry`) |
| `canopy mcp` → Add | Add a server via pasted README JSON, local stdio command (with args + env), or remote URL (with headers); previews entries, marks `(replaces existing)` overwrites, then asks `Install on N platform(s)?` |
| `canopy uninstall --dry-run` | Preview removal: stop daemon, remove service unit + `canopy.service.d/` drop-ins, revert platform configs, remove installed `canopy` skill directories, remove canopy blocks from user instruction files (changes nothing) |
| `canopy uninstall --keep-shared-servers` | Only remove canopy's own `canopy` server entry; leave shared `fetch`/`filesystem` entries in place |
| `canopy doctor` | Full health diagnostics (one `Harnesses:` row per installed harness with its version; a harness counts as installed only when the command found is its own, so `agent` linked into Grok's install does not count for Cursor; an uninstalled harness stays silent unless something still references it; with no embeddings model, one neutral `RAG is off` line and no RAG checks; a warning when registry changes await approval, naming `canopy registry pending` and `canopy registry apply`; a warning when desktop notifications are on but cannot be sent, with the reason and the program it checked (on WSL, the PowerShell path the sender starts, so a PowerShell found through the Windows mount and absent from `PATH` raises no warning); a warning when the daily health routine has not passed for more than 48 hours, with its age and why the last attempt was deferred; one `Retention:` line with `graph_runs` / session row counts and the active retention settings; one `TUI perf log` line with the log path and whether `tui.perf_log` is enabled) |
| `canopy doctor --verbose` | Same, plus the searched PATH for missing harnesses (hidden otherwise) |
| `canopy doctor --restore [--from <file>]` | Restore the verified backup over a damaged database (the damaged file is kept as `<name>.damaged-<UTC>`), then verify the restored file; refuses while the daemon is running |

Both `canopy setup` and `canopy mcp` also rewrite legacy unauthenticated canopy MCP entries (the old URL form, with or without headers) to the stdio `canopy bridge` form, so existing harness configs keep working with the authenticated daemon. Before each rewrite of a file, canopy refreshes the `<config>.canopy-bak` backup with the pre-rewrite bytes, keeping only the latest one; already-current bridge entries, missing files, unparsable files, and entries that cannot be adapted without losing required data are left untouched.

When syncing MCP servers across harnesses, canopy converts each server read from a harness into a **neutral** shape before adapting it for any target: that harness's `server_extras`, `required_fields` and `required_field_defaults` keys, and bookkeeping keys (`type`, `transport`) are removed, `fields_mapping` renames are undone (for example `environment` back to `env`), merged `command` arrays are split back into `command` and `args`, and besides the core fields (`command`, `args`, `env`, `cwd` for stdio; `url`, `headers` for remote), extra fields are kept only when no target lists them in `unsupported_keys`, `deprecated_keys`, `required_fields`, `required_field_defaults`, or `fields_mapping` values. An empty entry (neither `command` nor `url`) never shadows a complete entry from another harness; a standalone empty entry is retained so sync skips and reports it. Adding a server strips `type`/`transport` bookkeeping keys before adapting for each target.

The same checked adapter governs sync, add, setup, and legacy `canopy` migration. For target required fields, a platform entry may set `required_field_defaults` (for example `required_field_defaults.type = { stdio = "local", remote = "remote" }`), which overrides matching against `required_fields`; if a field is configured in `required_field_defaults` without a default for the server's transport kind, canopy skips the server naming that field rather than falling back to `required_fields`. Only when a field has no `required_field_defaults` entry does canopy match semantically against `required_fields` by transport kind, skipping the server if no valid value exists (it never falls back to the first allowed value). Any target that would drop a non-empty `url`, `command`, `args`, `headers`, or `env` (because its target key is in `unsupported_keys` or `deprecated_keys`), or would produce an entry with neither `command` nor `url`, is skipped rather than written. Bookkeeping keys (`type`, `transport`) never cause a skip, and for the `canopy` entry itself, legacy `url`/`headers` are replaced by stdio `canopy bridge` instead of skipping.

Reports never print header or env values: sync prints `Sync complete — <N> server(s) synced.` or `Sync partial — <X> synced, <Y> skipped, <Z> failed.` with `<platform>/<server>: skipped (<reason>)` and `<platform>/<server>: <error>` lines; add prints `'<name>' added to <X> platform(s).` or `'<name>' added to <X>, skipped on <Y>, failed on <Z> platform(s).` with each skip reason; setup prints `– Skipped <server> for <platform>: <reason>` and finishes with `⚠ MCP servers updated (<N> skipped)` when any entry was skipped. The status table shows `✓` only for harnesses holding the complete adapted server (matching essential non-empty fields and required transport fields, with `command` or `url` present).

When editing a JSON file that contains `//` or `/* */` comments outside strings (such as `opencode.jsonc`), canopy splices only the touched entry so comments, key order, and other keys survive. If a JSONC file cannot be edited in place cleanly, or a plain JSON file fails to parse, canopy leaves the file untouched and reports an error.

## Platform registry

| Command | Description |
|---|---|
| `canopy registry refresh` | Fetch the platform registry and apply it now, ignoring the 24-hour interval the TUI's background refresh uses; prints one line per affected platform (`<platform>: changed <fields>`, `<platform>: kept local override <fields>`, `<platform>: added`, `<platform>: updated`, `<platform>: removed`), or `registry already up to date` when nothing changed, always ending with a `source: <commit <sha7> \| branch main (…) \| local registry <path>>` line naming where the registry was read from. Rewrites only `config.toml` and the baseline file — never starts the TUI, wizard or daemon, safe while graphs run |
| `canopy registry refresh --json` | Print the same report as JSON (`changed`, `kept`, `added`, `updated`, `deleted`, `pending`, `up_to_date`, `source`) |
| `canopy registry refresh --local-registry <path>` | Apply a local registry directory instead of fetching from GitHub (same flag as `canopy setup --local-registry`) |
| `canopy registry pending` | Show the registry changes waiting for approval (`<cli>.<field>: <old> -> <new>` per change), or `no registry changes waiting for approval` |
| `canopy registry pending --json` | Print the staged file content as JSON (`{"changes":[]}` when none) |
| `canopy registry apply [<cli>] [--yes]` | Approve staged changes (all, or one CLI's) and write them — vendor installer updates to the registry baseline, the rest to `config.toml`; without `--yes` it asks `Apply <N> change(s)? [y/N]` and needs a terminal |
| `canopy registry discard [<cli>]` | Drop staged changes without applying them; the next refresh stages them again while the registry still differs |

Registry-owned CLI metadata fields — display name, accent color,
instruction file, retry settings — are rewritten from the registry. A field you edited
yourself is kept as it is; when the registry changed that same field, the
refresh reports it as a local override, so a refresh never overwrites your
choice. Executable fields (anything that changes what the daemon runs:
binary, flags, argv templates) are never rewritten unattended: the refresh
keeps your value, stages the registry value in `registry-pending.json`, and
reports `<cli>: held <field> (waiting for approval)`. Changed vendor
installer commands (`install_commands`) and login commands
(`login_command`, `login_check_command`) are held the same way: the
approved value stays in the baseline, the new one waits in
`registry-pending.json`, and setup refuses to run a staged command until
it is approved. The refresh is not
`up_to_date` while anything is staged. `canopy registry pending` shows the
diff, `canopy registry apply` writes it after you confirm, and
`canopy registry discard` drops it (the next refresh stages it again).
Applying is a human step on purpose: there is no MCP action for it. The command needs an existing `~/.canopy/config.toml` — on a machine
that has not run setup it fails with ``run `canopy setup` first``. The refresh
time is recorded where the TUI's background refresh records it, so a manual
refresh also restarts that 24-hour window. A harness whose binary is gone is
pruned from the config on the same terms as setup, except on a grace window:
the binary must be absent at two checks at least ten minutes apart, so a
transient PATH problem never drops anything. The daemon runs the same
grace-gated check on every startup (and reinstalls re-appear on their own).

## Graph inspection

| Command | Description |
|---|---|
| `canopy graph list` | List all graphs with status and spec progress |
| `canopy graph list --workdir <path>` | Filter graphs by workdir |
| `canopy graph list --json` | Print one JSON array on stdout (keys: `id`, `name`, `status`, `workdir`, `current_spec`, `current_node`, the last two null when absent) instead of the table |
| `canopy graph list --running` | Only graphs whose status is `running` (combinable with `--workdir` and `--json`); prints a compact one-line JSON array unless combined with `--json` |
| `canopy graph info <id-or-name>` | Detailed status for a single graph (specs, runs, hooks, plus an `Idea queue` counts line when the graph has queued ideas and an `approval: <gate|queue>` line, with `, parked: N` when N items wait at an approval node) |
| `canopy graph crew [id-or-name]` | List harness/model assignments — agent nodes outside ensembles, ensemble members and agent hooks, each with platform, model, timeout, crew and availability. A member row bound to a crew shows `crew <name> v<applied>`, or `crew <name> v<applied> -> v<current> (applies at next dispatch)` when a newer crew version is pending. Omit the graph for every graph |
| `canopy graph crew --platform <p> --model <m>` | Filter by exact platform and case-insensitive model substring |
| `canopy graph crew --all` | Include archived graphs |
| `canopy graph crew --group-by-pair` | Summarise per platform/model pair: graph, ensemble, node and hook counts plus the graph names |
| `canopy graph crew --json` | Print the MCP `crew` `assignments` JSON shape instead of tables |
| `canopy graph validate <path>` | Check a shared graph or node JSON document without importing it: every structural check `import` runs plus the sharing rules. Prints each problem with its JSON path; exits 0 when the document is valid, 1 when it is not |
| `canopy graph validate <path> --json` | Print the machine-readable report instead: `ok` with the kind, name and counts, or `problems` |
| `canopy graph install <ref>` | Install a graph from the catalogue in one command: `<slug>` or `<owner>/<repo>/<slug>`, each with an optional `@<ref>` suffix. Prints a review of every shell command and agent prompt the document runs (with attention marks), asks `Install <name> from <source>? [y/N]`, then — after confirmation — validates the fetched document, installs its bundled presets, and imports it as a new graph |
| `canopy graph install <ref> [--workdir <dir>] [--name <name>] [--as <prefix>] [--replace] [--overwrite-presets] [--yes] [--show-prompts] [--json]` | Install into another workdir (default: the current directory), under another name, renaming colliding bundled presets under a prefix (`--as alice` installs `review` as `alice-review`), overwriting differing local preset files instead of refusing (`--replace`, like `--overwrite-presets`), skipping the confirmation question (`--yes`, after printing the review), printing every prompt in full (`--show-prompts`), or printing the review and report as machine-readable JSON |

A bare slug installs the official UniverLab entry; `owner/repo/slug`
installs a community one. A bundled preset already owned by another
source is refused before anything is written — rename it with
`--as <prefix>` or overwrite it with `--replace`.

`canopy graph validate` runs entirely locally — no daemon, no database,
no workdir — so it works before anything is installed. The rules it
enforces are in [Graphs](graphs-sharing.md#validate-before-you-share).

Graph ids can be specified by exact id, exact name, or unambiguous id
prefix. Ambiguous references list the candidates.

With `--json` or `--running` the command goes through the daemon instead of
reading the database directly, so scripts can ask whether a graph is running
without opening `canopy.db`. An empty result prints `[]`. If the
daemon is unreachable it prints `daemon not reachable` on stderr (nothing on
stdout) and exits 3; it never starts the daemon.

## Nodes

| Command | Description |
|---|---|
| `canopy node list [--json]` | List installed node documents and the builtins embedded in the binary, marking each `installed` or `builtin` and showing which catalogue entry installed it |
| `canopy node install <ref>` | Install a node document from the catalogue: `<slug>` or `<owner>/<repo>/<slug>`, each with an optional `@<ref>` suffix. Prints the same review as `graph install` and asks for confirmation first; after confirmation it validates the document, installs its bundled preset, and writes it to `~/.canopy/nodes` |
| `canopy node install <ref> [--as <name>] [--replace] [--overwrite-presets] [--yes] [--show-prompts] [--json]` | Install under another local name (`--as`, renaming the bundled preset with it), overwrite an installed copy from another source (`--replace`), overwrite differing local preset files instead of refusing, skip the confirmation question (`--yes`, after printing the review), print every prompt in full (`--show-prompts`), or print the review and report as machine-readable JSON |
| `canopy node remove <name> [--json]` | Remove an installed node document. A builtin with no installed copy cannot be removed; an installed override can |

A bare slug is the official UniverLab entry and `owner/repo/slug` a
community one. Installing a name already installed from a different
source is refused, naming both sources — `--as <local-name>` installs
it under another local name, `--replace` overwrites. Reinstalling from
the same source updates in place, and an installed copy still overrides
a builtin of the same name.

`canopy node` runs entirely locally — no daemon needed. See
[Graphs](graphs-nodes.md#nodes).

## Skills

Read skills from the configured `[skills]` sources (default:
`https://github.com/UniverLab/skills`). `list`/`get` print to stdout.
`canopy` with no subcommand prints the embedded `canopy` skill — a short
pointer that names `canopy skill list` and `canopy skill get` — which
travels inside the binary and is never older than it.
`install` writes that skill as a regular file to
`<skills_dir>/canopy/SKILL.md` for every registry harness whose skills
directory exists; it rewrites missing, outdated, and unversioned copies
alike (tracked by the `canopy_version` frontmatter marker) and is refreshed
automatically by `canopy setup`, after `canopy update`, and on every daemon
start (which only refreshes harnesses that already have the file). The
repository also publishes the same skill without the `canopy_version`
marker at `skills/canopy/SKILL.md` so any agent can install it with
`npx skills add UniverLab/harness-canopy`.
The other skills are read live with `canopy skill list` / `canopy skill get <name>`
and never copied into a skills directory.

| Command | Description |
|---|---|
| `canopy skill` | Print the embedded `canopy` skill to stdout |
| `canopy skill list` | List skills, one `<name> - <description>` per line |
| `canopy skill list --json` | Print the same list as a JSON array of `{name, description, source_url}` objects |
| `canopy skill get <name>` | Print a skill's `SKILL.md` followed by every file under its `references/` directory, each headed `=== references/<path> ===` |
| `canopy skill install` | Write the embedded `canopy` skill into every harness skills directory and migrate legacy skill copies in one pass (store-carried names are deleted, other harness copies become redirect stubs naming `canopy skill get <name>`, legacy `canopy*` copies are removed, plus `~/.agents/skills/` symlinks, matching Essential Pack directories, and old `~/.canopy/skills/` store entries); an unknown skill fails with the install command, and any leftover copy without a redirect is reported as `legacy leftover: <path>`; prints one line per harness (`installed`, `updated from <old>`, `current`) plus cleanup summaries |

```sh
canopy skill list
canopy skill get code-review
canopy skill install
```

## Approval queue

`canopy approval` lists and decides pending human approvals across every graph, through the
`approval` tool. An id can be the full approval ID or a unique prefix.

- `canopy approval list [--graph <id-or-name>] [--all]` — approvals waiting for a decision, oldest first. `--graph` takes a graph id, an unambiguous id prefix or an exact name. `--all` lists every status.
- `canopy approval show <approval-id>` — one approval with its full prompt and artifacts.
- `canopy approval approve <approval-id> [--comment <text>]` — approve it: the run settles Pass and its graph resumes along the pass edge (a parked queue item of a running graph resumes at its next item boundary).
- `canopy approval reject <approval-id> [--comment <text>]` — reject it: the run settles Fail and its graph resumes along the fail edge (a parked queue item resumes the same way).

See [graph execution](graphs-execution.md#approval-queue).

## Graph control

Mirrors the `graph_control` actions `run`/`pause`/`continue`/`reset`/
`schedule_autorun` — a second way to reach the same daemon
operations when an MCP client can't. Every command resolves `<id-or-name>`
locally (same rule as graph inspection above) and then delegates the actual
state change to the daemon over its existing MCP endpoint; it never writes
to the database directly. If the daemon isn't reachable on the resolved
port, the error says so explicitly instead of looking like the graph is
missing.

| Command | Description |
|---|---|
| `canopy graph run <id-or-name>` | Run a graph in the background, spec by spec. A spec-less graph with a cron trigger and a `trigger_prompt` runs on that prompt with no `--idea` and no `--queue` ([Cron triggers and trigger prompts](graphs-operations.md#cron-triggers-and-trigger-prompts)) |
| `canopy graph run <id-or-name> --queue <queue-id>` | Run the queue's pending specs through the graph instead |
| `canopy graph run <id-or-name> --workdir <path>` | Override the graph's workdir for this run only (the stored workdir is unchanged; every continuation of the run keeps using the override) |
| `canopy graph run <id-or-name> --from <node>` | Start the first spec this run executes at a chosen node (id, id prefix, node name, or ensemble name), reusing the recorded outputs of upstream nodes; refused, naming the node, if an upstream node's latest run failed, errored or was interrupted |
| `canopy graph run <id-or-name> --idea <text>` | Run a spec-less idea graph: the text is fed to nodes as `{{spec_content}}` (mutually exclusive with `--queue`; the graph must have no bound specs and no queue) |
| `canopy graph enqueue <id-or-name> <idea> [--title <text>] [--no-start]` | Queue a plain-text idea for a spec-less graph (no `<spec>` syntax); starts background draining when idle unless `--no-start` |
| `canopy graph ideas <id-or-name> [--status <status>] [--json]` | List the graph's queued ideas in FIFO order, optionally filtered by status (reads the local database, no daemon required) |
| `canopy graph skip-idea <id-or-name> <idea-id>` | Mark a pending idea skipped |
| `canopy graph remove-idea <id-or-name> <idea-id>` | Delete a non-running idea row |
| `canopy graph cancel-idea <id-or-name> <idea-id> [--reason <text>]` | Interrupt a running idea's run and mark it skipped with the reason; the queue moves on to the next pending idea |
| `canopy graph edit-idea <id-or-name> <idea-id> [--idea <text>] [--title <text>]` | Edit a pending idea's text and/or title before it starts |
| `canopy graph approve <id-or-name> [--comment <text>]` | Approve a graph parked in `awaiting_approval` at an `approval` node: settles the pending run `pass` and resumes along the `pass`/`always` edge (an optional comment is recorded on the decision and reaches downstream nodes as `{{previous_output}}`/`{{previous_feedback}}`) |
| `canopy graph reject <id-or-name> [--comment <text>]` | Reject a graph parked in `awaiting_approval`: settles the pending run `fail` and resumes along the `fail`/`always` edge — or fails the spec when no fail edge matches |
| `canopy graph pause <id-or-name> [--interrupt] [--reason <text>]` | Pause a running graph after the current node finishes; with `--interrupt` cancel the node in flight now instead (the graph stays resumable with `continue`). `--reason` (at most 500 characters) is recorded in the activity log and, with `--interrupt`, in the interrupted run's summary as `operator requested interrupt: <reason>` |
| `canopy graph continue <id-or-name> --retry-current-node` | Resume a paused or failed graph by retrying the current node (or the owning ensemble when the current node is an ensemble member or join) (also resumes a paused graph whose current spec is pending with a recorded node; clears that spec's execution count and the reply says so). On an idea-driven graph (one run with `--idea`), it resumes that idea run; an idea graph that has never run is refused, naming `graph run --idea` as the way to start one |
| `canopy graph continue <id-or-name> --skip-next-spec` | Resume a paused or failed graph by skipping to the next spec |
| `canopy graph continue <id-or-name> --from <node> [--spec <spec>]` | Start a spec at a chosen node, reusing the recorded outputs of upstream nodes (refused, naming the node, if one failed, errored or was interrupted; defaults to the graph's current spec: a running/interrupted member, else a failed one, else the next pending one). On an idea-driven graph it resumes that idea run with the stored idea as `{{spec_content}}` and no `--spec` to give |
| `canopy graph reset <id-or-name>` | Reset a completed/failed graph back to pending (prompts for confirmation); an idea left `running` by an interrupted or paused run is ended as skipped and named in the reply |
| `canopy graph reset <id-or-name> --specs <id>...` | Reset specific spec ids, even if already completed |
| `canopy graph reset <id-or-name> --yes` | Skip the confirmation prompt |
| `canopy graph reset <id-or-name> --clear-notes` | Also delete the reset specs' spec notes (default keeps them) |
| `canopy graph remove-spec <id-or-name> <spec-id>` | Unbind a spec from the graph, making it a standalone backlog spec; its execution history is kept |
| `canopy graph autorun <id-or-name> --at <iso8601>` | Schedule a one-shot resume at a future time |
| `canopy graph autorun <id-or-name> --quota-reset-message <text>` | Schedule a resume from a raw CLI quota-limit message |
| `canopy graph autorun <id-or-name> --cancel` | Cancel a pending autorun schedule |
| `canopy graph log <id-or-name>` | Print the graph's durable event log, one line per event |
| `canopy graph log <id-or-name> --since <id\|RFC3339>` | Start from an event id or a timestamp |
| `canopy graph log <id-or-name> --kind <k>` | Only events of this kind (repeatable) |
| `canopy graph log <id-or-name> --spec <id>` | Only this spec's events |
| `canopy graph log <id-or-name> --follow` | Poll every 2 s and print new events until Ctrl+C |

`canopy graph log` prints `<created_at> <KIND> spec=<name> node=<name> <message>`
and goes through the daemon like the other `graph` subcommands. See the
[Event log](graphs-operations.md#event-log) section.

A `pause` requested while a node runs is recorded at once and the graph
pauses at the next node boundary; meanwhile a second `pause` is a no-op
answering `pause already pending`, and `continue`/`run` cancel the pending
pause instead — see [Pending pauses](graphs-operations.md#pending-pauses).

A `continue` resumes against the graph's stored workdir (or an explicit
`workdir` override). Sandbox mode is removed — see
[Sandbox removal](graphs-isolation.md#sandbox-removal).

## Agents

Read-only inspection of registered agents, served from the local database
(like `canopy graph info` — no daemon required).

| Command | Description |
|---|---|
| `canopy agent show <id>` | Show one agent's full stored definition, prompt last and untruncated |
| `canopy agent show <id> --json` | Print the same definition as JSON (identical to the `agent` `get` action's output) |

## Gardener

Retired. The gardener's own pass, its duplicate and merge proposals and its
confirm are gone; [Intelligence maintenance](#intelligence-maintenance) is
the one pipeline that proposes and applies on confirmation. Served from the
local database — no daemon required.

| Command | Description |
|---|---|
| `canopy gardener run` | Run the maintenance pass now for every project with active nodes, regardless of the trigger and of any setting; prints each run as `intelligence maintain` does |
| `canopy gardener run --force` | Accepted and ignored: a manual run always fires |
| `canopy gardener confirm <id>` | Exits with an error: the gardener's proposals never applied anything. List maintenance proposals with `canopy intelligence proposals --project <hash>` and confirm one with `canopy intelligence confirm <run_id>`. Legacy ids are not mapped |

The automatic pass follows `maintenance.enabled`. Once it is written in
`config.toml` it decides alone and `gardener.enabled` is ignored. While it is
not written, `gardener.enabled = false` keeps the automatic pass off, so an
upgrade does not switch it on.

## Intelligence maintenance

`canopy intelligence maintain --project <hash>` runs the maintenance pipeline for
one project now: a planner proposes compaction, supersession, archiving and
relation changes; an adversarial reviewer must approve the whole batch; a dry-run
checks every referenced node and the supersede chains. An approved batch is saved as
a **proposed** run: `maintain` changes no node until you confirm it. Every run, proposed,
applied, dismissed or rejected, is recorded in the run log.
Nothing is ever permanently deleted. Served from the local database; no daemon
required. A project too large for one planner prompt is planned in batches, one run per
batch, printed as one `maintenance run <run_id>: <status>` line each; an approved batch
prints `proposed: <run_id>, <n> operation(s); confirm with canopy intelligence confirm <run_id>`; a project with no
active node prints `no active nodes for project <hash>`. A node body longer than 4 000
characters reaches the model cut and marked `…[clipped]`, and the model may not compact
it or supersede it as the old node; the stored node is never changed.

`canopy intelligence proposals --project <hash>` lists the proposed runs of a project:
each run id, its date (UTC), and for every operation its kind, the titles of the nodes it
names and its rationale. Nothing is applied by listing.

`canopy intelligence confirm <run_id>` applies a proposed run. The stored plan is
dry-run against the live graph in the same transaction that applies it, and the run is
marked `applied`. It refuses, changing nothing, when the run is not `proposed` (for
example a second confirm), and when a node the plan names is no longer active or was
edited after the review; such a run is then recorded as `rejected_dry_run`.

`canopy intelligence dismiss <run_id>` drops a proposed run without applying it; the
run reads `dismissed` in the log. It refuses any run that is not `proposed`.

`canopy intelligence maintenance-log --project <hash>` lists the runs of a project
with their status (`proposed`, `dismissed`, `applied`, `rejected_review`,
`rejected_dry_run` or `rolled_back`), the number of changes, and, for a rolled-back run,
the time of the rollback.

`canopy intelligence rollback <run_id>` undoes one applied run completely: every
lifecycle it changed goes back to its recorded value, the edges it inserted are
removed, and the nodes it created are deleted, all in one transaction. The run then
reads `rolled_back` in the log. It refuses, changing nothing, when the run is
unknown, already rolled back, or not `applied`. It also refuses, naming the later
run, when a later applied run of the same project touched a node or edge this run
touched; roll that later run back first. A later run on other nodes does not block it.

`intelligence_get_context` at scope `light` returns knowledge in a pinned order: the
top 20 active facts and the top 20 active patterns of the project, ranked by hits in
the last 30 days, then most recent update, then id. The order is stored when it is
first needed and again after each applied maintenance run, and is otherwise kept as
stored, so new queries do not reshuffle it and the prompt cache stays warm. A pinned
node that is no longer active is skipped; the rest keep their order.

`canopy intelligence refresh-light-cache --project <hash>` recomputes that order now.
It is the only other way to re-rank it.

The pipeline also starts on its own when at least `maintenance.volume_threshold`
(default 50) nodes of a project changed since its last run, or when one node
changed and seven days passed since that run. A project that has never run starts
on the volume alone. Automatic runs need both the `gardener` (planner) and the
`gardener_review` (reviewer) capabilities to resolve to a configured harness or
crew, and the automatic pass switched on (`[maintenance].enabled`, or, while that key
is not written, `gardener.enabled` not set to false; see [Gardener](#gardener)); without
them no automatic run starts and nothing is recorded. Set
`maintenance.enabled = false` in `config.toml` to stop automatic runs; the manual
command still runs.

## Missions

Read-only listing of the 24 gamification missions (see [TUI](tui.md#gamification)),
served from the local database — no daemon required.

| Command | Description |
|---|---|
| `canopy missions` | List every mission: icon, title, category, `unlocked <date>` or `locked: <challenge>`, plus `N / 24 unlocked` |
| `canopy missions --json` | Print the same report as one JSON object (`unlocked`, `total`, `missions` with `id`, `title`, `icon`, `category`, `challenge`, `unlocked_at` as RFC 3339 UTC or null) |

<!-- RETIRED-VOCAB-BEGIN: `loop_lag_ms` below is a live metric key (event-loop lag), not the retired `loop:` attribution — the guard regex cannot tell the prefix apart, so this section is exempt. -->

## Metrics

Read-only host usage history from `~/.canopy/metrics/` — no daemon required.
A missing directory, a missing day file and a malformed line (a power-off can
leave a truncated last line) never fail: an empty window prints
"no samples in this window" (with `--json`, the same shape with an empty
`samples` array).

| Command | Description |
|---|---|
| `canopy metrics host` | Summary of the last hour: samples count, and for `cpu_usage`, `memory_used_mb`, `swap_used_mb`, `load1`, `daemon_cpu`, `daemon_rss_mb`, `running_nodes` and `loop_lag_ms` the average, p95 and maximum with the time of the maximum; the highest `cpu_temperature_c` when present; the three process names most often seen in `top_procs` with their share of samples |
| `canopy metrics host --since 6h --until <RFC3339>` | Summary of a window (`--since` is an RFC 3339 instant or a duration like `30m`, `6h`, `1d` before `--until`, which defaults to now) |
| `canopy metrics host --json` | The same report as one JSON object: `window` holds the resolved `since`/`until` instants and the sample count, `summary` holds per-key `{avg, p95, max, max_at}` plus `temp_max` and `top_procs`, and `samples` holds the raw lines of the window |
| `canopy metrics host --json --no-samples` | JSON without the `samples` array |
| `canopy metrics host --at <RFC3339>` | Samples within 60 seconds of the instant, each with its `top_procs` — what the machine was doing at that minute |

Examples:

```sh
canopy metrics host --since 6h
canopy metrics host --at 2026-03-02T11:32:00+00:00
```

### Graph metrics

Read-only graph run metrics from the daemon's graph surface (no SQLite access
from the CLI). The window filters on `started_at`; a run still `running` counts
in `running` and is excluded from durations.

| Command | Description |
|---|---|
| `canopy metrics graphs` | Run, pass/fail, and duration metrics for the last 7 days, grouped by graph |
| `canopy metrics graphs --since <duration\|RFC3339>` | Window start (`7d`, `30m`, `6h`, `1d`, or an RFC 3339 instant). Defaults to `7d` |
| `canopy metrics graphs --graph <name\|id>` | Narrow to one graph (exact id, unambiguous prefix, or exact name) |
| `canopy metrics graphs --by <graph\|node\|model>` | Group by `graph` (default), `node` (`<graph>/<node>`), or `model` (`<platform>/<model>`; a missing platform or model renders as `unknown`) |
| `canopy metrics graphs --json` | Print `{window:{since,until}, by, groups:[{key,runs,passed,failed,interrupted,waiting,error,running,pass_rate,duration_s:{avg,p95,max}}]}` |

`pass_rate` is `passed / (passed+failed+interrupted+error)`, or `null` when no
runs completed. Durations use integer seconds; `p95` is nearest-rank.

```sh
canopy metrics graphs --since 30d --by node
canopy metrics graphs --graph my-graph --by model --json
```

<!-- RETIRED-VOCAB-END -->

### Harness metrics

Read-only harness launch counts from `~/.canopy/usage.toml` (no daemon
required, writes nothing). One row per harness in the file — the union of
the `[counts]` and `[last_used]` tables — sorted by launch count descending
with ties broken by harness name ascending. `launches` is `0` when the key
is only in `[last_used]`; `last_used` is null when never recorded.
`first_run_at` is null when unset, and `missions` holds the `unlocked` /
`total` mission counts from the same source as `canopy missions`.

| Command | Description |
|---|---|
| `canopy metrics harnesses` | Table of `HARNESS`, `LAUNCHES` and `LAST_USED` (`never` when unrecorded), then `first run: <ts\|unknown>` and `<unlocked> / <total> unlocked` |
| `canopy metrics harnesses --json` | Print `{harnesses:[{harness,launches,last_used}],first_run_at,missions:{unlocked,total}}` |

```sh
canopy metrics harnesses
canopy metrics harnesses --json
```

## Spec backlog

| Command | Description |
|---|---|
| `canopy spec create --name <name> --description <text>` | Create a standalone spec (a backlog item) |
| `canopy spec create ... --workdir <path>` | Tag the new spec with a workdir, for backlog filtering. Omitting it draws the code from the empty-workdir counter (and the CLI prints a `no workdir: ...` line); setting or changing the workdir on an unbound spec that has no run re-codes it from the new workdir's counter (the old number is never reused) so the code is final before queueing |
| `canopy spec create ... --spec-type <type>` | Set the Conventional Commits type (`feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `revert`). Optional — when omitted and the name is a conventional title, the type and scope are parsed from the name. The same parsing applies when a `spec_edit update` (or `graph_edit update_spec`) name is a conventional title: the stored name is the subject alone, an explicit type/scope wins, and the code never changes on a type change through the name. A subject that is empty, multi-line, or itself begins with a conventional header (the repeated `fix(tui): fix(tui): ...` prefix) is refused, naming the corrected subject |
| `canopy spec create ... --spec-scope <scope>` | Set the optional scope (e.g. `tui`). Part of the deterministic commit message |
| `canopy spec create ... --queue <queue-id>` | Also append the new spec to an existing queue |
| `canopy spec create ... --queue <queue-id> --group <group>` | Add it to the queue within a context group |
| `canopy spec complete <spec-id> --reason <text>` | Mark a standalone spec as completed |
| `canopy spec skip <spec-id> --reason <text>` | Mark a standalone spec as skipped |
| `canopy spec reopen <spec-id> --reason <text>` | Reopen a completed/skipped spec back to pending |
| `canopy spec notes <spec-id>` | Print every spec note of a spec, newest first, with its owner, last update and body (see [Spec notes](graphs-execution.md#spec-notes)) |

## Availability roster

| Command | Description |
|---|---|
| `canopy roster list [--platform <platform>]` | List roster entries with their effective state now |
| `canopy roster set <platform> [<model_pattern>] --unavailable [--reason <text>] [--until <rfc3339>]` | Declare a platform/model pair unavailable; `until` must be a future RFC 3339 UTC instant |
| `canopy roster set <platform> [<model_pattern>] --available` | Declare it available |
| `canopy roster clear <platform> [<model_pattern>]` | Delete one entry (idempotent) |
| `canopy roster check <platform> [<model>]` | Show the effective availability of one pair |

Omitting `<model_pattern>` addresses every model of the platform; a pattern
ending in `*` (e.g. `opencode-go/*`) addresses a prefix. The engine skips
effectively-unavailable members at dispatch and blocks a single unavailable
agent node or hook — it never edits a graph.

## Named mutexes

| Command | Description |
|---|---|
| `canopy mutex list [--json]` | List granted mutex leases and queued waiters (FIFO); `--json` prints the raw MCP shape |

## Crews

| Command | Description |
|---|---|
| `canopy crew list` | List every crew with its version, members and binding counts |
| `canopy crew show <name>` | Show one crew and every binding of it |
| `canopy crew create <name> --from-ensemble <id> [--description <text>]` | Create a crew seeded from an ensemble's current members |
| `canopy crew delete <name>` | Delete a crew (refused while any ensemble, node or hook binds it) |
| `canopy crew model set <name> <platform> [<model>]` | Create or replace a named model entry; every crew member tracking it is rewritten to the entry's pair |
| `canopy crew model list` | List every named model entry with the crews referencing it |
| `canopy crew model delete <name>` | Delete a named model entry (refused while any crew references it) |
| `canopy crew resolve --consumer <spec_review\|help\|gardener\|gardener_review>` | Show what one internal capability effectively runs. `spec_review` and `gardener` first print their crew's base plus the consumer's override, every value labelled `base`, `override` or `default`; all four then print an `internal_model:` block with `harness`, `model`, `crew`, `mode`, `min_pass`, `timeout_secs` and `enabled`, each with its source |

A crew is a named, ordered member list ensembles and agent nodes/hooks bind
to; member editing is MCP/TUI only (see
[MCP tools](mcp-tools.md)). A model entry names a `platform`/`model` pair
once so crews can track it by `model_ref` instead of repeating it: changing
the entry is one edit that reaches every tracking crew and, through the
usual version sync, every bound ensemble. A crew can also include other
crews by name (composition is managed through the MCP `crew` tool's
`includes` field; `get`/`show` report the effective `members` with `from`
plus `own_members` and `includes`), and `delete` is additionally refused
while another crew includes the crew. Each consumer (`spec_review`,
`gardener`) can specialize its crew without copying it through
`[spec_review.crew_override]` / `[gardener.crew_override]` in
`config.toml`: `model` swaps every member's model, `timeout_minutes` and
the `infra_*` keys override per-member budgets (`0` means keep the base),
and `[[...crew_override.add_members]]` tables append extra members
(hand-edit only); `crew resolve` shows the effective result. An invalid
override (unknown `model_ref`, malformed member) is refused at
`config set` time, never at execution.

## Sessions

| Command | Description |
|---|---|
| `canopy session rename <id-or-name> <new-name>` | Rename a live interactive session (via the running daemon, or the local database when the daemon is offline). `new-name` must be 1–32 chars of lowercase `a-z`, digits, or `-`, and not held by another live session; prints `<old_name> -> <new_name>` |
| `canopy session set-conversation <id-or-name> <conversation_id>` | Set the harness conversation id of a stored interactive session (including non-live sessions; via the running daemon, or the local database when the daemon is offline). For `claude`, `conversation_id` must be a valid UUID on disk (any non-empty whitespace-free id for other CLIs); prints `<name>: <old or none> -> <new>`. On a live `claude` or `antigravity` session the running process stays the source of truth: the daemon re-syncs the stored id from the process about once a minute, so a manual change is overwritten while the session is alive |

## Shelf

| Command | Description |
|---|---|
| `canopy shelf list [--json]` | List every shelf file (the host shelf plus every session's), newest first, through the daemon; each line starts with the local arrival time (`HH:MM`); `--json` prints the items with their file ids |
| `canopy shelf open <file_id>` | Open one shelf file with the system viewer, via the daemon; marks the file seen, unless run inside a Canopy session |
| `canopy shelf delete <file_id>...` | Permanently delete one or more shelf files through the daemon, printing one line per id; never prompts, and a missing or invalid id does not stop the others |
| `canopy shelf delete --all <session> [--yes]` | Permanently delete every shelf file of `<session>` (`host` for the host shelf) after confirmation; `--yes` skips the prompt and is required when there is no interactive terminal |

All subcommands go through the running daemon over the session-protocol
WebSocket — the CLI never writes the shelf itself. `file_id` is the
16-lowercase-hex id printed by `canopy shelf list --json`.

## Remote

| Command | Description |
|---|---|
| `canopy remote login` | Sign in to GitHub with the OAuth device flow (identity only, no scopes) |
| `canopy remote logout` | Delete the stored GitHub identity |
| `canopy remote status [--json]` | Show the sign-in state, whether remote is enabled, the relay URL, the STUN fallback (`stun_fallback:`, the configured URL or `none`), the relay phase (`relay:`), the last relay error and reconnect time, and a `config invalid, ...; config.toml: <reason>` line while `config.toml` fails to parse (the last valid config stays live, and `enabled`/`relay_url` show those effective values); `--json` prints `{signed_in, login, enabled, relay_url, stun_fallback, relay, last_error, last_reconnect}` plus `config_fault` when invalid (`stun_fallback` is `null` when no fallback is configured; `relay` is the daemon's live phase when it answers, else a local fallback; `last_error`/`last_reconnect` are `null` when unrecorded; `config_fault` is omitted while the file parses; a successful reconnect clears `last_error`) |
| `canopy remote on [--yes]` / `off` | Turn the relay connection on or off (`[remote] enabled`); the daemon picks the change up without a restart. `on` goes through the running daemon and asks `Type 'yes' to confirm` unless `--yes` is passed (for scripts); `off` stays local |
| `canopy remote pair [--yes]` | Create a one-time code, print it with its `<relay_url>/pair#<code>` link and expiry, and draw the link as a terminal QR code. Refuses with the fix (exit 1, no code) while signed out, while remote is off, or while the relay is not connected. Asks `Type 'yes' to confirm` unless `--yes` is passed |
| `canopy remote devices [--json]` | List paired browsers (`id`, `label`, `paired_at`, `last_seen`) |
| `canopy remote revoke <device_id> [--yes]` | Delete a paired browser and close its live connection at once, deleting its push subscription too. Asks `Type 'yes' to confirm` unless `--yes` is passed |
| `canopy remote disconnect <device_id>` | Close a paired browser's live connection at once, keeping the pairing so it may reconnect |
| `canopy remote invite <login> [--days N]` | Issue a guest invite code for a GitHub login, printed once with its guest link and expiry (default 7 days; stored as a hash only). The first device to redeem it is bound to the invite and can reconnect with it until it expires or is revoked |
| `canopy remote invites [--json]` | List guest invites (`login`, expiry, `live`/`used`/`expired`) |
| `canopy remote uninvite <code-or-login>` | Revoke one invite by code, or every live invite by login |
| `canopy remote trust-add <login> [--all] [--session <name>]... [--upload] [--write] [--write-session <name>]... [--yes]` | Trust a guest with every session (`--all`) or the named `--session` ones; `--upload` allows uploads into them. Without a write flag the guest is view-only (an existing guest keeps its stored permissions); `--write` grants write on every granted session and each `--write-session` on one. Asks `Type 'yes' to confirm` unless `--yes` is passed |
| `canopy remote forward <port> \| --list \| --close <port>` | Enter a host-local port (`127.0.0.1`) into the phone tunnel forward list (`<port>` must be 1024..=65535 and listen on `127.0.0.1` now, same allow rules as `tunnel_open` (at most four per host) via the daemon); `--list` shows the union of CLI and session forwards, `--close` drops one from both. Owner-only; the daemon holds CLI forwards in memory (never persisted) and idle ones close with `tunnel_closed` after 15 minutes |
| `canopy remote mcp token create --label <name> --scopes read[,orchestrate][,workspace] [--ttl <duration>] [--allow-workspace-risk]` | Create a scoped Remote MCP bearer token (256-bit secret, printed once). `workspace` lets a cloud agent run shell commands, read and edit files in one registered project, unsandboxed under your account; it requires `--allow-workspace-risk`, which prints a risk banner, and is never granted by default. Tokens with only `read` or `orchestrate` get `scope_denied` on the `workspace` tool. `--ttl` takes `30m`, `2h`, `24h` or `30d` (default `30d`; minimum `5m`, maximum `90d`); a token of 24 hours or less prints a short-lived hint. `--ttl-days N` is a hidden alias for `--ttl Nd`. Refuses while signed out (``not signed in: run `canopy remote login` first, then create the token again``) and when 100 tokens are already active. Only the SHA-256 hash, the `token_id`, the scopes and the expiry are stored. `orchestrate` lets the caller make your local agents work: treat it like access to the machine |
| `canopy remote mcp token list` | List Remote MCP tokens with their `token_id`, `origin` (`cli` or `oauth`), label or client, scopes, `expires_at` and status (`active`, `expired` or `revoked`); never shows a secret |
| `canopy remote mcp token revoke <token_id>` | Revoke a token. This host refuses it at once; the running daemon sends `mcp_token_revoke` to the relay within about a second while remote is on and connected |
| `canopy remote mcp token revoke --all` | Revoke every active token of both origins (`cli` and `oauth`). This host refuses them at once; the running daemon sends each `mcp_token_revoke` to the relay within about a second |
| `canopy remote mcp workspace approve <approval_id>` / `reject <approval_id>` | Decide one parked `workspace` `exec` by the `approval_id` the tool returned as `pending_approval`. An approval runs its command once, when the token retries. Logged in the project's activity log |
| `canopy remote mcp workspace trust <token_id> --project <path> --minutes N` | Turn trust mode on for one token in one registered project: its `exec` runs without asking until the window ends. At most 240 minutes, and never past the token's expiry. Logged |
| `canopy remote mcp workspace untrust <token_id> --project <path>` | End trust mode early for that token and project. Logged |
| `canopy remote mcp autoconnect on\|off\|status` | Set `remote.mcp_autoconnect` (default off). When on, the daemon keeps the relay connection (`/ws/host`) open for Remote MCP without a QR session, reconnecting with backoff from 1 s to 60 s and re-sending the token set on each reconnect. Still needs a stored sign-in; `status` says `waiting for sign-in` until then. While it is on, `canopy remote off` does not drop the relay socket: turn autoconnect off too |
| `canopy remote mcp oauth off\|status\|<scopes>` | Set `remote.mcp_oauth`, the scopes an OAuth grant from the relay may use on this computer: a comma-separated list of `read` and `orchestrate` (for example `read,orchestrate`). Off by default: with it off, every OAuth call is refused with status 403 and a JSON-RPC error that names this command. A grant uses only the scopes it holds that this list also has. An unknown scope is refused, naming `read` and `orchestrate`. `status` prints the valid scopes of the setting, then each live OAuth grant with the scopes that really apply to it. Tokens created on this computer are not affected. See `docs/network-and-privacy.md` |

The same actions live in the TUI: `F1`, then `5` opens the hub's **Remote**
tab — GitHub sign-in with the device flow, the relay switch and phase,
pairing with a QR overlay, and disconnecting and revoking devices ([TUI](tui.md)).

### Pairing a browser

Pairing turns a browser into a revocable device of this host. The code is
ten Crockford base32 characters shown as `XXXXX-XXXXX`, works once for ten
minutes, and is burned after one success or five failed code checks. One
code is live per host: `canopy remote pair` replaces the previous one, and
the old code stops working at once. Case, spaces and dashes do not matter
when the code is typed, `I`/`L` are read as `1` and `O` as `0`.

`canopy remote pair` prints the code, the link and the expiry time, then
the link as a terminal QR code:

```text
Pairing code: 7K3QH-M9P2X
Link: https://remote.univerlab.org/pair#7K3QH-M9P2X
Expires: 2026-10-28 15:04:05 UTC
<the link as a QR code, drawn with half blocks>
```

The browser opens that link and exchanges long-term P-256 public keys with
this host, authenticated by the code, so later connections need no code
and the relay never learns anything that lets it impersonate either side.
The exchange rides the daemon's relay connection, so pairing completes
only while the daemon is running, `remote status` shows a login, and
remote is on. `canopy remote pair` refuses before minting a code that
could not work: `not signed in: run 'canopy remote login'` while signed
out, `remote is off: run 'canopy remote on'` while remote is off, and
`remote is on but not connected to the relay yet (state: <state>); wait a few seconds and retry, or check 'canopy remote status'`
while the relay is not connected — each names its fix and writes no
pairing row. A failed exchange tells the browser only `no_code`,
`expired` or `bad_code`: run `canopy remote pair` again for a fresh code.
A guest browser — one signed in as a GitHub login other than the owner's —
pairs only while that login holds a trust grant (add one from the TUI
Remote tab with `t`); without it
the exchange fails as `bad_code`, so trust the profile before handing out
the code.

`canopy remote devices [--json]` prints `id`, `label`, `paired_at` and
`last_seen` (`never` when the registry has no time), one line per device
or as a JSON array; `no paired devices` when there are none. `canopy
remote revoke <device_id>` deletes the device and closes its live
connection at once, printing `revoked <device_id>` followed by `closed 1
live connection` (`no live connection` when nothing was live), and refuses
an unknown id with `no paired device with id <device_id>`. The relay is
told the device was removed (see [What the relay
receives](network-and-privacy.md)), so it can revoke that device's TURN
credentials; while the relay link is down the notice waits for the next
connection. `canopy
remote disconnect <device_id>` closes the live connection the same way
but keeps the pairing, printing `disconnected <device_id>` and refusing
an unknown id the same way. `pair`, `on` and `revoke` ask
`Type 'yes' to confirm` first — pass `--yes` in scripts, where stdin is
not a terminal and the command refuses without it. All three go through
the running daemon, so when it is down they fail with `the daemon is not
running: start it with 'canopy daemon start'` and there is no local
fallback. Re-pairing the
same browser updates its label, `paired_at` and `last_seen` instead of
adding a row.

The host key lives in `~/.canopy/remote/host_key` (PKCS#8 DER, mode 0600)
and `host_id` is the first 16 hex chars of SHA-256 over its public key;
the live code and its derived key sit in `~/.canopy/remote/pairing.json`
(mode 0600, removed once the code is used, refused as expired, or burned —
deleting it cancels the code). Paired browsers are recorded in the
`remote_devices` table and identified by the first 16 hex chars of SHA-256
over their own key.

### Inviting a guest

A guest has no paired device, so it cannot pair: the host hands it an
invite code instead. The code has two parts joined by a dot: the door,
`CNR-` plus 16 Crockford base32 characters (80-bit random), and a binding
secret of 26 Crockford symbols (130-bit random). The first device to
redeem the code is bound to the invite, which lives 7 days unless
`--days N` says otherwise (at least 1 day).
`canopy remote invite <login>` needs a signed-in host, resolves the login
to its GitHub uid, stores only the door's SHA256 hash plus the secret, and
prints the code once with the guest link and its expiry:

```text
Invite code for octocat: CNR-7K3Q-HM9P-2XAB-CDEF.ABCDABCDABCDABCDABCDABCDAB
Guest link: https://remote.univerlab.org/g/1001/76805a63a6980c18#invite=CNR-7K3Q-HM9P-2XAB-CDEF.ABCDABCDABCDABCDABCDABCDAB
Expires: 2026-11-11 15:04:05 UTC
Send octocat the link: the first device to redeem it keeps access until the invite expires or is revoked.
```

The link is `<relay_url>/g/<owner_uid>/<host_id>#invite=<code>`: the
signed-in owner's GitHub uid names the room, this host's id names the
host, and the code rides the fragment, which the browser never sends to
the relay or in a `Referer`. Send it to the guest yourself (v1 has no
delivery). The guest page signs the guest in with GitHub, keeps the code
for that tab only, strips it from the address bar, sends the door to the
relay's guest door and keeps the secret for its redeeming offer; a guest
who got only the code opens `<relay_url>/g/<owner_uid>/<host_id>` and
types the whole code, dot and secret included, into the form there.
The door alone opens nothing: without the secret no key can bind.
A host with no host key yet (never paired or connected) prints the code
with a hint instead of the link: turn remote on, let the daemon connect,
and invite again. A note follows when remote is off, or when the login
holds no trust grant: the code alone does not admit the guest, the login
must also hold one (add it from the TUI Remote tab with `t`),
or its offer is refused. The host publishes
only door hashes to the room. The first accepted guest offer binds every
live invite for that login to the redeeming device and forgets its secret, so
a shared code cannot bind a second device. The bound invite stays live: the
same device reconnects after a reload or a dropped connection without a fresh
invite, until the invite expires or you revoke it, and then the next offer is
refused.
Guests from before guest keys existed have no key on file: their next
offer is refused, and they need a fresh invite after upgrading. An invite
already redeemed before bound invites existed stays spent, so that guest
needs a fresh invite as well.
`canopy remote invites [--json]` lists each invite's login, expiry and
`live`/`used`/`expired` state (`no invites` when there are none), and
`canopy remote uninvite <code-or-login>` revokes one code or every live
invite for a login, refusing with `no live invite for <target>` when there
is nothing to revoke. A typed code ignores case, dashes and spaces, reads
`I`/`L` as `1` and `O` as `0`, and may drop the `CNR-` prefix — but it must
include the part after the dot, or the guest cannot bind its key.

Logins resolve to uids through `https://api.github.com/users/<login>`,
both for `canopy remote invite` and for the daemon's guest allowlist. As a
test hook for a local sandbox with a mock GitHub, `CANOPY_GITHUB_API`
replaces that base, but only when it is a local `http://` origin
(`http://127.0.0.1[:port]` or `http://[::1][:port]`, no path); any other
value is ignored with a warning, so the host's GitHub token never leaves
the machine through it. Set it for both the CLI and the daemon.

### Guest sessions and the relay

A guest without a registered key is refused: every offer from a login
with no key on file reads `bad_signature` unless it redeems a live invite
of that login with a valid binding proof (see below). Trusting a login
from before key binding existed leaves it keyless, so its next offer is
refused until it redeems a fresh invite. A guest that registered a key at
invite redemption is verified by signature on every offer — ECDSA P-256
over SHA-256, the same crypto as the device path — and only while one of
that login's invites stays bound and live: expiry or revocation refuses
the next offer even though the key stays on file. The relay cannot
impersonate it: a missing, malformed or invalid signature refuses the
offer as `bad_signature`, and an offer timestamp more than 120 seconds
off refuses as `stale`. This signature check is skipped only for a
redeeming offer that carries a valid binding proof for a fresh live
invite (see below), which replaces the stored key — so a guest joining
from a new browser needs one fresh invite from the owner, not a
remove-and-re-trust. Registration binds the key only when the redeeming
offer proves it holds the invite's binding secret (a MAC the relay cannot
forge, since the secret never reaches the relay) plus a signature proving
possession of the matching private key; a public key without a valid
binding MAC binds nothing, and the host stores the key only then. The
replaced browser's key, and any unknown key without a fresh invite, stay
refused as `bad_signature`. Forgetting the login (from the
Remote tab) deletes the trust row and the key with it, so re-trusting a
login starts keyless again.

### The guest offer wire contract

A guest `offer` carries `login`, `uid`, `ts`, `sdp` and `sig` like a device
offer, plus `pubkey` (the guest's P-256 public key, standard-base64 SPKI
DER) and `bind` on its redeeming offer. `bind` is the standard-base64
HMAC-SHA256 whose key is the UTF-8 bytes of the 26-symbol binding secret
in canonical uppercase, and whose message is these lines joined by `\n`,
with no trailing newline:

```text
canopy-guest-bind-v1
<host id>
<normalized login>
<uid in decimal>
<ts string exactly as sent>
<SDP exactly as sent>
<pubkey string exactly as sent>
```

Worked example: secret `ABCDABCDABCDABCDABCDABCDAB`, host
`76805a63a6980c18`, login `octocat`, uid `7`, ts `"1800000000"`, SDP
`v=0`, pubkey `c3BpaS1leGFtcGxl` — the message above with those lines
MACs to `+oZj1BxazuIcAEQ5iXFlw5dGbAmxpbkGYfzrIrNxTZo=`. The host test
asserts this byte for byte, so the guest page can reproduce it exactly.
A `pubkey` without a valid `bind` binds nothing: the offer is refused as
`bad_signature` and binds no invite. A `pubkey` with a valid `bind` for a
fresh live invite replaces any stored key for that login, so the new
browser binds and the previous browser's key stops verifying.

### The relay connection

With `remote on` and a stored identity, the daemon keeps one WebSocket to
`<relay_url>/ws/host`, carrying the GitHub token and this host's id and
label, and answers the pairing frames the relay forwards to it. The label
is truncated to 64 characters and percent-encoded for the handshake header
(`café-ß` travels as `caf%C3%A9-%C3%9F`), so a non-ASCII or long label can
never wedge the connection; `config set remote.host_label` refuses labels
with control characters and labels that are blank but non-empty. The host
sends a protocol Ping every 20 seconds and declares the socket dead when
nothing comes back — no Pong, no frame — for 45 seconds, so a dead relay
link is noticed within a minute instead of leaving the relay listing the
host as online. A dropped socket is retried after one second, doubling to
sixty seconds, with jitter; a socket that stayed up for five seconds or
more counts as healthy, so its drop restarts the delay at one second.
`canopy remote off` closes the socket and every live connection within a
second, and `on` reconnects within a second — neither needs a daemon
restart. If the relay answers HTTP 401, the
daemon logs once `github token rejected: run
canopy remote login` for the first refusal (see `canopy daemon logs`) and retries that token
every ten minutes, without limit, while remote stays enabled and the user
stays signed in; a fresh `canopy remote
login` is used at once, without waiting for the retry. If the relay answers HTTP 400, the daemon
stops retrying that label, records `relay rejected the handshake: HTTP 400
<reason>` for `remote status` (the Remote tab reads `relay rejected: see
remote status`), and waits: fixing the label reconnects without a restart.
A `remote.relay_url` with a plain `http://` or `ws://` scheme for any host
but `localhost`, `127.x`, or `::1` is never dialed: `canopy config set`
refuses it with `remote.relay_url must use https; plain http is allowed
only for localhost`, and an already stored bad value keeps the relay
`connecting` with that message as the last error in `remote status` until
the URL is fixed.
Behind a corporate proxy the daemon tunnels the socket with an HTTP `CONNECT`:
`ws://` relays read `HTTP_PROXY`, `wss://` relays read `HTTPS_PROXY`
(uppercase wins over lowercase, empty counts as unset, `ALL_PROXY` is the
fallback for both), and destinations matching `NO_PROXY`/`no_proxy` dial
direct — an
exact host, a domain suffix with or without a leading dot, an IP literal or
CIDR range, or `*` for everything. It authenticates with the proxy URL's
userinfo when present; without any of them the dial is direct. A proxy URL
it cannot parse is a retryable relay error in `remote status`, never a
silent direct dial. Every wait on a silent relay, proxy, or handshake is
bounded and abandoned instead of hanging: the overall dial gives up after
20 seconds; through a proxy, TCP connect gives up after 10 seconds, the
`CONNECT` write after 5 seconds, reading the `CONNECT` status after 10
seconds, and the TLS/WebSocket upgrade after 15 seconds; sending an
outbound relay frame gives up after 15 seconds. Each timeout is treated
as a transient failure and retried with the same exponential backoff (1
second doubling to 60 seconds with jitter). A healthy idle session socket
stays open as long as pings are answered.

Remote control is owner-only: the relay admits only hosts signed in with
the same GitHub account. `login` prints the device URL and the code to
enter (`Open https://github.com/login/device and enter <user_code>`, plus
the full verification URL when GitHub returns one), then polls GitHub at
the interval it asks for — `slow_down` adds five seconds, an expired or
denied code stops with a one-line message — and ends with `Signed in to
GitHub as <login>.` Each HTTP request to GitHub (device code, token poll,
and user lookup) times out after 15 seconds if the server stays silent. It stores `{token, login, id}` in
`~/.canopy/remote/github.json` (mode 0600, directory 0700); the token never
appears in logs, errors, or status output. `logout` deletes that file and
succeeds when it is already gone, printing `live connections close within
a second while the daemon runs` — the daemon's reaper closes every live
peer once the identity is gone. `status` prints `login: <login>` (or
`not signed in`), `enabled: …`, `relay_url: …`, and — once the daemon has
recorded them — `last_reconnect: <RFC 3339>` and `last_error: <message>`,
so a dropped relay link is visible without reading the daemon log; the
next successful reconnect clears `last_error` again.

### A paired browser's connection

The relay only carries signaling. A paired browser sends a signed WebRTC
offer through it; the host verifies the signature against
`remote_devices` and refuses `unknown_device`, `stale` (over 120 seconds
off), `bad_signature` or `forbidden` (paired, but its login holds no
grant), then answers with a signature of its own. Both
signatures cover the SDP, so the DTLS fingerprints are pinned end to end
and neither the relay nor a TURN server can read or impersonate the
session. Nothing but those signaling bodies reaches the relay. If a peer
stays silent during WebRTC negotiation or a channel/ICE operation, that
wait fails after 10 seconds rather than stalling the host. Local tunnel
connects fail after 5 seconds and stalled tunnel writes or reads after
30 seconds; a stalled shelf download fails after 30 seconds with an
internal error and releases its transfer slot.

After the answer, each side trickles ICE candidates through the relay in
the object form, and the host tags every trickled candidate — to an owner
device or a guest, on both initial offers and ICE restarts — with the
offer's `m=application` data-section `sdpMid` and `sdpMLineIndex` (falling
back to the decimal string of `sdpMLineIndex` when `a=mid:` is absent, or
`"0"` and `0` when no `m=application` section is present):

```json
{"t": "ice", "candidate": {"candidate": "candidate:1 1 UDP 1694498815 203.0.113.7 5000 typ host", "sdpMid": "0", "sdpMLineIndex": 0}}
```

For incoming candidates, `sdpMid` and `sdpMLineIndex` are present only when
the sender knows them.
The host still accepts the legacy bare string
`{"t": "ice", "candidate": "<candidate-attribute>"}` from older browsers,
and reads the mids into the peer connection when an object names them, so
a browser behind NAT, TURN or a mobile network connects like one on the
LAN. A body with no candidate — the key missing, `null`, or another
shape — is logged and ignored, and the connection stays up.

The host binds only the wildcard UDP socket (`0.0.0.0:0`) and never sends
local candidates on `127.0.0.0/8`, `::1`, link-local (`169.254.0.0/16`,
`fe80::/10`), WSL2's internal `10.255.255.254`, or their IPv4-mapped IPv6
forms: they are stripped from answer and ICE-restart SDPs and dropped before
trickling. LAN host, server-reflexive, relay, and non-literal candidates
(such as mDNS) are still sent.

Before answering an offer or an ICE restart, the host waits up to 2 seconds
for ICE candidates instead of a fixed delay: it answers as soon as at least
one usable (non-excluded) `srflx` candidate is gathered — plus at least one
usable `relay` candidate when a UDP `turn:` server is configured (omitted
`transport=` or `transport=udp`, excluding `turns:` and `transport=tcp`) —
or when ICE gathering completes, or when the 2-second cap (including ICE DNS
resolution time on the initial answer) expires, whichever comes first.
Candidates arriving after the answer SDP is read continue to trickle as
`ice` frames carrying `sdpMid` and `sdpMLineIndex`.

When building the peer connection for an offer, non-TLS `stun:` and `turn:`
hostnames are resolved concurrently up front with a 1-second timeout per
lookup and rewritten to IP literals (preserving scheme, port, and query
parameters; `stun:` emits one IPv4 and one bracketed IPv6 literal when
available, and `turn:` prefers IPv4 while passing IPv6-only hostnames
through untouched). Already-literal IPs and `stuns:`/`turns:` URLs pass
through untouched. A hostname that fails to resolve within 1 second is
dropped (along with any server left with no URLs) so it cannot stall
negotiation on reachable servers. Late TURN servers merged into an
already-live connection are resolved the same way before deduplicating and
merging.

For TURN, the host caches a credential with a positive stated lifetime in
memory and renews it in the background at two thirds of that lifetime
(retrying failed renewals from 1 second up to 1 minute, and stopping on
logout, remote off, or a relay URL or identity change). An offer waits at
most 3 seconds for a fresh credential and shares one `/turn` request with
any concurrent offer; on timeout or failure, it answers with the last
cached credential (even if expired) plus `remote.stun_fallback`, or
`remote.stun_fallback` alone (or direct candidates when empty). A fetch
that finishes after the answer is stored for the next offers and added to
the live connection unless the link is already down.

If an attempt closes before its data channel opens, the daemon writes one
info-level summary line to its existing log (`canopy daemon logs`) — no new
log file or setting is added:

```text
remote: attempt failed offer_to_answer_ms=<ms|none> answer_to_close_ms=<ms|none> local=host(v4=<n>,v6=<n>),srflx(v4=<n>,v6=<n>),relay(v4=<n>,v6=<n>),other=<n> remote=host(v4=<n>,v6=<n>),srflx(v4=<n>,v6=<n>),relay(v4=<n>,v6=<n>),other=<n> local_sent=<n> local_dropped=<n> remote_failed=<n> pairs_tried=<n> pair_changes=<n> pair_selected=<local/remote|none> remote_early_kept=<n> remote_early_lost=<n> remote_after_close=<n> local_in_grace=<n> local_after_grace=<n> in_answer=host(<n>),srflx(<n>),relay(<n>) trickled=host(<n>),srflx(<n>),relay(<n>) last_local_ms=<ms|none> reason="<ended>"
```

The line never contains IP addresses, ports, ICE ufrags or passwords, TURN
credentials, or device ids: candidates appear only as type and address-family
counts (`other` sums unrecognized types and candidates without a literal IPv4
or IPv6 address), and `pair_selected` contains only sanitized type tokens
(`host`, `srflx`, `prflx`, `relay`, `other`) as `<local>/<remote>` or `none`.
Attempts whose data channel opened emit none of this line and keep the
existing `remote: device <device_id> disconnected: <reason>` line instead,
with `pair_changes=<n> pair_selected=<local/remote|none>` appended.

- `offer_to_answer_ms` / `answer_to_close_ms`: milliseconds from offer
  verification to sending the answer, and from sending the answer to close
  (`none` when either timestamp is missing, such as when sending the answer
  failed).
- `local` / `remote`: local candidates created and remote candidates received,
  by type and family.
- `local_sent` / `local_dropped`: usable local candidates delivered to the device
  (both answer-SDP candidates when the answer sends successfully and trickled
  candidates) and local candidates dropped (excluded unreachable addresses —
  `127.0.0.0/8`, `::1`, link-local `169.254.0.0/16` and `fe80::/10`, WSL2's
  internal `10.255.255.254`, and their IPv4-mapped IPv6 forms — unsignallable
  candidates, a full or closed event queue, a failed trickle send, or usable
  candidates in an answer whose send failed).
- `remote_failed`: remote candidates refused, rejected, or timed out by the
  stack.
- `pairs_tried` / `pair_selected`: candidate pairs with connectivity-check
  activity (nominated, request sent, or response received) and the selected
  pair types from the ICE transport (the pair actually in use), falling back
  to the nominated stats entry from the peer connection's `get_stats`
  report when the transport has none yet (bounded to 2 seconds; reports
  `0` and `none` on timeout).
- `pair_changes`: how many times the selected pair changed while the attempt
  ran, sampled five times a second from the ICE transport with one last
  sample at disconnect (the first selection from `none` sets the pair
  without counting; a repeat changes nothing). Pairs compare by candidate
  identity, so a move between two pairs of the same types still counts.
  Reported on the failed-attempt line and appended to the
  `remote: device <device_id> disconnected: <reason>` line.
- `remote_early_kept` / `remote_early_lost`: remote candidates that arrived
  at the relay before `set_remote_description` completed, split between
  those later added and those lost (either rejected or arriving before any
  live peer existed; unrouted pre-peer keys are tracked up to 64 distinct
  connections and never buffered).
- `remote_after_close`: remote candidates arriving after the attempt closed
  or entered a terminal link state.
- `local_in_grace` / `local_after_grace`: local candidates created before the
  answer SDP was read (carried in the answer) and after it was read or sent
  (sent as separate trickle messages).
- `in_answer` / `trickled`: usable local candidates in the sent answer SDP
  versus sent afterwards as trickled `ice` frames, each broken down by type
  (`host`, `srflx`, `relay`); excluded unreachable addresses and
  unrecognized types count in neither.
- `last_local_ms`: signed milliseconds after the answer was sent at which the
  last local candidate was created (`none` if there was no local candidate or
  no sent answer).

Once the data channel is open, the browser speaks the same protocol v2 as
`/sessions/ws`, with owner-only frames: `spawn`, `kill`, `graphs`,
`graph_watch`, `graph_control`, `catalog`, `compose`, `resumable_list`,
`session_resume`, `dir_list`, `resize`,
`resize_release`, `host.metrics`, `host.metrics.watch`, `push_key`,
`push_subscribe`, `push_unsubscribe`, `push_prefs`, `push_prefs_set`,
`tunnel_ports`, `tunnel_open`,
`tunnel_close`, `http_req`, `http_cancel`, `notifications_list` and
`notifications_read` answer only the host owner's own paired device. A guest
inside its grant answers `error{code:"forbidden"}` naming the frame —
`spawn is only available to the host owner's devices`, and so on — `kill`
outside its grant stays `not_found`, and `graph_unwatch` stays a silent
no-op. `resize` is clamped to 20–500 columns and 5–200 rows, at most one
resize per session every 100 ms, the latest winning; a resize from the
owner's device hands the session to that device until `resize_release`
or disconnect. On `resize_release`, another owner device still holding the
session takes it, or else the session goes back to the smallest attached
TUI at once. On session-hub disconnect, if another owner device still
holds the session it takes over at once; otherwise the session keeps its
remote size for 5 seconds before returning to the smallest attached TUI
(a local resize during that window is recorded without taking over until
the grace elapses), so a brief reconnect at the same size emits no resize.
A dropped WebRTC peer currently still releases its sessions immediately
instead of waiting out the grace. With no local TUI attached, the
session keeps that size until a local TUI attaches or types. The browser otherwise
renders the host's size scaled, following `resized`. Terminal sessions
are first-class for the owner, as on the local socket: they list, attach,
and spawn — a terminal
`spawn` may omit `cli` (or send `null`) to open the host user's default
shell. A browser paired as a trusted guest login
sees only its granted sessions — every other session answers `not_found`,
as if it did not exist — while the owner keeps the full view. Each item in a
`sessions` or `session_added` frame sent to the host owner's paired devices
also carries an optional `error_detail`: the first non-empty line of a failed
session's failure detail, matching the TUI session card. It is absent when the
session has not failed, and it is owner only: guest frames never carry
`error_detail`, for any grant. A client that does not know the field can ignore
it. A session
whose process ends leaves the list for owner and guest alike, as if
closed; attaching it afterwards answers `not_found`. A `spawn` names a directory (`workdir`)
rather than a project. `workdir` may be absolute or start with `~/` (`~` and
`~/` alone mean the host user's home), and the expanded path must be an
existing directory; the browser's New dialog types that directory. A
relative path is refused with `spawn: field 'workdir' must be an
absolute path`, and a path that does not exist or is not a directory with
`spawn: workdir '<expanded>' does not exist or is not a directory`; both are
`error{code:"bad_request"}`. The dialog picks that directory with
`dir_list{req,path?}` — another owner-only frame — which lists one
directory's subdirectories: `path` follows the same `workdir` rules
(absent, empty, `~` or `~/…` mean the home directory; anything else must be
absolute, or the answer is `dir_list: field 'path' must be absolute or
~-prefixed`), and the answer `dir_list{req,path,parent,dirs,truncated}`
reports the canonical path, its parent (`null` at the root) and the
subdirectory names — hidden names and symlinks to directories included,
files never, sorted case-insensitively, capped at 500 with
`truncated: true`; a missing or non-directory path answers
`error{code:"not_found"}` and one that cannot be read answers
`forbidden`. The `yolo` field (default `false`) launches the
harness with its approval prompts off — the switch the TUI's New dialog
offers — by adding that harness's registry `yolo_flag` when it is not
already present after whatever interactive args the frame sent; a harness
with no `yolo_flag` refuses it
with `spawn: harness '<cli>' has no yolo mode`, and a `terminal` spawn with
`spawn: field 'yolo' is not allowed for kind 'terminal'`. Each `catalog` CLI
row carries `yolo: true|false`, so the browser only offers the switch where
the host can honor it.

Quick prompts reach a phone as they do in the terminal. A host that serves
them says so with `quick_prompts: true` in its `catalog` reply; a host
without the field does not. `{"t": "quick_prompts", "req": …}` answers
`{"t": "quick_prompts", "req": …, "items": [{"name": …, "description": …}]}`:
the built-in prompts and the user's own files, in the F5 menu's order, read
at the time of the request. Bodies never leave the host. `{"t":
"quick_prompt", "req": …, "id": <session>, "name": …}` delivers that prompt:
`ok` once sent; `error{code:"not_found"}` for an unknown name, a missing
session or a session outside the grant; `error{code:"forbidden"}` for an
exited session; and `error{code:"composing"}` while the session holds input
the user has not sent, with nothing written. In a harness session the prompt
is submitted as one message; in a plain terminal session it is inserted and
not submitted. The `text` form of `quick_prompt` stays refused on the remote
bridge with `error{code:"forbidden"}`.

A host that has `[remote] transcribe_command` set says so with `stt: true` in
its `catalog` reply, for the owner's devices only; guests and a host with the
setting empty get no `stt` field. `{"t": "transcribe", "req": …, "mime": …,
"part": n, "parts": N, "data_b64": …}` sends a recording (`mime` is
`audio/webm` or `audio/mp4`, and anything after a `;` such as `codecs=opus` is
ignored) in parts from `0`, each within the data channel's
frame size. Once every part has arrived the host answers
`{"t": "transcribed", "req": …, "text": …}`, or an `error` with that `req`:
`forbidden` for a guest, `bad_request` for a part, size or type outside the
limits, and `busy` while another transcription runs on the device. The
command's own failures come back as `error` too (see
[network-and-privacy](network-and-privacy.md#dictation-transcription)).
`{"t": "transcribe_cancel", "req": …}` drops the parts received and stops the
command; it is sent without an answer.

The notification centre works the same way. `hello.features` includes
`notifications` for the owner's devices. A notification is raised when a graph
completes, fails, blocks or asks for approval, and when an agent sends a file
onto a session shelf (`file_received`; files reaching the same shelf within 10
seconds form one notification, and a file a user uploads raises none). Each one
is kept for 30 days. Owner devices only (`forbidden` for guests):
`{"t": "notifications_list", "req": …, "before": id?}` answers
`{"t": "notifications", "req": …, "items": [...], "unread": n, "more": bool}`,
50 items per page, newest first; `before` is the id of the last item received,
and the first page has no `before`. Each item is
`{id, kind, title, body, graph_id, session_id, file_id, created_at, read_at}`,
with `null` where a field does not apply. `body` is kept at most 300 characters
long (the first 300, nothing appended; the push payload is not cut). `{"t": "notifications_read", "req": …,
"id": n}` or `{"t": "notifications_read", "req": …, "all": true}` marks one or
all read and answers `ok`; an unknown id answers `not_found`. When a
notification is raised the host sends `{"t": "notification", "item": {...},
"unread": n}`, and when notifications are marked read it sends
`{"t": "notifications_state", "ids": [...], "all": bool, "unread": n}`, both to
every connected owner browser. A `file_received` item carries no path and no
file content: open the file from the session's shelf.

A remote peer can ask for a compressed snapshot. The `hello` frame lists
`snapshot_deflate` in `features` for every peer, and a client that reads it
sends `{"t": "attach", "id": …, "accept": ["deflate"]}`. The host then
compresses the whole snapshot once with raw deflate (RFC 1951, no zlib or
gzip header) and sends the compressed bytes in the same `snapshot` and
`snapshot_more` parts, each carrying `"enc": "deflate"`. The client joins the
parts, base64-decodes them and inflates the result to get the raw snapshot
bytes. A snapshot that does not shrink is sent raw, with no `enc` field, and
an `attach` without `accept` (or one that does not list `deflate`) gets the
raw parts it always did. The local socket never asks for compression.

Output and snapshot frames are chunked to stay under
16 KiB; a snapshot's first part carries `cols`/`rows`, the
rest travels as `snapshot_more`, and the final `snapshot_more` carries
`last: true` (an empty one when the snapshot fit the first part). A
snapshot taken while a full-screen app runs switches the client to its
alternate screen (`?1049h`) after the main buffer, and when any client
resizes a session every connection attached to it receives
`resized{id,cols,rows}` (only when the size actually changes). The frame
carries `remote:true` only when a remote owner device holds the size; it
is absent otherwise. When that device has a label, the frame also carries
`remote_name` with the label; it is absent otherwise.

When the PTY's foreground process group changes, every connection attached to
the session receives `{"t": "foreground", "id": …, "shell": bool}`: `shell`
is `true` when the shell's own group holds the terminal again and `false` while
another program does (the TUI then takes the command box away). It is sent only
on a change, and not when a client attaches, so a client that connects mid-run
learns the state at the next change. A host that cannot read the foreground
sends nothing, and clients keep their screen-based rule. The host coalesces terminal output into larger `out` frames: the first output
after a quiet spell is sent at once (a keystroke echo never waits), and
what follows within 25 ms of a sent frame is batched and sent once 12 KiB
has accumulated or the 25 ms have passed. The data channel paces that
coalesced output by the transport's own unsent backlog instead of a fixed
rate: nothing extra on a clear link, up to about 200 ms between frames when
the whole budget is still in flight. While that backlog tops 16 KiB the
output is held off-queue entirely, so a keystroke echo never queues behind
data the link has not sent yet, and a hold past 64 KiB is replaced by a
fresh `snapshot`. A
client that falls more than 512 KiB or half a second behind gets a fresh
`snapshot` in place of the backlog, so it always catches up to the current
screen; `/sessions/ws` clients (the TUI) obey the same 512 KiB and
half-second rule with a 4 ms batching window and no backlog gate, and control frames (`hello`,
`list`, `ok`, errors, `shelf`, `metrics`) are never dropped for a slow
client. The shelf rides the same channel: `shelf_list` and `shelf_get`
answer `shelf` and `file` frames, and `shelf_added` / `shelf_removed` push
arrivals and removals. Each item in a `shelf` or `shelf_added` frame sent to
the host owner's paired devices also carries an optional `path`: the absolute
host path of a readable copy or link of the file under
`~/.canopy/shelf/paths/<file_id>/`, ending in the file's real name (extension
included), so an agent CLI can open it. Links are reused when they already
point at the stored file and replaced atomically through a temporary name in
the same folder so concurrent listings cannot truncate the stored bytes. It is
owner only: guest frames never
carry `path`, and a client that does not know the field can ignore it. An item
whose bytes on disk no longer match its recorded size carries an optional
`damaged: true` (omitted when intact) on both owner and guest frames, carries
no `path`, answers `error{code:"damaged"}` on `shelf_get` with the expected
and found byte counts instead of empty or mismatched content, and can still be
deleted. Files from
terminal sessions stay hidden from lists and pushes and answer
`error{code:"forbidden"}` on fetch. Host-shelf files (tied to no session)
are visible to the owner and to guests with an all-sessions grant only. A
guest fetching or deleting a file from a session outside its grant, or a
host-shelf file while its grant names specific sessions, hears
`error{code:"not_found"}` instead, as if the file did not exist, and such
files never appear in its lists or pushes. `file`
frames stay under 16 KiB, at most two downloads run at once — a third
answers `error{code:"busy"}` — and their parts interleave with terminal
output so a large image never stalls it. A `shelf_get` may carry `from_part`
to resume a dropped download: the host resends that part and the following
ones with their real part numbers, or the whole file from part 0 when the
field is absent or names no real part. A host serves at most four device
connections at once — a fifth is told `busy` — each success refreshes the
device's `last_seen`, and `canopy remote revoke` (or `disconnect`, keeping
the pairing) closes a live connection within a second. A revoked device hears `error{code:"revoked"}` before its
channel closes, so its app can say the device was removed; answers larger
than the peer's negotiated frame cap are refused with
`error{code:"frame_too_large"}` instead of being sent halfway.

Each granted session carries its own write permission. A guest with write
may type into the session, send prompts and quick prompts, and upload files
into it. A view-only guest still lists, attaches, reads output and downloads,
but its input, prompts, prompt drafts and uploads into that session are
refused with `error{code:"forbidden"}` and the message
`this session is view-only for you`. A new grant is view-only; a grant that
predates the permission keeps writing, so no existing guest changes. The
owner's own devices always write.

A change to a connected guest's grant or write permission applies within
about a second, without a reconnect. The guest hears `session_added` for each
session the grant now includes (with its list entry) and `session_removed` for
each session it no longer includes; an open attachment to a removed session
closes, and any later frame about it answers `error{code:"not_found"}`. The
guest's `catalog` is sent again with the write permission: `write: false` when
it may write in none of its sessions, and `write_sessions`, a list of the ids
it may write, when only some are writable. A catalog with neither field means
every granted session is writable. A grant left with no session, or a login
whose trust was removed, closes the guest's connection.

Uploads travel the other way, and only for a trusted guest with the
`upload` grant: `shelf_put_begin{req,id?,name,size,mime?,sha256}` answers
`shelf_put_ready{req,file_id}`, then `shelf_put_part{file_id,part,data}`
carries base64 chunks of at most 12 KiB numbered from 0 and the host
replies `shelf_put_ack{file_id,part}` on every eighth part (the client
keeps at most eight unacknowledged parts in flight), and
`shelf_put_end{file_id}` commits it. `id` names the target session; absent
or empty means the host shelf, which only the owner or a guest with
every-session trust may write. Every refusal happens at `begin`, before
any file data: `size` over `[remote] shelf_max_file_mb` (default 20)
answers `error{code:"too_large"}`, a name with directories or control
characters, an empty name, or a `sha256` that is not 64 lowercase hex
characters answers `bad_request`, and a guest without the grant or a
session outside its grant answers `forbidden`. Parts must arrive in order
(`bad_request` otherwise) and may not exceed the declared size.
`shelf_put_end` verifies the SHA-256 over the received bytes and sends no
success frame at all — the shelf's `shelf_added` event is the completion
signal; a mismatch answers `error{code:"checksum_mismatch"}` and drops the
temp. `shelf_put_abort{file_id}` deletes the temp silently, a part or end
whose grant vanished mid-flight answers `forbidden` and drops the temp,
and at most three uploads run per device — a fourth `begin` answers
`error{code:"busy"}`. Uploads are stored with origin `user`, and a live
target session receives one automatic `📎 the user attached NAME (N.N MB) →
SHELF_PATH` line. `hello` carries `proto: 2` and
`features: ["shelf", "shelf_upload", "snapshot_deflate"]` — plus `"graph_control"`,
`"session_resume"`, `"dir_list"`, `"push"`, `"push_kinds"` and `"notifications"` for the host owner's own paired device; a client offers
upload only when `shelf_upload` is listed, so an older host without it
stays usable.

Push notifications let a paired owner device hear about graphs and shelf
files without keeping the remote open. `push_key{req}` answers `push_key{req,key}` with
the host's VAPID public key; `push_subscribe{req,endpoint,p256dh,auth}`
stores that device's subscription (replacing a previous one), answers
`ok{req}`, and sends the device one `push_enabled` confirmation;
`push_unsubscribe{req}` deletes it and answers `ok{req}` even when nothing
was stored. The endpoint must be `https` on a known push service
(`fcm.googleapis.com`, `*.push.apple.com`,
`*.push.services.mozilla.com`, `*.notify.windows.com`) — anything else, or
malformed keys, answers `error{code:"bad_request"}` — while a guest's push
frame, or any push frame on the local socket, answers
`error{code:"forbidden"}` naming the frame. What the host sends on these
subscriptions, and what the push service learns, is described under
[Web Push notifications](network-and-privacy.md#web-push-notifications-to-paired-phones).

Each owner device chooses which kinds of push it gets. The kinds are
`graph_completed`, `graph_failed`, `graph_blocked`, `graph_approval` and
`file_received`, and all five are on until a device turns one off. The
`push_kinds` feature in `hello` says the host supports this.
`push_prefs{req}` answers `push_prefs{req,kinds}`, where `kinds` maps each
of the five kinds to a boolean for that device. `push_prefs_set{req,kinds}`
changes only the kinds it names (one or more, each with a boolean), answers
the full `push_prefs{req,kinds}`, and stores nothing when any entry is
refused: an empty object, an unknown kind or a value that is not a boolean
answers `error{code:"bad_request"}`. Both frames work whether or not the
device is subscribed. A kind turned off stops only that device's pushes; the
notification is still stored, listed, counted as unread and sent live to open
pages. The choice survives a restart, a new `push_subscribe` and a
`push_unsubscribe`, and only revoking the device deletes it. A guest gets
`error{code:"forbidden"}` for both frames, as for the other push frames.

The phone tunnel lets an owner session on the data channel open a
port the owner forwarded and fetch HTTP from `127.0.0.1` through it — for example
a `facet preview` page — without ever exposing the port beyond the host.
<!-- RETIRED-VOCAB-BEGIN: `loopback` below is the 127.0.0.1-interface flag in the `tunnel_list` wire format, not the retired `loop:` attribution — the guard regex cannot tell them apart, so this line is exempt. -->
`tunnel_ports{req}` answers `tunnel_list{req,ports:[{port,loopback}]}`;
<!-- RETIRED-VOCAB-END -->
`tunnel_open{req,port}` forwards one port (1024..=65535, something must
listen on `127.0.0.1:<port>` now, at most four per host) and answers the
updated list; `tunnel_close{req,port}` drops one and answers the list plus
`tunnel_closed{port}`. A mistyped or idle forward ends with
`error{code:"invalid_port"}` / `"unreachable"` / `"too_many"`, or a
`tunnel_closed` after 15 minutes without a request. `http_req{id,port,
method,path,headers?,body_chunk?,last?}` sends one `GET`, `HEAD` or `POST`
to `127.0.0.1:<port>` (the body arrives in later frames while `last` is
false, at most 64 KiB in total) and answers `http_res{id,status,headers}`
plus `http_body{id,chunk,last}` pieces of at most 12 KiB raw;
`http_cancel{id}` closes its socket. Refusals arrive as
`http_err{id,code}` (`not_forwarded`, `bad_method`, `too_large`, `busy`,
`timeout`, `cancelled`). The host sets `Host` and rewrites `Origin` to the
`127.0.0.1` port, drops `Cookie` and `Authorization`, passes `Range` through
(206/416 relayed), and returns only the safe response headers, with a
`127.0.0.1` `Location` rewritten to path form. Guests get `forbidden` for
every tunnel frame, exactly like the other owner-only frames above, and
the same frames on the local socket answer `forbidden` as remote-only.

Graphs ride the same channel: watched read-only, and paused, continued,
approved or rejected by one owner-only frame. `graphs{req}` answers
`graphs{req,graphs}` with the non-archived running, awaiting-approval,
paused and failed graphs plus completed graphs active within the last 24
hours — running and awaiting-approval first, then paused, failed,
completed, most recent activity first within each group, at most 50 —
each row carrying `id`, `name`, `status` (`awaiting_approval` while a
graph is parked on an approval gate), `workdir` as a
basename (never the host's absolute path), `current_spec` (the current
spec's name), `current_node` (the node's *name*, never its id),
`done`/`total` over the graph's queue or specs, `node_done`/`node_total`
(the running spec's passed path nodes over its expected path — the same
rule as the TUI card bar; `0`/`0` when there is nothing to show),
`node_states` (one string per bar node in path order: `passed`,
`current`, `approval` or `pending`; its length is `node_total`, and it is
`[]` when there is no bar), `blocked` and `updated_at`:

```json
{"t": "graphs", "req": "g1"}
```

A graph whose stored row cannot be read is skipped — the host logs the
skip — instead of failing the whole list, so one corrupt row never
blanks the answer.

`graph_watch{req,id}` first answers `graph{req,id,document,state}` — the
graph's `document` is the reduced drawing the plate draws: `format_version`,
`name`, `nodes` (each with `name`, `kind`, `position` and a `config` holding
only `platform`, `model`, `commit_rights` and the routes' labels), `edges`,
`ensembles` and `infra_node` when the graph has one. The `document` carries
no prompt, command, instruction, template, hook, preset or description
(`canopy graph export` still writes the full document). The answer also
carries the graph's live `state`, and then
pushes `graph_state{id,state}` only when
that state differs from the last one sent on the connection, re-read
every 2 seconds. `state` carries `status`, `blocked`/`blocker`,
`current_spec_id`, the `current_node` name, the `nodes` map of the
current spec's latest iteration (`"running"`, `"pass"` or `"fail"`, a
node with no run absent), the queue-ordered `specs` (each `id`, `code`
such as `FEAT-12` or null, `name`, `status`, `attempts`), an optional
`pending_approval` and `updated_at`. `pending_approval` appears only
while `status` is `"awaiting_approval"` and carries `run_id`,
`node_name`, the rendered `prompt`, the `artifacts` paths and
`requested_at` (RFC3339) of the gate waiting on a decision:

```json
{"t": "graph_watch", "req": "w1", "id": "7c1e4b2a-9d3f-4a6e-8b5c-2f0d1e3a4b6c"}
```

`graph_unwatch{id}` stops that watch and answers nothing:

```json
{"t": "graph_unwatch", "id": "7c1e4b2a-9d3f-4a6e-8b5c-2f0d1e3a4b6c"}
```

A connection holds at most four watches — a fifth answers
`error{code:"busy"}` and starts nothing — an unknown or archived graph
id answers `error{code:"not_found"}` and starts no watch either, and
every watch ends with the connection — or as soon as its graph is
deleted, which stops the pushes and frees the slot for another watch.

`graph_control{req,id,action}` pauses (`"pause"`), continues
(`"continue"`, retrying the node that was mid-flight) or decides a
pending approval (`"approve"` / `"reject"`, each taking an optional
string `comment` recorded on the decision — a blank or missing comment
is sent as none, a non-string `comment` answers `bad_request`) one graph
through the daemon's `graph_control` tool — the same contract `canopy
graph pause`, `canopy graph continue` and `canopy graph approve` /
`reject` call, so the engine's rules stay in one place. It is the only
graph frame that changes anything: an unknown or archived id answers
`error{code:"not_found"}`, a tool refusal answers
`error{code:"busy"}` with the tool's text verbatim, a missing field, a
non-string `comment` or an `action` other than
`"pause"`/`"continue"`/`"approve"`/`"reject"` answers
`error{code:"bad_request"}`, and success answers `ok{req}` — the state
change itself reaches watchers through the `graph_state` poll, with no
new push frame:

```json
{"t": "graph_control", "req": "c1", "id": "7c1e4b2a-9d3f-4a6e-8b5c-2f0d1e3a4b6c", "action": "pause"}
```

Recorded conversations resume the same way the TUI's New dialog does, for
the host owner's devices only. `resumable_list{req}` answers
`resumable{req,sessions}` — the finished conversations newest first, at most
50, each row carrying `id`, `name`, `cli`, `workdir` (the absolute path),
`started_at` (RFC3339) and `has_conversation` (whether a harness conversation
id was recorded, so a resume lands on that conversation rather than the
harness's newest). The list drops a session already live on the host, a
harness with neither `resume_args` nor `session_resume_cmd` configured (it
could only start fresh), a conversation already listed by a newer row, and
an `antigravity` row with no recorded conversation id (`agy --continue` is
global across working directories, so it has no safe resume here — resume
it by UUID from the TUI picker or relaunch it fresh):

```json
{"t": "resumable_list", "req": "r1"}
```

`session_resume{req,id}` relaunches that row under its own id, name, hooks
and scheduled sends; success answers `spawned{req,id}` and the hub's
`session_added` announces it. Resuming a session that is already live
answers `spawned` and starts nothing, so a double tap is harmless; an id
that is not a finished non-bridge session answers `error{code:"not_found"}`
(same for an id-less `antigravity` row, which cannot resume without a
conversation UUID) and a launch that starts no process answers
`error{code:"spawn_failed"}`:

```json
{"t": "session_resume", "req": "r2", "id": "7c1e4b2a-9d3f-4a6e-8b5c-2f0d1e3a4b6c"}
```

The owner manages guests from a paired phone too. These five frames are
owner-only on the remote bridge (a guest or any other non-owner peer answers
`error{code:"forbidden"}` and nothing changes); the local socket answers
`error{code:"bad_request"}`:

- `guests{req}` answers `guests_list{req,guests}`, one entry per trusted
  login in login order — plus every invited login that accepted no invitation
  yet. Each entry carries `login`, `connected` (a live guest peer of that login
  exists), `all_sessions`, `write_all`, `upload`, `sessions` (a list of
  `{name,write}` for the named grants), `entered` (false for an invited login
  that accepted nothing yet), and `expires_at` (the grant's RFC 3339 time
  limit, absent when the grant has none).
- `guest_permission{req,login,session,write,expires_at?}` sets one named
  session's write permission, or the all-sessions grant's when `session` is
  empty or absent, and answers `guest_permission_ok{req,login,session,write}`.
  An unknown login, or a session outside the guest's grant, answers
  `error{code:"not_found"}` with `no such grant`.
- `guest_sessions{req,login,all,sessions,expires_at?}` replaces the guest's
  grant: `all` true grants every session; otherwise the named `sessions` (each
  `{name,write}`, view-only unless `write` is true) are granted. A name the
  host no longer has may still be granted. Answers `guest_sessions_ok{req,login}`;
  an unknown login answers `not_found` and creates nothing.
- `guest_expiry{req,login,expires_at?}` sets only the guest's time limit and
  answers `guest_expiry_ok{req,login}`. An unknown login answers `not_found`.
- `guest_remove{req,login}` forgets the grant (or the pending invitation),
  closes every live connection of that login, and answers
  `guest_remove_ok{req,login}`. An unknown login answers `not_found`.

`expires_at` is empty or null (clear), or an RFC 3339
timestamp (set); on `guest_permission` and `guest_sessions` an absent
`expires_at` keeps the stored limit, while on `guest_expiry` an absent
`expires_at` clears it (no limit). A grant with write permission in any session always carries
an expiry within seven days: any set or change that would leave a writable
grant with none — or one further out — answers `error{code:"invalid_expiry"}`
and changes nothing, so giving write to a view-only grant needs a valid
`expires_at` in the same frame. A view-only grant may carry no expiry.

A connected guest follows a change at once, without reconnecting: the answer
is sent after the reaper has queued the change, and the next `guests` shows it.

Host metrics ride the same channel, read-only, owner-only (guests get `forbidden`). `host.metrics{req}`
answers `host.metrics{req,metrics}` with one sample — `cpu_usage`,
`cpu_temperature_c`, `cpu_temp_source`, `memory_used_mb`,
`memory_total_mb`, `gpu` (`name`, `usage`, `temperature_c`,
`vram_used_mb`, `vram_total_mb`, or null), `power` (`watts`,
`limit_watts`, `source` — `"battery"` or `"gpu"` — or null) and
`sampled_at` (RFC 3339). Absent values are null, never omitted.
`host.metrics.watch{interval_s?}` pushes the same frame without `req`
every `interval_s` seconds (`interval_s` clamps to 5..60, default 10)
until `host.metrics.unwatch` or the channel closes; one watcher per
channel, so a second watch replaces the first:

```json
{"t": "host.metrics.watch", "interval_s": 10}
```

The `[remote]` table in `~/.canopy/config.toml` carries `enabled` (default
`false`), `relay_url`, `github_client_id` (the public Client ID of
UniverLab's "Canopy Remote" OAuth App — no configuration needed),
`host_label` (empty means the hostname), and `shelf_max_file_mb` (default
`20`, clamped to at least 1) — the largest file a remote upload may send
onto a session shelf; the TUI- and MCP-side `shelf` (action `send`) cap stays
at 20 MiB. The value is read when the daemon starts, so changing it takes
a restart. `transcribe_command` (default empty, a list of the program and its
arguments) is the transcriber for browser dictation; it is read at each
request, so a change needs no restart. See
[network-and-privacy](network-and-privacy.md#dictation-transcription). Overriding `github_client_id`
with an empty string makes `login` stop before any request:
`remote.github_client_id is not set in ~/.canopy/config.toml`.

## Settings

Every setting in `~/.canopy/config.toml` is declared once, in a typed
registry, and read and written through one surface the CLI, MCP and the TUI
all use.

| Command | Description |
|---|---|
| `canopy config list [--group <group>]` | List settings with their group, kind, default, effective value, where it came from (`default`, `file`, `env`), when it applies, and status (`ok`, `invalid: <reason>`, `pending_restart`, `unknown`) |
| `canopy config get <key>` | Show one setting by its dotted key (e.g. `clean.retention_days`) |
| `canopy config set <key> <value>` | Change one setting; validated first, and nothing is written if it is refused |
| `canopy config reset <key>` | Write the setting's default back |
| `canopy config path` | Print the path of `config.toml` |

A list setting (a string list such as `remote.mcp_oauth` or `remote.transcribe_command`) shows its effective value as a TOML array of strings, for example `["read", "orchestrate"]` or `[]`, in `config get`, the answer of `config set`, and each `config list` row. The Settings tab of the TUI edits it in the same form.

Only the daemon writes `config.toml`, and it edits the file with `toml_edit`,
so hand-written comments, key order and unknown keys survive every change.
`canopy config set` reports what the user must do for the value to take
effect: `applied`, `applies on next run`, `restart the daemon`, or `restart
the TUI`. A hand edit is picked up by the daemon's file watcher without a
restart, and an open TUI picks it up within about two seconds, also without a
restart. An invalid value keeps the previous effective value — it is
reported by `canopy config list` and as a `canopy doctor` warning rather than
being applied. `pending_restart` marks a restart-only setting whose value on
disk differs from the one the running daemon loaded, including a key the file
no longer holds, and a `config.toml` that will not parse at all is reported
as a single `config.toml` row (and doctor warning) instead of being silently
ignored. While the file stays broken the daemon logs the parse error once and
keeps serving the last config that parsed (remote included) until a valid
file appears — `canopy remote status` shows the fault meanwhile.
`skills.sources` (a list of tables) must still be edited by
hand.

## Spec queues

| Command | Description |
|---|---|
| `canopy queue group <queue> <spec> <group>` | Set the context group of an existing queue member; a spec joining a group with pending members moves next to them |
| `canopy queue group <queue> <spec> --clear` | Clear the member's group (it stays in place unless that splits its old group) |

## RAG

| Command | Description |
|---|---|
| `canopy rag auto-index start` | Resume automatic indexing (default state) |
| `canopy rag auto-index stop` | Pause indexing without losing the queue |
| `canopy rag report` | Detailed per-file indexing report, store footprint and health |
| `canopy rag compact` | Merge store fragments and prune old versions (daemon does it, or this process when the daemon is down) |
| `canopy rag backfill` | Index every configured file that is not in the vector store yet |
| `canopy rag purge [--yes]` | Delete the entire vector store and reset all RAG state; asks for confirmation unless `--yes` (`-y`) is given |
| `canopy rag model retry` | Clear a failed local embedding-model download so the daemon retries it in the background, without re-running setup |

## Sandbox removal

Sandbox mode is removed: `canopy sandbox ...` and `graph_control` `run` with
`sandbox: true` now fail with a redirect (the `sandbox` MCP tool is gone; a call
to it fails as an unknown tool, see [MCP tools](mcp-tools.md)) — `sandbox mode removed; protocol
is now injected into your harness global instruction file (see
docs/global-harness-pil.md)`. The protocol lives in each harness global
instruction file and is never written into repos or worktrees; see
[Sandbox removal](graphs-isolation.md#sandbox-removal).

## Clean

`canopy clean` removes stale data. The default run is a soft cleanup:

| Command | Description |
|---|---|
| `canopy clean --dry-run` | Preview what would be removed; deletes and modifies nothing |
| `canopy clean` | Soft cleanup: sessions and files older than `clean.retention_days`, and graph event-log rows older than `graph_event_retention_days` for graphs that are not running |
| `canopy clean --older-than <days>` | Override the retention window for this run only |
| `canopy clean --hard` | Also delete orphaned projects (workdir missing) and their dependent rows; asks for confirmation unless `--yes` is given. Soft cleanup runs first |
| `canopy clean --yes` | Skip the confirmation prompt that `--hard` requires. A typo here can delete a real cascade |
| `canopy clean --no-reclaim` | Skip reclaiming freed database space (VACUUM and WAL checkpoint) even when this run deleted enough rows to warrant it |
| `canopy clean --stop-daemon` | Consent to stop a running daemon for a warranted reclaim, then restart it exactly as it was. Without it, an interactive terminal is prompted; a non-interactive run skips reclamation while the daemon is up |

Reclaim runs only when a run deletes at least `clean.reclaim_min_deleted_rows`
rows (default 50). It takes an exclusive lock and rewrites the whole database
file, which is why it can be skipped or deferred.

## Settings reference

Every key the registry declares, with its default and range. `canopy config
list` prints the same keys with the value this machine actually uses and where
it came from. **Apply** says when a change takes effect: `applied` (at once),
`applies on next run`, `restart the daemon` or `restart the TUI`.

| Key | Default | Range | Apply | Meaning |
|---|---|---|---|---|
| `mcp_filesystem_root` | home directory | — | next run | Root directory the MCP filesystem server exposes |
| `temperature_unit` | `celsius` | `celsius`, `fahrenheit` | restart the TUI | Temperature unit for the TUI's system widgets |
| `theme` | `classic` | `classic`, `modern` | applied | TUI colour theme: bordered or borderless |
| `pinned_panel_face` | `auto` | `auto`, `activity`, `knowledge`, `graph`, `crews` | applied | Pinned right-panel face; `auto` lets the panel switch on its own |
| `activity_panel_width` | `0` | 0–120 | applied | Activity panel width in columns; 0 sizes it automatically |
| `tui.datetime_format` | `%Y-%m-%d %H:%M` | chrono format | applied | Dates and times in the TUI (validated by formatting a fixed instant) |
| `tui.time_format` | `%H:%M` | chrono format | applied | Time-only labels in the TUI |
| `tui.panel_dwell_seconds` | 10 | 0–300 | applied | Seconds a panel event holds the right panel; 0 disables the dwell |
| `tui.brians_brain` | `true` | bool | applied | Home-banner animation |
| `tui.atmosphere` | `true` | bool | applied | Fireflies and dandelions |
| `tui.scroll_step` | 3 | 1–20 | applied | Lines per scroll event |
| `tui.page_step` | 15 | 5–100 | applied | Lines per page-up/down |
| `tui.animations` | `reduced` | `full`, `reduced`, `off` | applied | Animation budget: 20 fps, 8 fps with focus/idle pause, or static |
| `tui.perf_log` | `false` | bool | applied | Append slow-frame/slow-refresh lines to `tui-perf.log` (`CANOPY_TUI_PERF=1`) |
| `notifications.enabled` | `true` | bool | applied | Desktop notifications |
| `update.check_enabled` | `true` | bool | applied | Automatic update checks |
| `update.check_interval_hours` | 24 | 1–720 | applied | Hours between automatic update checks |
| `announcements_enabled` | `true` | bool | applied | Upgrade and tip announcements, on by default (hourly HTTPS read of https://announcements.univerlab.org); turn off with `canopy config set announcements_enabled false` or in the hub's Settings |
| `embeddings_model` | empty | — | restart the daemon | Embedding model used by the knowledge layer |
| `embeddings_idle_unload_secs` | 600 | 1–86400 s | restart the daemon | Idle time before the embedding model is unloaded |
| `similarity_threshold` | 0.25 | 0.0–1.0 | next run | Lexical-cohesion threshold for semantic chunk merging |
| `rag_personal_dirs` | `[]` | list of paths | next run | Personal directories indexed recursively |
| `rag_max_file_mb` | 10 | 1–ceiling | next run | Per-file indexing size cap, in MB |
| `rag_vector_cache_entries` | 64 | 1–4096 | restart the daemon | LanceDB index cache ceiling, in entries |
| `skills.sources` | the UniverLab skills repo | list of tables | restart the daemon | Git sources for the skill store, checked in order (edit by hand) |
| `skills.ttl_minutes` | 15 | 0–10080 | next run | Minutes a fetched skill is served before its source is re-checked |
| `models.catalog_ttl_minutes` | 1440 | 1–43200 | next run | Minutes the models.dev catalog cache is served |
| `models.native_ttl_minutes` | 60 | 1–43200 | next run | Minutes a platform's native model list is served |
| `agents.probe_timeout_seconds` | 30 | 5–300 s | applied | Timeout for a probe before the harness gives up |
| `scheduler.retry_enabled` | `true` | bool | next run | Retry a failed scheduled run after a delay |
| `scheduler.retry_delay_minutes` | 60 | 1–1440 | next run | Wait before a scheduled run is retried |
| `scheduler.retry_max` | 3 | 0–20 | next run | Retries of a failed scheduled run |
| `scheduler.delivery_merge_window_s` | 60 | 0–300 s | next run | Seconds a due scheduled send waits for later sends to the same session so they arrive as one message (`0` disables merging) |
| `scheduler.max_hold_s` | 600 | 0–86400 s | next run | Seconds a held send may wait from the session's last keystroke before it is delivered anyway; a fresh keystroke restarts the count (`0` disables the cap). A send held because the session's CLI is not ready (no drawn screen, output still settling, or a startup question on screen) is exempt from the cap: it holds until the session is ready, or after ten minutes is kept in the failed-sends list for recall instead of being delivered |
| `scheduler.pre_escape_quiet_s` | 5 | 0–300 s | next run | Seconds an agent session's PTY must be quiet (no output) before a scheduled send writes Escape to dismiss idle overlays before delivering the prompt (`0` disables pre-escape; `CANOPY_PRE_ESCAPE_QUIET_S` overrides) |
| `spec_attempt_limit` | 3 | 1–20 | restart the daemon | Separate graph executions a spec may fail with a verdict before it is blocked |
| `spec_review.enabled` | `true` | bool | next run | Switch on the built-in adversarial spec review; while active, `spec_edit` requires a non-empty `intent` (`CANOPY_SPEC_REVIEW_ENABLED=true/false`) |
| `spec_review.crew` | empty | — | next run | Crew the spec review runs on; resolved per attempt with rotation on failures, takes precedence over `spec_review.platform` |
| `spec_review.platform` | empty | — | next run | Platform the spec review uses; enabling the review requires a crew that exists or a platform from the platform registry |
| `spec_review.model` | empty | — | next run | Model the spec review uses; empty takes the platform-wide roster entry |
| `spec_review.max_parallel` | 2 | 1–8 | next run | Spec reviews that may run at once |
| `spec_review.timeout_seconds` | 300 | 30-1800 s | next run | Seconds a spec review run may take; bounds one review, not a probe |
| `spec_review.crew_override.model` | empty | — | next run | Model every spec review crew member runs with; empty keeps each member's own model |
| `spec_review.crew_override.timeout_minutes` | 0 | 0–480 | next run | Per-member timeout override in minutes for the spec review crew; 0 keeps each member's own timeout |
| `spec_review.crew_override.infra_retry_limit` | 0 | 0–10 | next run | Infra retry budget override for the spec review crew; 0 keeps each member's own budget |
| `spec_review.crew_override.infra_crash_max_seconds` | 0 | 0–600 | next run | Infra crash window override in seconds for the spec review crew; 0 keeps each member's own window |
| `spec_review.crew_override.infra_backoff_seconds` | 0 | 0–600 | next run | Infra backoff override in seconds for the spec review crew; 0 keeps each member's own backoff |
| `internal_model.default.harness` | empty | — | next run | Shared harness every internal capability (`spec_review`, `help`, `gardener`, `gardener_review`) runs on unless its `[internal_model.overrides.<capability>]` names another; empty falls back to the legacy `[spec_review]` keys (and `[gardener]` for `gardener`), and leaves a capability inactive when none is set. The old names `adversarial_reviewer` and `intelligence_pruner` stay accepted as overrides aliases |
| `internal_model.default.model` | empty | — | next run | Shared model every internal agent runs with; empty takes the platform-wide roster entry |
| `internal_model.default.crew` | empty | — | next run | Shared crew every internal agent runs on; takes precedence over the harness (which is then ignored) |
| `internal_model.default.timeout_secs` | 60 | 1–600 s | next run | Seconds a shared internal-model run may take; per-capability `[internal_model.overrides.<capability>]` timeouts win over it |
| `internal_model.default.mode` | empty | `rotate`, `ensemble` | next run | How a shared crew runs: `rotate` (one member per run, the next one after a failed call) or `ensemble` (needs a crew; every member is asked, one model call each). `ensemble` applies to `spec_review` and `gardener_review` only, whose member verdicts are joined by `min_pass` (default: a majority); `help` and `gardener` rotate. Empty means `rotate` |
| `internal_model.default.min_pass` | unset (majority) | 0 (unset), 1–16 | next run | Members that must pass for an ensemble run; 0 or a reset leaves it unset, which means a majority (`members / 2 + 1`); a value above the crew's member count is clamped to it when verdicts are joined |
| `internal_model.<cap>.harness` / `.model` / `.crew` | empty | — | next run | This capability's own target, for `<cap>` = `spec_review`, `help`, `gardener` or `gardener_review`; empty inherits. Stored under `[internal_model.overrides.<cap>]`. A crew wins over harness and model |
| `internal_model.<cap>.mode` | empty | `rotate`, `ensemble` | next run | How this capability's crew runs; empty inherits. `ensemble` needs an effective crew |
| `internal_model.<cap>.min_pass` | 0 | 0 (inherit), 1–16 | next run | Members that must pass for an ensemble run; refused above the effective crew's member count, and clamped by the consumer if the crew later shrinks |
| `internal_model.<cap>.timeout_secs` | 0 | 0 (inherit), 1–600 s | next run | Seconds this capability's run may take; 0 inherits the shared default or the built-in timeout |
| `internal_model.<cap>.enabled` | `true` | bool | next run | Whether this capability runs; a reset returns it to `true` |
| `gardener.enabled` | `true` | bool | next run | Retired: while maintenance.enabled is not written in config.toml, false keeps the automatic maintenance pass off; set maintenance.enabled instead. |
| `gardener.threshold` | 20 | 1–1000 | next run | Retired: use maintenance.volume_threshold. |
| `gardener.interval_days` | 7 | 1–365 days | next run | Retired: none; a project with a change runs after seven days. |
| `gardener.crew` | empty | — | next run | Retired: use internal_model.gardener.crew. |
| `gardener.platform` | empty | — | next run | Retired: use internal_model.gardener.harness. |
| `gardener.model` | empty | — | next run | Retired: use internal_model.gardener.model. |
| `gardener.timeout_seconds` | 300 | 30-1800 s | next run | Retired: use internal_model.gardener.timeout_secs. |
| `maintenance.enabled` | `true` | bool | next run | Run Intelligence maintenance automatically when a project has enough changed nodes since its last run; `canopy intelligence maintain` always runs |
| `maintenance.volume_threshold` | 50 | 1–10000 | next run | Nodes of one project changed since its last maintenance run that trigger a run; a project with at least one change runs anyway after seven days |
| `gardener.crew_override.model` | empty | — | next run | Retired: none; edit the crew's own members. |
| `gardener.crew_override.timeout_minutes` | 0 | 0–480 | next run | Retired: none; edit the crew's own members. |
| `gardener.crew_override.infra_retry_limit` | 0 | 0–10 | next run | Retired: none; edit the crew's own members. |
| `gardener.crew_override.infra_crash_max_seconds` | 0 | 0–600 | next run | Retired: none; edit the crew's own members. |
| `gardener.crew_override.infra_backoff_seconds` | 0 | 0–600 | next run | Retired: none; edit the crew's own members. |
| `ensemble_concurrency_cap` | 4 | 1–64 | restart the daemon | Ensemble members that run at once across every graph |
| `graphs.*` | see [Tuning the engine](graphs-operations.md#tuning-the-engine) | see there | see there | Graph engine retry budgets, ensemble member caps, check output, and the graph catalogue URL |
| `clean.retention_days` | 7 | 1–3650 days | next run | Days kept before `canopy clean` removes sessions and files |
| `retention.graph_runs_days` | 60 | 0–3650 days | next run | Days a graph run's payload is kept before the health routine strips then deletes it; `0` disables pruning |
| `metrics_retention_days` | 1 | 1–30 days | applied | Days of `host-*.jsonl` kept in `~/.canopy/metrics` |
| `graph_event_retention_days` | 90 | 1–3650 days | next run | Days a graph's event log is kept before `canopy clean` prunes it |
| `clean.reclaim_min_deleted_rows` | 50 | 0–100000 | applied | Deleted rows that trigger VACUUM during `canopy clean` and the daemon health routine's prune pass |
| `activity.retention_per_workdir` | 500 | 50–100000 | applied | Activity-log entries kept per workdir |
| `project.scan_roots` | `[]` | list of paths | next run | Extra roots whose direct children are searched (non-recursively) for a same-basename `.git` directory when a registered project goes missing |
| `shelf.feedback_notice` | `true` | bool | applied | Whether comments and decisions on a session's shelf files reach the sending session as one batched message; when off, the review is kept and readable with `shelf` `feedback` all the same |
| `remote.enabled` | `false` | bool | applied | Whether this host accepts owner-only remote control via the relay |
| `remote.relay_url` | `https://remote.univerlab.org` | — | next run | Relay URL for owner-only remote control; `https://`/`wss://`, or plain `http://`/`ws://` only for localhost, 127.x, or ::1 |
| `remote.github_client_id` | `Ov23liVCfE58kUb3ssDy` | — | next run | Public Client ID of UniverLab's "Canopy Remote" OAuth App (identity only; empty disables `remote login`) |
| `remote.host_label` | empty | — | next run | Label shown for this host; empty means the hostname |
| `remote.stun_fallback` | empty | `stun:`/`stuns:` URL | applied | STUN fallback server used when the relay returns no ICE servers, fails, or does not answer within 3 seconds for an offer; empty means no fallback |
| `remote.mcp_autoconnect` | `false` | bool | next run | Keep the daemon dialing `/ws/host` for Remote MCP without a QR session, reconnecting with backoff (1 s to 60 s); needs a stored sign-in. Set with `canopy remote mcp autoconnect on\|off` |
| `remote.mcp_oauth` | `[]` | string list | applied | Scopes an OAuth grant from the Remote relay may use on this computer (`read`, `orchestrate`). Empty, the default, refuses every OAuth call; so does a list with no `read` or `orchestrate` in it, and any other entry is ignored. Set with `canopy remote mcp oauth read,orchestrate` or `off` |
| `daemon.cpu_quota_percent` | half the host's logical CPUs | 0–25600 | applied | CPU cap for every agent and gate the daemon spawns, in percent of one core (600 = 6 cores); `0` disables the cap ([CPU quota cap](graphs-isolation.md#cpu-quota-cap)) |
| `calendar.feeds` | `[]` | list of tables | restart the daemon | Read-only external `.ics` feeds as `[[calendar.feeds]]` entries with `name`, `source` (HTTP(S) URL or local path), and `refresh_minutes` (default 15); edit by hand |

The four capabilities take one of three target kinds: a model, a crew, or an ensemble (`mode = ensemble` over a crew, whose members are all asked and joined by `min_pass`). A crew wins over harness and model.

Every `internal_model.<cap>.*` write is checked against the effective target after the change: a crew that does not exist, a harness not in the platform registry, `mode = ensemble` with no crew, or a `min_pass` above the crew's member count is refused and nothing is written. `config list` and `config get` show the source of each value: `exception` (the capability's own key), `default` (`internal_model.default.*`), `legacy:<dotted key>` (a legacy key such as `spec_review.platform` is in effect) or `builtin`. The legacy keys `spec_review.crew`, `spec_review.platform`, `spec_review.model` and `spec_review.timeout_seconds` keep working as the legacy layer.

`scheduler.retry_*`, `spec_attempt_limit` and `spec_review.*` are not in
`graphs.*`, which is why they are listed here.

When two or more scheduled sends (graph hooks and prompt-builder sends)
become due for the same session within `scheduler.delivery_merge_window_s`
seconds of each other, the session receives one message gathering them in
`fire_at` order instead of several messages back to back. The window opens
when the session's first pending send becomes due and closes that many
seconds later; a lone send is delivered when its window closes, and `0`
restores one-message-per-send. Each part keeps its prompt text unchanged,
preceded by `--- delivery <n> of <total> ---` and one header line
`<origin> → <destination>`. The origin is `graph <graph>` for a graph hook
or deliver node, `spec review` for a spec review notice, the sending
session's name, `background agent <agent>` for an agent trigger, or `you`
for a prompt built by hand; the destination is the target session's name.
A session without a name shows as `unnamed session`, never by its id. The
header is stamped once by the engine and the body follows unchanged. One merged
message holds at most 20 parts and 64 KiB; the rest follows in consecutive
messages, and a single part over 64 KiB goes alone, never split. A send
created through `scheduled_prompts` with `raw: true`, and any send to a live
terminal session, is exempt: it is written exactly as typed — no paste
envelope, no separator, no header — and never merged, so a slash command such as `/compact`
runs (single line only; see `scheduled_prompts`). A session's waiting first
prompt — the spawn prompt of `session open` queued until the harness is
ready — is exempt from the window as well: it goes out in the first pass
once the harness has drawn its screen and shows no startup question, and
its output has been quiet for two seconds or fifteen seconds have passed
since the session started; the session's other sends wait behind it instead
of merging with it. A send
whose target session is being typed in stays held until the line is
submitted or cleared; `scheduler.max_hold_s` caps that hold from the
session's last keystroke, and `scheduled_prompts list` shows a held send
as `| held:<Ns>`. When the target is an idle agent session whose PTY has
emitted no output for `scheduler.pre_escape_quiet_s` seconds, the delivery
first writes a lone Escape byte (dismissing idle overlays or menus) and,
after a short settle, the prompt — never while the user is composing,
never to terminal sessions, and at most once per session per delivery pass.

`spec_review.*` configures the built-in adversarial spec review, on by
default but inactive until a reviewer is configured (`spec_review.crew` or
`spec_review.platform`): while inactive, nothing about spec creation changes
and `intent` stays optional. Opt out with `spec_review.enabled = false`.
Enabling it is refused while neither reviewer is configured, while
`spec_review.crew` names a missing crew, while the platform names
a platform missing from the platform registry (`canopy registry refresh` or
`harness` `refresh_registry` updates it), or its platform/model pair is
unavailable in the roster; an empty `spec_review.model` means that platform's
roster-wide entry. While the review is active, `spec_edit` `create` refuses a
spec whose `intent` is empty and `spec_edit` `update` refuses one that would
leave the spec without an intent; otherwise the `intent` stays optional and
is capped at 500 characters. A pair that becomes unavailable after the review
is on does not block writes to other settings. When the review is active, each
spec carries `review_state` (`unreviewed`, `in_review`, `approved`,
`rejected`, `review_error`) and `review_findings` (`[{severity, text}]`).
The reviewer is a universal quality gate and reports only an approval verdict
and findings. It also contrasts each spec against the project's active
`decision` nodes from Intelligence (superseded and deprecated ones excluded)
and rejects a spec that contradicts one, citing its id and title in the
finding; a spec that intends to change an earlier decision must say so
explicitly instead of contradicting it silently. The decisions it is shown
come from the spec's project and from every project that contains it (its
parent, and so on up to the root). Only decisions that share a term with the
spec's name, intent, objective or functional requirements are shown, the
best-matching first (ties go to the more recent), at most 20; a term shared
by most candidates does not count, and stop words are ignored. A long
decision is shown as a stretch of at most 500 characters with the most of the
spec's terms. When nothing relates, the reviewer is shown no decisions. A
finding that cites a decision id the reviewer was not shown is kept as an
ordinary finding, and the dropped id is written to the log at warn level.
Only approved specs can run; value routers can read `spec_type`,
`spec_scope` or `previous_output`. `spec_edit` `create` accepts an optional
`queue_id`: while the review is active the spec is appended to that queue
once its review turns `approved` (never on `rejected` or `review_error`),
and while inactive it is appended immediately. When the validation queue for
a session drains — none of that session's specs still `unreviewed` or
`in_review` — the session that created them receives exactly one message,
but only if at least one drained spec ended `rejected` or `review_error`;
an all-`approved` batch stays silent. Specs with no recorded session produce
no message. A review
that runs longer than `spec_review.timeout_seconds` ends in `review_error`,
and the error names the limit it hit so the operator knows which setting
to raise. Each graph can override the global switch with its own
`spec_review_mode` (`inherit` | `enabled` | `disabled`, default `inherit`),
set via `graph_edit` `create`/`update`; `graph` `get`/`list` report
`spec_review_mode` and the resolved `spec_review_effective`, and
`canopy graph info` prints `Spec review: <mode> (effective: on|off)` for a
non-`inherit` graph. The `CANOPY_SPEC_REVIEW_ENABLED` environment variable
overrides the global `spec_review.enabled` switch.

The shared `[internal_model]` section sets one default target for the
internal capabilities (`spec_review`, `help`, `gardener`, `gardener_review`),
with per-capability partial overrides. The old names `adversarial_reviewer`
(now `spec_review`) and `intelligence_pruner` (now `gardener`) are still accepted
as override names; using an alias and its capability name together is refused. Only the `internal_model.default.*`
keys are registry settings (`config set`/`list`); overrides are edited
by hand in `config.toml`:

```toml
[internal_model.default]
harness = "claude"
model = ""
crew = ""
timeout_secs = 60

[internal_model.overrides.help]
timeout_secs = 20
enabled = false
```

Each `[internal_model.overrides.<capability>]` table holds `harness`, `model`,
`crew`, `timeout_secs`, `enabled`, `mode` and `min_pass`. Each field merges in
order: the capability's override, then `[internal_model.default]`, then the legacy
keys, then the built-in. A field empty in one layer falls to the next. A capability
runs only while its own switch is on, its override is not `enabled = false`, and it
has a harness or a crew. The switch is `[spec_review].enabled` for `spec_review`,
`[maintenance].enabled` for `gardener_review`; `gardener` (the planner) follows
the automatic pass switch described under [Gardener](#gardener); none for `help`.

The legacy keys still apply until the shared target sets the field. `spec_review`,
`gardener_review` and `help` read `[spec_review]` (`platform`, `model`, `crew`,
`crew_override`); `gardener` reads `[gardener]` and then `[spec_review]`. A legacy
key in effect logs a deprecation warning once per process. Timeouts do not inherit
across capabilities: each takes its override, then the default, then its own legacy
timeout (`spec_review.timeout_seconds` or `gardener.timeout_seconds`; none for
`help` and `gardener_review`), then the built-in: 20 s for `help`, 60 s for
`spec_review` and `gardener_review`, 120 s for `gardener`.

`mode` is `rotate` (the default) or `ensemble`; `ensemble` needs a crew. `min_pass`
is 1 to 16; when an ensemble's verdicts are joined it is clamped into 1 to the
crew's member count, and when unset a majority of the members must approve. A timeout of zero
or above 600 s, a `mode` other than `rotate`, `ensemble` or empty, and an override
name that is not a capability or alias are refused with the offending key named — on `config set`
nothing is written, and a hand-edited fault keeps the last valid config
live while it is reported.

## Spec queues

## Calendar

| Command | Description |
|---|---|
| `canopy calendar list [--from <rfc3339>] [--to <rfc3339>] [--json]` | List personal calendar events |
| `canopy calendar add <title> --at <rfc3339> [--notes <text>] [--recurrence none\|daily\|weekly\|monthly] [--lead <minutes>]` | Add a personal calendar event |
| `canopy calendar remove <id>` | Remove a personal calendar event |
| `canopy calendar milestones [--project <path>] [--status planned\|active\|done] [--json]` | List per-project roadmap milestones |
| `canopy calendar milestone add <title> --project <path> [--due <rfc3339>] [--notes <text>] [--status planned\|active\|done]` | Add a project milestone |
| `canopy calendar milestone set <id> --status planned\|active\|done [--due <rfc3339>]` | Update a milestone's status and optional due date |
| `canopy calendar milestone remove <id>` | Remove a project milestone |
| `canopy calendar export [--out <path>] [--include-milestones]` | Export calendar events (and optionally milestones with `due_at`) as RFC 5545 `.ics` to stdout, or to `--out` |

All `canopy calendar` subcommands delegate to the running daemon's `calendar`
MCP tool. For events, `--recurrence` defaults to `none` and `--lead` defaults to
`10` minutes; for milestones, `--status` defaults to `planned`.

## Plumbing

| Command | Description |
|---|---|
| `canopy stdio` | Run the MCP server over stdio |
| `canopy bridge --id <session>` | Stdio sidecar proxy that injects canopy session and agent headers |

## Global flags

| Flag | Description |
|---|---|
| `-p, --port <port>` | Override the daemon port (default 7755) |
| `--help` | Show help for any command |
| `--version` | Show canopy version |
