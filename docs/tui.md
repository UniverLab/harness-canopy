---
title: The TUI — Canopy Hub
description: The full-screen terminal interface — agents, dashboard, transfers.
order: 4
---

# The TUI — Canopy Hub

Running `canopy` with no arguments opens the Canopy Hub, a full-screen
[ratatui](https://ratatui.rs/) interface for managing everything in real
time.

## Creating agents

`Ctrl+N` / `n` opens the **NewAgentDialog** (`New Session`), a single unified
launch dialog that preselects last time's choices and shares the same
frame, working-directory picker, and keyboard/mouse flow across both tabs.
When an interactive agent or terminal is selected, the directory picker
starts in that session's working directory; otherwise it uses the last launch
directory, falling back to the process's current directory:

1. **Agent tab** — pick the harness (ordered deterministically by
   last-used, then 7-day launch count descending, then config order),
   yolo toggle (preselected from last time when supported) across one-line
   controls (`Harness → Yolo`), then
   pick the working directory in the browser below. Pressing `Enter`
   refreshes the resumable sessions for that harness *and* directory
   (up to 20 finished sessions newest first, deduplicated by harness
   conversation id, with a `●` marker where a conversation id is
   recorded): with none, it enters the harness directly without opening
   the prompt builder; with one or more, it moves to step 2.
2. **Terminal tab** — pick the shell and the working directory, then
   press `Enter` to open a plain shell in that directory.

Step 2 is a clean `New vs Resume` picker: `+ Start new session` first,
then each resumable session for the chosen harness and directory.
`↑`/`↓` moves, `Enter` on `+ Start new session` starts fresh, `Enter`
on a session relaunches it resumed, and `Esc` or `Backspace` returns to
step 1 keeping every selection. `Ctrl+Enter` on the `Agent` tab skips step 2 and
launches new immediately even when resumable sessions exist.

`Shift+←`/`Shift+→` switches the `Agent`/`Terminal` tabs from any
field, `Tab`/`Shift+Tab` and `↑`/`↓` move across Harness → Yolo →
Directory (or Shell → Directory), `←`/`→` cycle the harness
or shell and toggle the checkbox (`Space` toggles Yolo), while
`Space` or typing on Harness opens the filterable harness list (`↑`/`↓`
moves, `Enter` confirms, `Esc` closes), and in the folder browser `↑`/`↓`
scrolls, `→` enters, `←` ascends keeping the selection on the
directory just left, typing filters, and `↑` at the top
row returns focus to the field above. `Esc` cancels the dialog. Background work
stays available through graphs and the CLI, but it is no longer offered
in this dialog.

- **Resume a session** — for a harness with `session_resume_cmd`, the
  finished sessions for the selected harness *and* directory listed
  in the step-2 picker; `Enter` on one relaunches it resumed. For `antigravity`,
  Canopy reads `~/.gemini/antigravity-cli/` (`history.jsonl` and
  `conversations/*.db`) together with finished Canopy sessions that have
  a recorded conversation UUID, filters to the selected directory,
  excludes any conversation UUID already attached to a live Canopy
  session, and launches `agy --conversation <uuid>` without `other…` or
  `--continue`. A harness with `session_list_cmd` but no
  `session_resume_cmd` offers its finished Canopy sessions for that
  harness and directory in the step-2 picker instead of opening the
  harness's own list. A harness with nothing resumable skips step 2:
  `Enter` on the `Agent` tab starts a fresh session directly, and the
  `Terminal` tab stays one `Shift+←/→` away.
  - Picking a finished canopy session relaunches that same session: it keeps
    its id and its name — even when canopy never recorded the harness's own
    conversation id — so hooks and scheduled sends addressed to it still
    reach it afterwards, and `session` (action `list`) shows one row, never the old one
    plus a newly-named one. Only when another live session already holds the
    name does the resumed session take a fresh name (keeping its id); the
    header then names both. A conversation picked out of the harness's own
    list that canopy has never seen starts a fresh session with a new id and
    a new generated name, as before.
  - When canopy recorded the harness's own conversation id, the relaunch
    resumes that exact conversation (`muse resume <id>`,
    `agy --conversation <id>`, `claude --resume <id>`). Fresh interactive
    sessions record that id automatically for `muse` and `antigravity`
    (by process discovery, with history fallback), for `claude` (by
    process discovery from `~/.claude/sessions/<pid>.json`), and for harnesses whose `[[clis]]` entry sets both
    `session_id_set_flag` and `session_resume_cmd` (by pre-assigning a
    UUID at spawn, except `muse`), so multiple concurrent sessions of
    the same harness in one directory each resume their own conversation
    cleanly. While a `claude` or `antigravity` session is alive, the daemon
    re-syncs the recorded id from the running process about once a minute
    (and once more at shutdown), so switching conversations inside the
    harness — such as `/resume` in `claude` — is picked up, and a restart
    resumes the conversation the session was actually on. Otherwise, when `resume_args` equals `session_resume_cmd`
    (such as `claude`'s bare `--resume`), an id-less session opens the
    harness's conversation picker for its workdir; a Claude session whose
    saved id no longer exists on disk does the same, after its stale id is
    cleared and never passed to `--resume`. For other harnesses, relaunch
    falls back to the harness's most-recent resume, and only one session per
    harness and
    directory may take that fallback at a restart — except
    for `antigravity`, where `agy --continue` is global across all
    directories, so at most one id-less `antigravity` session globally may
    use `--continue` at a restart. Any additional id-less session is kept
    in `error` status with an actionable explanation (for `antigravity`,
    noting that another session used global `--continue` and to resume by
    UUID or relaunch fresh) instead of colliding on one conversation. A
    resume whose harness exits immediately keeps its
    session row as an error card with the harness's failure detail attached
    (the first lines naming the error, the last lines of output) until
    dismissed, so the failure is never silent. A launch flag the session
    already carries is never passed twice (repeated whole-token flags,
    such as `yolo_flag` and `session_resume_cmd`, are deduplicated to
    their first occurrence across relaunches). Closing a session
    yourself never leaves such a card.

## Interactive sessions

- **Inserting a newline** — `Shift+Enter`, `Ctrl+Enter`, and `Alt+Enter` insert a newline in agent sessions without submitting; terminals without modified-Enter reporting can use `Alt+Enter`.
- **Copying text** — drag inside a focused session pane to select and copy;
  the key-hint row shows `drag to copy`, so no keyboard modifier is needed.
  The copy is plain text: a quote bar or side frame shared by every selected
  line is stripped, trailing spaces are removed, and lines wrapped only by
  the pane width are joined back together. A `Ctrl+C` within 3 s of that
  copy is taken as the copy reflex and swallowed, and the pane shows
  `already copied`. Under WSL a copy is written
  to both the Linux and the Windows clipboard, so it pastes in Windows apps
  even when the terminal session has no display server.
- **Narrow terminals (under 80 columns)** — the TUI shows one full-width
  pane: the sidebar list while browsing, the content once an item is
  opened. `Enter`/`l` opens the selected graph (clicking an already-selected
  graph row does the same), and `Esc`/`F10` returns to the sidebar list;
  for a live session or playground search, `F10` returns to the list.
  While the sidebar is shown, `Shift+←`/`Shift+→` keeps switching its tabs;
  from 40 columns all three tab labels fit whole. Mouse hit areas follow
  whichever pane is on screen, and session terminals are sized to the full
  content pane. An open graph shows a single-row header (mark, name, progress,
  and attention status plus the `following`/`inspecting` badge when they fit), a
  spec strip capped at two rows that keeps the current spec in view, and the
  vertical main-path graph view starting on the running or focused node,
  cutting text with `…` to fit the width without horizontal scrolling.
  The footer shows only whole hints in priority order (leading with
  `Enter open` on the sidebar or `F10 back`/`Esc back` on the content),
  dropping the version before dropping hints and keeping any hub or update
  notice ahead of low-priority hints. Crossing 80 columns by resizing keeps
  the selection, focus, open pane, and scroll offsets. The activity panel
  is hidden in this mode. Below 40 columns the TUI stays running without
  panicking; labels may shorten there.
- **Sizing the side panel** — the activity panel is hidden in narrow mode
  (under 80 columns). At 80 columns or more it is shown whenever the area
  left beside the sidebar has room (64 columns or more) and hides
  automatically otherwise.
  Drag the panel's left border to resize it (between 24 and
  `min(terminal width - 40, 120)` columns); the border takes the accent
  colour while dragged, the session resizes once on release, and the width
  is kept between runs via `activity_panel_width` (`0` = automatic).
  The dragged width is saved to `config.toml` through the daemon, is kept
  when other settings change, and is saved again later when the daemon was
  unreachable at the moment of the drag.
  While a paired device sizes the session narrower, the panel fills the freed
  strip on its own and cannot be dragged; when the device lets go
  (`resize_release`), the panel returns to the width you chose and the session
  follows the pane again at once; on a session-hub disconnect, both wait out
  the 5-second grace described below and then follow the pane again unless the
  device returns (a dropped WebRTC browser peer currently still releases at
  once). A chosen width holds while graphs, sessions, and
  panel faces change, and comes back once a too-narrow terminal grows again.
  A session shared
  by several TUIs at once takes the smallest attached terminal: attaching,
  typing, or resizing in any TUI hands the session back to the local side
  at that smallest size, while a resize from the owner's paired device hands
  it to the device; when the device lets go (`resize_release`), another
  paired device still holding the session takes it, or else the session
  goes back to the smallest attached PC terminal at once. When a remote
  device disconnects on the session hub and no other paired device holds the
  session, the session keeps its remote size for 5 seconds before going back
  to the smallest attached PC terminal (any local resize during that window
  is recorded and applied once the grace ends), so a brief reconnect at the
  same size does not jump the size. A dropped WebRTC browser peer currently
  still releases immediately instead of waiting out the grace. With
  no PC terminal attached, the session keeps that size until you attach or
  type on the PC.
  A panel larger than the
  session draws the session from the top-left corner and leaves the rest
  blank.
- **A session sized by a paired device** — while a paired device holds a
  session's size and that device is wider than the Focus panel, the panel
  still draws the session's real screen at the device's columns and rows,
  never re-wrapped to the panel. It shows the part that fits and follows the
  cursor, so the cursor stays on screen, left, right, up, or down. The last
  row names the device holding the size (`size held by <device> · type here
  to take it back`). Mouse selection does not map onto the shown part while
  the window is cropped. Typing in the panel takes the size back: the panel
  draws at its own size again and the notice goes away. A device narrower
  than the panel leaves the spare columns blank.
- **Running the TUI inside its own session** — starting `canopy` from
  a live session (for example a terminal session on the phone in your hand)
  marks that row `(this window)` in the Live list and shows `This is the
  terminal Canopy runs in` instead of its screen. The inner TUI never
  attaches to that session, resizes it, or forwards keys or mouse input
  to it, so the session keeps the size your device asserts and a narrow panel cannot
  shrink the terminal it runs in. Every other session is sized only while
  it is shown in the content panel; showing something else, or quitting,
  hands its size back to its other windows and devices at once.
- **Interrupting a session** — a platform whose registry entry sets
  `ctrl_c_exits = true` (opencode) exits on a *single* `Ctrl+C`. To protect
  the copy reflex, the first `Ctrl+C` of such a session is held back and the
  pane shows `Ctrl+C again within 1 s to send it to <platform>`; press it
  twice within that second to forward the interrupt. Every other platform
  (claude, …) keeps forwarding `Ctrl+C` unchanged.
- **Scrolling up** — the scrollback keeps everything the session wrote,
  including output an inline TUI scrolled off the top of the screen, so
  scrolling up shows the transcript instead of stale rows.
- **Scrolling sidebar lists** — on the **Live** tab, turning the mouse
  wheel over the **interactive**, **terminal**, or **groups** list scrolls
  only that section's view by 1 row per notch (3 rows with `Shift`), leaving
  the current selection untouched. On the **Automation** tab, turning the
  mouse wheel over the **graphs** list scrolls it independently in the same
  way (1 row per notch, 3 with `Shift`, leaving graph and agent selection
  untouched). Overflowing lists show scroll indicators; keyboard navigation
  still scrolls a section to keep the selected row in view, and adding or
  removing items clamps the offset to the remaining rows.
- **Renaming a session** — with a live session card focused on the **Live**
  tab, `r` opens a picker of unused names from Canopy's curated botanical
  and mycological pool. Type to filter, use `↑`/`↓` to select, press `Enter`
  to rename, or `Esc` to cancel. Arbitrary names are not accepted. The new
  name appears at once in the sidebar and session cards, resolves through
  `session` (action `list`) and live session-name lookups, and survives daemon restarts.
- **Overlays keep the panel live behind them** — opening the prompt
  builder, the knowledge list or viewer, context transfer, RAG transfer, the
  launchpad or the new-agent form never replaces the panel behind it: a
  focused session keeps its live PTY with its own colours (no accent tint,
  no plain-text log), home and the graph view keep what they were showing,
  and the focus rail with the `Focus`/`Preview` pill keep naming the focus
  underneath — including when one overlay opens on top of another.
- **Surviving TUI restarts** — sessions live in the daemon, not the TUI:
  quitting (`F10`, closing the window) leaves every running session running,
  and reopening the TUI reattaches to them live, with screen and scrollback
  intact; a session that ended while the TUI was closed is not reopened.
  Only closing a session explicitly ends it. Restarting the daemon itself
  (`canopy daemon restart`) does end its sessions — they are its children;
  on Unix, the stopping daemon sends `SIGHUP` to each running session's
  process group (agent or terminal) and waits up to 3 seconds before
  killing any survivor, keeping their rows resumable — and the new daemon
  respawns every session the database still lists as active as soon as it
  starts, under the same id and name, resuming the harness conversation
  where the platform supports it. That includes a
  systemd stop or machine restart: every session comes back after the
  restart in its own harness conversation, and `canopy setup` upgrades an
  old unit file so the stop does not end them in the first place. A terminal comes back
  in its working directory with a clean pane and a fresh prompt — no stored
  output is replayed into it.
  While the TUI runs, a dropped daemon connection is retried on its own
  (0.5 s doubling up to 5 s) and the sidebar re-lists what the daemon still
  has; sessions started or closed from another TUI appear in, or leave, the
  sidebar live. When the daemon speaks an incompatible session protocol the
  footer shows `canopy daemon speaks session protocol <n>; restart the
  daemon (canopy daemon restart)` and nothing attaches until the restarted
  daemon matches.
- **Failed launches stay in the TUI** — when opening a session fails (the
  daemon is down or restarting, the hub is unreachable, the session list
  cannot be refreshed), the footer shows `Could not open session: <cause>`
  and the TUI keeps running instead of exiting; the same error is appended
  to `~/.canopy/logs/tui.log`. Fix the cause and reopen the dialog to try
  again.
- **A busy database never blocks the open** — the launchpad's mission
  bookkeeping row is not required for the session to run: when the database
  stays locked past the 5 s busy timeout the session still opens, selected
  and focused, and the failed row is skipped instead of failing the open.
  That mission is missing from the launchpad's recent-mission list the next
  time it opens.

## Startup checks and diagnostics

- **Daemon version check** — at startup the TUI compares its own version
  with the one the daemon recorded (the same version `canopy daemon status`
  prints). On a mismatch a blocking notice names both versions; when the
  daemon's version cannot be read at all the notice says so and names the
  TUI's version. `R` restarts the daemon and re-checks, `Esc` dismisses the
  notice for this run.
- **Panic log** — if the TUI itself panics, the terminal is restored (raw
  mode off, alternate screen left, mouse capture and bracketed paste
  disabled) and the panic, with its file:line:col location and its
  backtrace, is appended to `~/.canopy/logs/tui-panic.log`.
- **Performance log** — opt-in via `tui.perf_log` (Settings tab, applied at
  once) or `CANOPY_TUI_PERF=1`. While on, the TUI appends one line per slow
  event to `~/.canopy/logs/tui-perf.log` (mode `0600`): a frame draw over
  16 ms (with the slowest panel name), a fast refresh over 5 ms, a slow
  refresh over 100 ms, or an input dispatch over 20 ms — each with the
  session count and terminal size — plus one summary line every 60 s
  (frame count, p50/p95 draw ms, fingerprint skips, slow refreshes). At
  5 MiB the log rotates to `tui-perf.log.1`. Only panel names and numbers
  are recorded, never screen text. `canopy doctor` prints the log path and
  whether the log is enabled.

## Terminal sessions

- **Warp-like input** — keystrokes accumulate in the input box and are
  sent to the shell on `Enter`, with per-session history (`↑↓`) and
  cross-session autocomplete. The box grows with the command, up to 8
  rows; past that it scrolls to keep the cursor in view. When the folder
  path would take more than half the box, it is shortened from the left
  with an ellipsis (`…/`), keeping the last folder.
- **While a command runs the box withdraws** — from `Enter` until the
  shell is back at an idle prompt, every keystroke (and paste) goes
  straight to the running program, so wizards, `y/n` questions, and
  long commands just work. The box returns empty at the next prompt.
- **A program in the foreground takes the keys** — the hub reports which
  process group holds the terminal. While a program other than the shell
  is in the foreground (an assistant that paints its own `❯` or `> `
  prompt, an editor, a wizard), the box is off and every key, including
  the arrows, goes to that program, whether the program was started from
  the box or typed directly. The box returns when the shell is in the
  foreground again. Where the terminal's foreground cannot be read, the
  screen decides instead: the box waits for the echo of the command just
  sent, then returns at an idle shell prompt.
- **The shell's own prompt always shows the box** — in a session where no
  program was run, or once the shell has the foreground back.
- **`Ctrl+W` toggles native mode** as a manual override in both
  directions; the next submit or prompt return re-asserts the automatic
  rule.

## Monitoring

- **Agent status colors** — teal for working (recent output), blue for
  idle, red for failed, gray for exited. A running session whose daemon
  connection dropped shows dim gray until it reconnects. The sidebar shows
  a colored gutter bar per agent.
- **Focus pill placement** — the `Focus`/`Preview` pill (the `following`/
  `inspecting` badge in graph view) sits right-aligned on the panel's first row,
  after the session name (or the graph name in graph view), so it never
  covers the text there. For sessions, when the panel is too narrow for both,
  the pill is dropped and the name stays. In graph view's header row, the left
  text is truncated with `…` so the `following`/`inspecting` badge stays
  (dropping the badge only at extreme widths). The `classic` (bordered) theme
  is unchanged: its border title keeps `Focus`/`Preview` (and
  `Auto-follow`/`Manual` in graph view).
- **System dashboard** — CPU, memory, disk, GPU (NVIDIA/Linux/macOS) and
  temperatures with amber/red alert thresholds. Under WSL, metrics come
  from the Windows host via PowerShell. With no reading the CPU row
  omits the temperature span; `agent` `status` reports the reading and its
  `cpu_temp_source`. Where ACPI thermal zones report nothing on
  Windows/WSL, `canopy doctor` notes (informational): run
  LibreHardwareMonitor (WMI on) to expose CPU temperature.
- **Live graph view** — real-time graph rendering of the running graph's
  current spec, auto-following the active node. Switching graphs immediately
  restores that graph's cached view when available; while an uncached graph
  loads, the last view stays visible until its snapshot arrives. When the
  engine moves to a new node, the view centres that node's whole box (a tall
  collapsed ensemble included) in the panel; your own scroll is left alone
  until the next node change. Manual node inspection shows per-node run info (status,
  elapsed time, iteration; a node parked on a named mutex shows `waiting`
  with a `waiting for:` line naming each resource and who holds it).
  `f` (or `Esc`) returns to `following` from `inspecting`; moving the selection
  or scrolling (with keys or the mouse wheel) switches to `inspecting`. The
  graph is drawn as one main path read from top to bottom. Each ensemble counts
  as one node. The path starts at the entry node and follows forward edges:
  first the route the current run took, then the branch holding the active or
  latest run, then `Pass`, `Always`, and the `Route` whose way to the end is
  longest (ties break by position, then id). `Fail`/`Error` edges are followed
  only when a node has no other forward edge. Two or more `Pass`/`Always` edges
  that leave one node and meet again draw as side-by-side columns between a
  split and a merge (or indented tracks one under the other when columns do
  not fit), and the path resumes at the merge. Nodes outside the path are
  listed below as `Not taken` (grouped under the exit that leads to them with
  a count) or `Unreachable (N)`. Each node takes one full-width bar colored by
  kind: a node that has run has a kind-tinted ground (check/gate,
  agent/join/ensemble, router/deliver, approval) with a bold name and a
  kind-colored left `▌` edge; a node that has not run shares a neutral ground
  with muted name, mark, and left edge. Each bar shows the state mark, the name
  (cut with `…` before the duration when space is short), the round count as
  `×N` when more than one (amber at 3 or more rounds), and the duration. The
  connector between two nodes that have run is a heavy teal `┃`; any other
  connector is a thin muted `│`. The active node renders as a rounded two-line
  card (two columns wider than the bars on each side), with a teal border on a
  ground tinted slightly apart from finished agent nodes, its mark and running
  time in amber, bold name, dim model, and faint round. The muted `│` connector
  entering it carries the travelling amber `●` dot and ends at an amber `▼` on
  the card's top border. The error background and red border are reserved for
  failed nodes, and a waiting node uses the warning ground with an amber border
  and mark. While inspecting, the selected node shows `▸` and a reversed row.
  On a graph that has never run, every node is pending (`○`) with the first node
  selected. The active card works both on the main path and inside fork
  branches. A failed run shows `failed` in the header and renders the stopping
  node as a red rounded card with bold red `✗`, its round, the first line of
  its error, and the `t output` hint; when following a failed graph, the strip
  selects the spec that failed most recently with its failed node in view,
  every failed spec shows `✗`, the shown failed spec uses the current-spec
  style, and pending specs never show `▶`. Waiting for approval shows
  `waiting for you` in the header and renders the gate as a rounded card with
  `?`, the waiting time, and `a approve · R reject` (with the prompt and
  artifacts in the detail card and no travelling dot). Paused and pausing runs
  show `paused · c retry · C skip` or `pausing` (naming the nodes waited for)
  with no travelling dot. Exits other than the main one appear as text to the
  right of the node (truncated with `…` when space is short, and omitted when
  the pane is very narrow). A node outside the main path reached by two or more
  distinct sources through `Error` edges is treated as a recovery node
  regardless of any other incoming conditions: its `Error` exits are omitted
  beside each node (and in compact-rail inline details) and listed once on the
  `on error → <names>` line above the event log (faint until an `Error` edge to
  a recovery node is taken in the current run, when it turns red), while exits
  to it by any other condition stay beside the node that has them. At most one
  taken return arc is drawn on the left side — for the selected node while
  inspecting, else the hovered node, else the active node while following — as
  `╭╌╌▶`, `┆`, `╰╌╌` with its condition label in bold to the left of the
  vertical line at its middle row when space allows (red for `fail`/`error`,
  turquoise for any other taken return), and clipped at the viewport edge with
  `↑`/`↓` and the off-screen node's name when its other end is off screen.
  Untaken return arcs are not drawn; they appear only as exits. In a taken
  exit, only the word `fail` or `error` is red and the target is in normal ink;
  other taken exits are in normal ink. Untaken exits are dim for nodes that
  have run and faint for nodes that have not run. A self-edge renders beside
  the node as `<condition> ↺`. Exits, the detail card, and the event log name
  an ensemble by its ensemble name (once per exit condition); member events in
  the log name the ensemble and model, and the quorum event is shown (as
  `decision` in the detail column) only when its result differs from the member
  that finished last. From 100 columns of panel width upward, a rounded-border
  detail card sits on the right (34–44 columns, leaving at least 64 columns
  for the drawing plus a 2-column gap) showing the focused node (the selected
  one while inspecting, the active one while following — falling back to the
  pending gate when awaiting approval — or the first node on a never-run
  graph): it carries the node name in the border, has no background tint of its
  own, keeps 1 column of side padding and a blank row top and bottom, and uses
  faint 10-column labels — `started` (time, optionally `by <crew>`) and
  `members` (numbered, model, state) when running, or `kind` (`quorum` for an
  ensemble join), optional `crew`, and `rounds` (numbered, result, duration,
  local time) when finished or selected — followed by any `waiting`, `route`,
  pending approval prompt/artifacts, and `if pass`/`if fail`/`if error` exits
  with targets (cut with `…` when they do not fit). `Not taken` (in faint ink,
  with one blank row above it) and `Unreachable` sit under the card when shown,
  or under the drawing when there is no card. Between 64 and 99 panel columns,
  the path keeps its connector drawing with no card and the detail footer
  below. `Not taken` groups start folded as one row per group with its count;
  `Enter` or a click on the group row opens and closes it, while moving the
  selection does not. At the bottom, a `── log ───` rule opens the event log
  listing the latest node runs of the current spec oldest first in aligned
  columns (time faint, node up to 12 columns in primary ink cut with `…`,
  result — `pass` blue, `fail`/`error` red, `started`/`waiting`/`interrupted`
  amber — and dim detail): 5 rows at 40 terminal rows or more, 3 rows from 24
  to 39 rows, and none below 24 (using the graph panel height when the output
  pane is stacked below 140 columns); a graph with no runs shows `no runs yet`.
  Whenever the graph panel is under 64 columns — on narrow terminals or when
  the output pane narrows the graph — nodes stack on consecutive rows with a
  left rail using the same grounds, edges, and line colors, carrying the
  travelling dot (while running only), inline return text (such as `fail ↩
  Implementer`), round count (such as `×3`) before the duration on every row
  with the name truncated first, indented tracks for parallel branches, 2–3
  inline detail lines under the selected node when inspecting without room for
  the right card, and the last column reserved for scroll marks `▲`/`▼` so
  they never cover row text. At 24 terminal rows or more, the active node in
  the rail is a rounded bordered two-row card (name and running time, then
  model and return) with the travelling dot entering it from the rail; below 24
  rows it is a single borderless row (name, return, and running time). Under 80
  columns the spec strip is one row centered on the current spec with as many
  neighbours on each side as fit (free room spills to the other side at either
  end) and `…` marking hidden specs on each side, and the narrow footer keeps
  `f follow` when inspecting (alongside wide `Esc auto`). State and kind never
  depend on colour alone: with 16 colours tinted backgrounds are dropped while
  marks stay (and light themes switch to high-contrast tokens), and with
  `NO_COLOR` (or `TERM=dumb`) colors reset while selection uses `▸` plus
  reverse video. The pinned header has the state mark, graph name, non-zero
  progress counts (such as `31/42 done · 2 skipped`), any attention status
  (`autorun`, `blocked`, `paused`, `pausing`, or `waiting for you` — plain
  `running` is omitted), and the `following`/`inspecting` badge, followed by
  the spec strip (one mark and one space per spec, with the shown spec as a
  bold amber mark without brackets) and one row showing the spec code in bold
  (without brackets) and its title cut with `…`, plus the 4-kind legend
  (`agent`, `check`, `router`, `approval`) right-aligned at 100 columns or
  wider (omitted under 100 columns). The `Workdir:` row, blank row, and `Graph`
  heading are omitted from this view.
  Hidden nodes above and below the viewport are counted at the edges (`▲N`/`▼N`).
  Mouse hover, click (selecting the first member for an ensemble) and `Enter`
  work on every node, including those in columns and off-path lists. When
  animations are off or paused, the active highlight stays static with no
  travelling dot.
- **Output pane** — `t` opens a read-only viewer beside the live graph that
  streams the highlighted node's stdout/stderr as the engine writes it (agent
  nodes and check nodes alike). In `following` mode the pane retargets node by
  node as the graph advances; in `inspecting` mode it shows whichever node you
  select. `Enter` in `inspecting` mode toggles the pane on the selected node, or
  opens and closes a selected `Not taken` group row (in `following` mode `Enter`
  enters `inspecting` mode). The layout tiles at
  140 columns or wider (graph left, pane right) and stacks below that.
  `PageUp`/`PageDown` scroll by half a screen, `End` returns to the live
  edge, and `,`/`.` step through an ensemble's members. Opening, closing or
  switching the pane never writes to a run.
- **Crews face** — pin a panel face with the `pinned_panel_face` setting
  (F1 → Settings → TUI Appearance); **crews** is shown by pinning
  `crews` there (never selected automatically). It lists every
  harness/model pair in use with its effective availability — `●`
  available, `○` unavailable, `◐` expired — its
  reason and expiry, and how many graphs and crews use it, plus every crew
  with its member and binding counts. Click the panel to focus it, then `Tab`
  switches between the Pairs and Crews sections. In Pairs, `Space` toggles the
  selected pair, `e` marks it unavailable with a reason and an optional
  `YYYY-MM-DD HH:MM` expiry, and `p` marks its whole provider prefix
  unavailable (showing how many pairs that covers first). In Crews, `Enter`
  expands a crew to its ordered members and bindings, `a` adds a member from
  the model picker, `d` removes one (refused when it would empty the crew),
  and `Shift+↑`/`Shift+↓` reorder members. Every roster and crew write goes
  through the daemon — the face never touches SQLite — and the view refreshes
  without blocking while a call is in flight.
- **Idle visuals** — Brian's Brain cellular automaton, drawn as Braille
  glyphs and seeded by the cursor at a fixed step rate, plus animated
  kaomoji status messages (whimsg). With no live event, messages come from
  curated forest-voice phrases — idle, busy or scrolling to match what the
  TUI is doing — and about a quarter of them are deliberate jokes. When
  something just happened, a real-event message takes over instead, naming
  the agent, graph, or spec involved (a failure never gets a joke). The header
  title (`harness-canopy`) and those kaomoji share one slow sweep: a dark
  highlight travels across the letters, then the text rests for 2 seconds
  before the next sweep.

## Gamification

Canopy tracks 24 achievement-style missions across five categories:

| Category | Missions | Examples |
|---|---|---|
| **Environment** | 4 | Firefly Catcher, Harness Master, Canopy Explorer, Multitasker |
| **Intelligence** | 6 | World Connector, Data Architect, Deep Searcher, Digital Archeologist |
| **Projects** | 3 | Project Polyglot, The Gardener, Data Hoarder |
| **Graph** | 4 | Automation Engineer, Pipeline Pilot, Parallel Vision, Graph Survivor |
| **SysInfo** | 7 | Full Throttle, Nuclear Winter, VRAM Squeezer, YOLO Pilot |

Missions are checked automatically during normal TUI operation — no
manual action required. Progress is persisted in the database and
visible in the TUI's gamification panel. `canopy missions [--json]`
lists the same missions read-only from the command line (see
[CLI Reference](cli-reference.md#missions)).

Two missions to know by their exact challenge: **The Gardener** —
update descriptions or tags for 5+ different projects (via the
`project` tool's `update` action); **Parallel Vision** — run a graph with a
parallel ensemble. On systems with no CPU temperature sensor (such as
WSL), **Nuclear Winter** shows as `not measurable on this system`.

Press **F1** to open the **Canopy hub**, a centered tabbed dialog:
**Settings** edits every registry setting in place (with the value's apply
mode and status), **Keys** is a grouped reference of every shortcut the TUI
handles, **Missions & stats** lists all the missions above — unlocked
ones in full colour, locked ones dimmed — **Shelf** lists the files
agents have sent (see below), **Remote** is everything `canopy remote`
does (see below), **Calendar** merges personal events, read-only `.ics`
feeds, schedules, missed runs, and milestones (see below), **Approvals**
lists every pending approval of every graph (see below), and **Help**
is the full shortcut reference — sessions and navigation, prompting, and
hub and tools — scrolling with `↑`/`↓` (or `j`/`k`) when it overflows,
explains graphs in one
line, and resets the first-run hints (`r` or click). `Shift+←`/`Shift+→`
switch tabs, as everywhere else in Canopy; `Tab`/`Shift+Tab` and `1`–`8`
also switch, so every tab (Help included) stays reachable on narrow
terminals where the tab bar hides and the title names the tab instead.
The `internal_model.*` rows configure the shared internal model of the four
capabilities: `spec_review`, `help`, `gardener` and `gardener_review`. Each
capability takes a target of kind model, crew or ensemble (`mode = ensemble`
over a crew), plus `min_pass`, `timeout_secs` and `enabled`; see
`canopy config list` and the Settings reference in `docs/cli-reference.md`.
Each row shows its source after the value, the same text `config list`
reports: `source: exception`, `default`, `legacy:<key>` or `builtin`. Pressing
`r` on such a row resets it, and the row then shows the layer that takes over.

`F1` closes the hub from any state; `Esc` closes it from the top
level of every tab. `F1` works everywhere — including inside a focused
interactive session whose harness has claimed the keyboard (alternate screen
or the Kitty protocol) — the key opens the hub instead of being forwarded to
the session, and when a hint is showing its tip opens alongside the hub in
its own stacked popover (clicking the `[?]` marker does the same). The two
dismiss independently: `Esc` (or clicking `Esc: close`) closes the tip
first and a second `Esc` closes the hub, while `F1` closes both at once.
Hints appear one at a time as a pulsing `[?]` marker under
the empty start banner (`Ctrl+N`), beside the top-right quick-prompt tiles in
an open session (`F5`), and in the hub header (`?`). Each tip's `Got it`
(`y`/`Enter` outside the hub, or click) and `Hide all hints` (`n` or click)
actions persist
in `~/.canopy/usage.toml` (`hints_dismissed` and `hints_hidden`); hints stay
hidden on terminals under 80×20. Using a hinted action retires its hint:
opening the new-session dialog dismisses `Ctrl+N`, opening the `F5` menu
dismisses `F5`, and visiting the Help tab dismisses the hub hint.

In **Settings**, the `↑`/`↓` keys move within the focused column and `→` or
`Enter` step from the category list into its properties (`←` goes back, keeping
the same category selected). At the properties level `Enter` edits a number,
duration, string, format or path list, `Space` toggles a bool or cycles an enum
forward, and `r` resets the selected setting to its default. A path list edits
with `a` (add a folder), `d` (delete) and `Shift+↑`/`Shift+↓` (reorder). `/`
filters every group by key or description. Each change goes through the daemon;
a refused value keeps the old one and the daemon's message shows in the status
line. `←`/`→` never change a value.

In **Remote** (`F1`, then `5`), `↑`/`↓` (or `j`/`k`) move over the GitHub,
Remote control, Relay and Pair rows plus one row per paired device and one
row per trusted GitHub profile. `Enter`
on GitHub starts the device flow while signed out (the row shows the user
code and `https://github.com/login/device` until it completes or expires);
`Enter` on Remote control flips the relay switch (disabled while signed
out); Relay only reports the phase (`connected`, `connecting`,
`token rejected: sign in again`, `relay rejected: see remote status`,
`off`); `Enter` on Pair a device shows the
fresh code with its link, QR and countdown in an overlay (`Esc` hides it,
the code stays valid); a plain click on the code or the link copies the whole
text, even when the overlay shows it truncated, and a drag across it copies
the same way. A link is underlined while the pointer is on it. The copy is
confirmed by `Copiado` next to it for two seconds (`Copied` when your system
language is not Spanish). While signed out, switched off, or not connected,
the overlay shows the refusal and its fix instead of a code. Each device row shows its label, id, local paired time (`HH:MM`),
local last seen time (`HH:MM`) and `live` while a peer is open; `d` disconnects its live peer at once
(the pairing stays), `r` revokes it behind a `y`/`n`
confirmation (`Enter` also confirms, `Esc` cancels); both report success
or the exact error inline. Each trusted row shows a guest login, whether
its live guest peer is `connected` or `offline`, its grant (`all sessions (write)`
or `all sessions (view)`, or each named session as `name:w` for write or
`name:v` for view, or `no sessions`), and `upload` when it may upload files.
`p` on a trusted row opens that guest's permission list: one entry per named
session (or the single all-sessions entry), each shown as `write` or `view`.
`↑`/`↓` move over the entries and `Space` flips the highlighted one between
view and write at once; `Esc` closes the list. A refused change shows its
error inline and the entry keeps its stored mark, and the list refreshes with
the rest of the tab, so a change made from the phone shows here too.
`t` trusts a new profile through a form (username, comma-separated sessions,
an all-sessions toggle flipped with `a`, an upload toggle flipped with `u`,
a write toggle flipped with `w` or `Space`, and a comma-separated write
sessions list for the sessions that accept input; `Tab` moves, `Enter` saves,
`Esc` cancels; a new profile with neither write field set is view-only),
`Enter` on a
trusted row edits its grant, and `r` forgets it behind a `y`/`n`
confirmation. A changed grant reaches the login's live guest peers within
about a second, without a reconnect: a narrowed grant removes its sessions
from the guest, and only a grant left with no session (or a removed trust)
closes its live guest peers. While any device is
live the sidebar header shows `⇄ n`.

In **Approvals** (`F1`, then `7`) the tab lists every approval waiting for a
decision, across all graphs, one row each: the graph, the item (its idea
title, or the spec name), the node that asked, and how long it has waited
(`now`, `5m`, `3h`, `2d`). The tab title and the tab bar count them, as
`Approvals (3)`. `↑`/`↓` select a row (no wrap). `Enter` or `a` opens the
decision dialog for the selected row with **Approve** focused; `R` opens it
with **Reject** focused; a click selects a row, and a second click on the
selected row opens it. The dialog is the same one a graph's own gate uses:
`Tab` switches the decision, typing adds a comment, `Enter` confirms, `Esc`
cancels. Every decision re-reads the list at once. The list refreshes while
Canopy runs, hub open or not: each new approval raises one toast,
`Approval waiting: <graph> · <item>`, and the first load announces the
approvals already waiting as one toast, `<n> approvals waiting`. An approval
that leaves the list and comes back is not announced again. Approval toasts
have no Snooze button.

In **Calendar** (`F1`, then `6`), `←`/`→` (or `h`/`l`, `m`, or clicking the
**Timeline** / **Milestones** pills) switches between the unified 14-day
**Timeline** and per-project **Milestones** grouped by project — the footer
names the `←/→` switch. `↑`/`↓` (or `j`/`k`, or a click) select a
row. The Timeline merges personal events, cached `.ics` feed items, next
`cron` graph runs, pending and missed one-shot `at` graph runs, and pending
scheduled prompts — tagged `[event]`, `[ics:<feed>]`, `[cron]`, `[graph-at]`,
`[missed]`, and `[prompt]` — over the next 14 days; missed runs stay pinned at
the top. External feeds are read-only and configured in
`~/.canopy/config.toml`:

```toml
[[calendar.feeds]]
name = "Work"
source = "https://example.com/calendar.ics" # or a local path
refresh_minutes = 15 # optional; defaults to 15
```

The daemon refreshes each feed at startup and on its interval; if a feed
cannot be fetched, it logs a warning and keeps the last cached entries.

In Timeline, `d` dismisses an event or feed item, `s` snoozes it
for 5 minutes, `r` runs a `[missed]` one-shot `at` graph run immediately via the
daemon, and `a` opens the inline add form. In Milestones, `Space` cycles status
(`planned` → `active` → `done`) and `a` opens the inline add-milestone form.
The add form uses `Tab`/`Up`/`Down` to move fields, `Enter` to save, and `Esc`
to cancel.

### Session shelf

- **Sending** — an agent delivers files to its session with the MCP tool
  `shelf` (action `send`): 1..10 absolute paths per call, up to 20 MiB each.
  Only files inside the sending session's own workdir, the target session's
  workdir when `session_id` names a resolvable session, or the shelf
  directory are accepted — paths outside them, secret-looking names (`daemon.token`,
  `*.key`, `*.pem`, `id_*`), and files under the canopy data directory
  outside the shelf are refused with code `forbidden`.
  Any type is accepted; PNG, JPEG, GIF, WebP and SVG keep their content
  recognition, and MP4, WebM and QuickTime video, MP3, WAV, M4A and Ogg
  audio, and PDF are recognised from the file's content for display. A
  `.md`/`.markdown` or `.html`/`.htm` UTF-8 text file is listed as
  `text/markdown` or `text/html`; content wins over the extension, so
  anything else stays `application/octet-stream`. A trusted remote guest
  with the `upload` grant sends files into its granted sessions through the
  `shelf_put_*` protocol frames; the session gets one `📎 the user
  attached …` line and the file lands with origin `user`.
- **Reading** — an agent lists a shelf with `shelf` (action `list`, which
  includes `seen`, `seen_at`, `comment_count`, and `decision` on each item)
  and reads one file with `shelf` (action `read`) (text as UTF-8, binary as
  base64 capped at 1 MiB). A file whose bytes on disk no longer match its
  recorded size lists with `damaged: true` (and carries no `path` on owner
  protocol frames), fails `read` and download with a `damaged` error instead
  of returning empty or wrong bytes, and can still be deleted. With `shelf` (action `feedback`, all optional:
  `file_id`, `session_id`, `new_only`) it reads the owner's review of the
  files it sent — seen times, comments and decisions with their times and
  origins — when the owner asks; `new_only` returns only what it has not
  read yet. A decision covers that exact file, identified by its `sha256`,
  and nothing else: a file replaced by a new version starts with no
  decision.
- **Deleting** — an agent removes one file of its own session's shelf with
  `shelf` (action `delete`, `file_id`); the file is deleted for good, and an
  unknown file id, or one that belongs to another session, is refused.
- **Reviewing** — the owner reviews in the hub's **Shelf** tab (`c` to
  comment, `a` to approve, `r` to request changes), in a paired owner
  device's viewer (mark seen, comment, delete a comment, set or clear the
  decision), or by opening the file with `canopy shelf open` in a terminal
  outside a Canopy session (marks it seen). An agent's `read` and a guest's
  download never count as seen.
  Comments hold up to 2,000 characters with an optional time mark in
  seconds on video and audio files (a time mark on any other file, and a
  negative mark, are refused); the decision is `approved` or
  `changes_requested`. Comments and decisions on a session's files reach
  that session as one message 2 minutes after the latest one (each new one
  restarts the wait), grouped by file with the file name and id, the
  decision, and each comment quoted on one line with its mark as `m:ss`;
  past 4,000 characters the message lists per-file comment counts and
  points at `shelf` `feedback` instead. A comment deleted or a decision
  cleared before the message leaves is not in it, and marking a file seen
  sends no message. The pending message survives a daemon restart; when
  the session is not live it waits and arrives as one message when the
  session returns, while a file on the host shelf sends no message.
  Unless `shelf.feedback_notice` is off — the review is kept and readable
  with `shelf` `feedback` all the same. What the sending session reads
  with `feedback` is taken out of its pending message, and a message left
  empty is not sent. Deleting a file removes its review rows too.
- **Listing** — the hub's **Shelf** tab (`F1`, then `4`) lists the files
  agents have sent — the host shelf plus one per session, merged newest
  first — with local arrival time (`HH:MM`), sender, name, size, caption, an unseen marker
  (`●`), comment count when non-zero, and decision sign+word (`✓ approved`
  or `✎ changes`). The tab title shows `Shelf (N)` while `N` files have not
  been seen yet. The detail pane below the list shows the selected file's
  decision and its comments oldest first with local dates (`%Y-%m-%d %H:%M`) and
  optional media timestamps (`m:ss` or `h:mm:ss`).
- **Keys & mouse** — every action below is also clickable on the filter bar,
  row list (clicking an unselected row selects it; clicking the selected row
  opens it), action strip, confirmations, and comment box:

| Key | Action |
|-----|--------|
| `↑`/`↓`, `j`/`k` | Move selection (marks seen outside the `Unseen` filter) |
| `Enter`, `Space` | Open the selected file with the system viewer (`open` on macOS, `xdg-open` on Linux, `wslview`/`explorer.exe` via `wslpath` under WSL) and mark it seen |
| `f` | Cycle filter: `All` → `Unseen` → `Changes` → `All` |
| `c` | Open the multi-line comment box (`Enter` newline, `Ctrl+S` send, `Esc` cancel; `Tab` toggles optional `ss`/`m:ss`/`h:mm:ss` time field on audio/video files) |
| `a` | Approve the selected file behind a `y`/`n` confirmation naming the file; pressing `a` when already approved clears the decision |
| `r` | Open the comment box to request changes (saving `changes_requested` with the comment on `Ctrl+S`); pressing `r` when already `changes_requested` clears the decision |
| `m` | Toggle a mark (`✓`) on the selected row |
| `A` | Mark every visible file of the selected file's session (including host files) — moved from `a` |
| `d` | Delete marked files (or the selected file when none are marked) behind a `y`/`n` confirmation naming the file or count |
| `Y` | Copy the selected file's absolute path — moved from `c` |

- **Filtering & decisions** — `All` shows every file, `Unseen` shows files
  not yet marked seen, and `Changes` shows files whose decision is
  `changes_requested`. Opening a file (`Enter`/`Space`) marks it seen; navigating to a
  file outside the `Unseen` filter marks it seen as its detail shows.
  Decisions (`approved`, `changes_requested`) are toggled off by pressing
  the key of the current decision (`a` or `r`). A viewer that fails or is missing raises
  a toast naming the file and the error — which carries the path — instead of
  crashing the TUI.
- **Confirming** — while a `y`/`n` prompt (delete or approve) is open, every
  key answers it: `y`/`Enter` confirms, `n`/`Esc` cancels, and nothing else
  moves — not even a tab switch. While the comment box is open, it owns every
  key: `Enter` adds a newline (or leaves the time field), `Tab` toggles the
  optional time field on audio/video files (ASCII digits only: `ss`, `m:ss`
  with two-digit seconds `< 60`, or `h:mm:ss` with two-digit minutes and
  seconds `< 60`; anything else shows `Use ss, m:ss, or h:mm:ss`), `Ctrl+S`
  sends, and `Esc` cancels without closing the hub. Scroll wheel input is
  ignored while a prompt or the comment box is open.
- **Arrivals** — a file sent while the TUI runs joins the list live and
  shows a `📎 <name> — <from>` toast for five seconds, wherever you are in
  the TUI.
- **Lifetime** — a session's files are kept until 7 days after the session
  is removed, and the whole shelf is capped at 1 GiB: when a new file
  would exceed it, the oldest files are pruned first.

## Projects sidebar

The sidebar shows sections for the selected project:

- **Graphs** — active graphs with spec progress (done/total) and current
  spec indicator. Selecting a graph opens the live graph view.
- **Backlog** — standalone specs tagged to the project's workdir, not
  yet assigned to any graph. A spec with a type shows its code as a badge
  before the name (`[FIX-7] open F1 from inside a session`), followed by its
  type and scope dimmed (`(fix:tui)`). Legacy specs without a type show the
  name alone.
- **History** — completed and failed graphs for the project.

Sections are automatically filtered by the selected project's workdir.

## Knowledge tab

The sidebar's **Knowledge** tab lists the registered projects, most recently
active first — a project's last activity is the newest of its registration,
its indexing, its knowledge entries and its project history, so the projects
you are actually working on stay at the top instead of being buried under old
ones. Each row's first meta line shows how long ago that was, before the
project hash. A project whose directory no longer exists shows a `[missing]`
badge after its name in the list and the project views until the directory
is back — run `project` `check_health` (or `canopy project check-health`)
to re-check, and `project` `remap` to point it at its new path.

Typing a plain letter filters the list the way a file browser does: the filter
matches project names case-insensitively, the list keeps its recency order, and
the selection jumps to the first match. The panel title shows the live
`/ filter`, and `No project matches "<filter>"` appears when nothing does.
`Backspace` removes the last character, and `Esc` clears a non-empty filter
instead of leaving for the Home screen. Because every letter has to be
typable on this one list, the single-letter shortcuts it used to carry don't
apply there: arrows, `Enter` and `Esc` still do, the relation dialog moves to
`Ctrl+R`, and leaving the Knowledge tab clears the filter.

Once a project is entered, its **Knowledge** tab lists every fact and pattern
of that project as a row: a `[fact]`/`[pattern]` badge in its kind colour, the
title in bold, and how long ago the entry was last updated. `↑↓` moves the
selection and the list scrolls to keep it visible (showing `n / total` on its
first row), and clicking a row selects it. `Enter` opens a read-only viewer for
the selected entry — `↑↓` and `PageUp`/`PageDown` scroll the body, `e` closes
the viewer and opens the entry for editing, and `Esc` returns to the list with
the same row still selected. The list's own keys keep working on the selected
row: `/` filters, `n` creates, `e` edits and `F4` deletes.

## Moving context around

- **Scheduled delivery** — `Shift+Enter` (requires Kitty keyboard
  enhancement protocol support) opens a time picker to send the prompt
  at a chosen hour instead of immediately. Falls back to `Ctrl+S` on
  terminals without Kitty protocol. Schedules can also be made from the remote.
- **Context transfer** — a two-step modal (preview → agent picker)
  transfers a bounded summary (up to 12,000 characters) between agents while
  preserving session state and scrollback. In the preview step, toggle any
  combination of the three parts — header, visible screen tail (up to 120
  lines), and last user prompt (up to 1,500 characters) — with `↑↓` and
  `Space`.
- **RAG transfer** — send semantic search results to another agent as
  injected context.
- **Prompt builder** — structured prompt templates with configurable
  sections (instruction, context, resources, examples) and @-mention
  agent references. Press `Ctrl+L` to recall the last prompt you sent
  in the current project, restoring the full prompt text and tools.
  A new agent session opens directly in its harness — the prompt
  builder no longer opens on its own (`Ctrl+B` opens it on demand).
  The Tools picker (opened from the `Tools` section in
  the section-add menu) lists canopy's skills as `[canopy]:<name>` (store entries plus migrated redirect stubs, name-sorted, local
  cache only — no network). The store is the single source of truth: a disk copy whose name the store carries is skipped, and a plain stale copy contributes nothing — only redirect stubs surface alongside the store rows.
  Selecting a `[canopy]:` entry renders
  `canopy skill <name> — load it with \`canopy skill get <name>\`` in the
  built prompt's tools block, so the agent fetches it via the CLI. Pasting text (including
  multi-line or long text) inserts directly at the cursor in the focused
  section — or into the **Raw** tab's buffer when the Raw tab is active —
  with line endings normalized to `\n`, so arrow keys, `Home`/`End`
  (jumping to the start or end of the current logical line), `Enter`,
  and `Backspace` keep editing the full text immediately. `Ctrl+V` (or `Alt+V`, for
  terminals that bind `Ctrl+V` to text paste) attaches the clipboard image,
  and pasting or dropping image-file paths attaches those files instead of
  inserting text; attachments ride along as `<image path="…"/>` lines in a
  trailing attachments block every harness CLI can open. Attached images are
  stored on the target session's shelf as `prompt-<timestamp>-<n>.<ext>`
  (so they also show in the hub Shelf tab), at most 10 per prompt and
  20 MiB each — past either limit an inline error appears and nothing
  attaches. They render as `[img 1 · 120 KB]` chips under the sections:
  `Tab` reaches the row, `←`/`→` move along it and `Backspace`/`Delete`
  removes the focused chip (the shelf copy stays). Attachments persist with
  the draft across close/reopen, recall and scheduled sends. When the selected
  session has pending scheduled sends, `Ctrl+P` browses the list: `Enter`
  loads an entry for in-place editing (preserved across `Esc`/reopen while
  still pending), and `d`, `Delete`, `Backspace`, or `Ctrl+K` cancels and
  deletes it.
- **Ready prompts** — a passive vertical column of single-character
  letter tiles (`C` `S` `A` …) sits on the top-right edge of the
  focused session's border, outside the work area: hovering a tile
  shows its name and one-line description to the left of the tile
  column (clamped inside the screen and above any warp input box,
  hiding when the pointer leaves, without stealing focus or keystrokes),
  and hovering the `+` overflow tile shows `more prompts`. A mouse
  click, a letter, or `Enter` in the menu sends that prompt to a harness
  session as one message: it is submitted at once, with nothing more to
  press. Multi-line prompts arrive as one message. If the session's input
  box holds text you have not sent, the prompt is not sent and nothing is
  written to the session; the status line asks you to finish or clear the
  current prompt first, and your unsent text stays as it was. In a plain
  terminal session the prompt is inserted at the cursor without being
  submitted. The set is canopy's built-in prompts
  (`context`, `schedule`, `save`, `graph`, `tutor`, `recap`, `handoff`)
  plus every `*.md` file in `~/.canopy/prompts/quick/` (named by file
  stem, sorted; a file whose stem matches a built-in overrides that
  built-in's description and body). The `handoff` prompt saves its handoff
  with `handoff_save` and delivers it at once to the receiving session; if
  you have not named that session, the agent lists the live sessions and
  asks you once which one receives it. Without canopy's tools it writes the
  handoff to a file and says the path. Each prompt is chosen by the first
  free letter of its own name (`c` for context, `s` for schedule, `a`
  for save, `g` for graph, `t` for tutor, `r` for recap, `h` for
  handoff): names are scanned in set order, an already-taken letter is
  skipped for the next free one, and `y`/`n` are never assigned. A
  prompt with no free letter shows `•` and is reached with the arrows.
  User files may declare an optional `description:` line inside
  `---` front-matter (the front-matter block is stripped from the
  inserted body), or fall back to the first non-empty line of the body.
  `F5` opens the same set as a menu dialog listing each letter, name
  and one-line description: pressing a letter chooses that prompt,
  `↑`/`↓` + `Enter` (or a click) picks any row, `Esc` closes. Choosing a
  row follows the same rules as a tile. There is
  no builder tile; `Ctrl+B` opens the prompt builder. When
  there are more than 9 items or fewer rows than items the last tile is
  a `+` overflow marker (which opens the menu); when no column fits
  outside the work area the tiles hide entirely.
- **Canopy protocol — once per session** — the builder prepends the
  `[CANOPY]` session-start protocol to the *first* prompt of an
  interactive session, never to the ones that follow. That fact is stored
  with the session id in the database, so it survives restarting canopy
  and resuming the session: a conversation that already carries the
  protocol does not receive it again, and a resumed conversation keeps its
  session id, so the flag travels with it. When the protocol is
  *not* due, the builder shows nothing extra about it.
- **Launchpad** — start new sessions with previous-mission recovery and
  auto-injected context.

## Graphs in the TUI

The graph editor allows inline editing of node config JSON with
validation. See [Graphs](graphs.md) for the engine itself.

The right **Activity** panel stacks running or blocked graph cards with
subagent cards, upcoming calendar and scheduled items, and recent Canopy
events. Empty sections are
omitted so the remaining activity uses the available height; on short panels
the graph section takes priority. Upcoming items include calendar events and
`.ics` meetings, scheduled prompts, cron and one-shot graph runs, and missed
runs. Recent rows include spec and graph outcomes, session starts and renames,
and fired calendar reminders. Graph cards remain clickable to open the
selected graph's live view.

The right (graph-face) panel shows one card per running, pausing,
or awaiting-approval graph — every active graph visible at once — ordered by
most recent activity, followed by one card per uncollected, unexpired
subagent run (newest first). Each graph card shows the graph name with its
status icon (`▶` running, `‖` pausing, `?` awaiting approval with an
`awaiting approval` badge), the last two segments of its workdir, a
spec-queue counter (`done/total` specs, followed by `parked N` when N items wait at an approval node in `queue` mode) with a progress bar, and the
current spec's code and intent (`CODE intent`, the intent alone when the
spec has no code). The counter is the queue; the bar is the running
spec's progress through the graph's expected path — the nodes a spec is
defined to pass through. Only `pass`/`always`/router-route edges count
toward the path (fail and error edges, retry-back edges and verdict nodes
stay off it), and an ensemble counts as a single step (its join).

The bar has one segment per path node, in path order. Each segment is
full blocks ending in a half block (`█…█▌`), so the empty half column
separates it from the next. A passed node is a muted turquoise, a node
still to run is a dim grey, and the current node is the bright header
colour; while the graph awaits approval, the current node turns amber.
Only one node is current: the one with a run in progress that started
last (a tie goes to the later node in the path). While the spec runs and
no node is in progress, the current node is the first path node without
a passed run; once every node has passed, it is the last one. A paused
or failed graph has no bright segment, so its unfinished nodes stay
grey. Extra columns go one each to the first segments.

When the path has more nodes than columns, neighbouring passed segments
merge first, starting with the one farthest from the current node, then
neighbouring pending segments the same way; the current node never
merges. In a very narrow bar only the current segment, then the passed
and then the pending one are kept. A retried node never moves the bar
back: a node counts once it has a passed run. The bar reads all passed
once every spec has completed. With no spec running it rests all grey
over the next spec's path, and a graph with no nodes shows the counter
alone.
Each subagent card shows its status icon (`▶` running, `✓` finished, `✗`
failed) with the `subagent platform/model` label, the last two segments of
its workdir, the elapsed or total duration, and the first line of its
prompt. Clicking a graph card selects that graph and previews its live
view; subagent cards are display-only and not clickable. When no graph is
active, the face shows the selected graph's card, or `no graphs yet` when
there are neither graph nor subagent cards; when the
cards do not all fit, the last row shows which ones are visible (`a-b of N`).

With an `awaiting_approval` graph selected in the **Automation → Graphs**
list, `a` opens the **Approval Review** modal with **Approve** focused and
`R` opens it with **Reject** focused (`x` still resets). Inside the modal,
`↑`/`↓`/`PageUp`/`PageDown` scroll the rendered summary prompt. The body scrolls with the arrow keys, Page Up/Down, Home/End and the mouse wheel. `Tab` switches
between `[Approve]` and `[Reject]`, typing edits the optional comment (the
input wraps by display width, grows up to 5 rows while keeping the prompt and
buttons visible, and scrolls internally so the latest text and cursor stay in
view), `Enter` submits via the daemon, and `Esc` cancels without changing graph
state. `U` opens the autorun scheduler for any live graph. The live graph view
shows the same pending gate under the node detail — a `? Awaiting approval:
<node>` line with the rendered prompt and artifact paths.

Press `W` on the home screen to review pending **workspace** approvals: parked
`exec` requests from a Remote MCP token with the `workspace` scope. The modal
lists each request with its short id, token name, project, redacted command and
request time. `↑`/`↓` select a row, `a` approves it (it runs once, when the token
retries), `r` rejects it and `Esc` closes. The modal closes when none are left;
with nothing pending, `W` shows a one-line notice instead.

Wherever a spec is named — the live graph view and the node-tail waiting
line — a spec with a type shows its code first. The live graph view and the
graph-face card show the code without brackets (`FIX-7 name`); the node-tail
waiting line and the Backlog badge use brackets (`[FIX-7] name`). Legacy specs
without a type show the name alone.

## Notifications

Native desktop notifications for task completions, failures, watcher
triggers, calendar reminders, and graph lifecycle events (graph started,
spec completed with progress, graph finished with outcome, blocker
reported, completion hook failure). Platform auto-detected: WSL
(PowerShell toasts), macOS (`osascript`), Linux (`notify-send`). Under WSL
the daemon finds Windows PowerShell even when it is not on its `PATH` (as
under a systemd user service) and when the Windows drive is mounted outside
`/mnt/c`. Set `notifications.enabled = false` to silence them.

A failed graph notification reads the status word, then ` · ` and the name it
failed at: the spec's name, or the node's name when the spec has none
(`Failed · Fin`). A graph with neither a spec nor a node name gets the status
word alone (`Failed`). A blocked notification follows the same rule with the
blocked node's name (`Blocked · <node>`).

Under WSL, quitting the TUI also clears its lingering toasts from the Windows
Action Center. The terminal is handed back to the shell first, and the clear
runs in the background without making quit wait for it.

A message delivered into this session by a graph hook or by an agent's
`send_to_session` trigger raises one too, naming the sender instead of
showing a raw id. `Hook message delivered` reads `<graph name> · <event>:
message delivered to this session` (for example `canopy-tui-polish ·
on_completed: message delivered to this session`); `Agent message
delivered` reads `<agent id> (<trigger>): message delivered to this
session`. When the graph or agent no longer exists, the first 8
characters of its id stand in for the name. A send held because the user
is typing in the target session raises one `Scheduled send held`
notification naming that session once it has been held for over a minute.
A send held by a startup question on screen (such as a folder-trust
prompt) raises one `Scheduled send held` notification too, after fifteen
seconds, reading `Delivery held: startup question on screen in <name>`.
The typing hold ends when the line clears, or after `scheduler.max_hold_s`
seconds without a keystroke (`0` disables the cap), so an idle session
never holds a send indefinitely. A send is never written to a session whose
CLI is not ready yet (resumed or just opened), and that hold is not subject
to the cap: it ends when the session is ready. A hold on a startup question
or on an unready session ends when the question is answered (Canopy never
answers it itself) or when the session is ready. If the session is still
unready ten minutes after it started, its waiting sends are kept in the
failed-sends list for recall instead of being delivered, and a
`Scheduled send: session never ready` notification is raised.

### Announcements

New announcements from the public feed appear in an **Announcements** panel
centered over the TUI. The header names UniverLab and the date, and the panel
shows one announcement at a time with its position, for example `1 of 3`.
Several that arrive together share one list. Use **Left** and **Right** to move
between them. A long text scrolls with **Up**, **Down**, **PageUp** and
**PageDown**. When an announcement has a link, **o** opens it in your browser
and **c** copies it to the clipboard; a plain click on the link, or a drag across
it, copies it too. The copy is confirmed by `Copiado` (`Copied` outside Spanish)
next to the link. The panel stays until you close it with
**Enter** or **Esc**; the other keys keep working underneath it. When your
system language is Spanish, the panel shows the Spanish text and labels; an
announcement without a Spanish text shows its English one. An announcement that arrives while canopy is closed is shown the next time canopy
opens. The first read of the feed in a new installation shows nothing old.

Announcements are on by default. Turn them off, or back on, in the **F1** hub's
**Settings** tab (`announcements_enabled`); the change applies within a minute
without restarting the daemon. The command `canopy config set announcements_enabled false`
does the same.

### Calendar reminder toasts

When a personal calendar event or cached `.ics` feed item reaches its alert
time (`at - lead_minutes`, or `snoozed_until` after a snooze), the daemon
fires both a native OS notification and a non-blocking TUI toast over every
connected session. The notification is `Canopy Calendar: <title>` — feed
items show `[<feed>] <title>` — with the local event time and optional notes:

- **Placement & stacking** — toasts render at the top-right corner above
  any active view (Home, Agent session, Terminal, or Hub) without stealing
  keyboard focus from a running PTY. Up to **3** toasts stack oldest-first;
  each shows the title, event time/notes, and `[Dismiss]` / `[Snooze 5m]`
  buttons.
- **Controls** (always act on the clicked toast, or the oldest visible
  toast for keyboard shortcuts):
  - **Mouse** — click `[Dismiss]` or `[Snooze 5m]` from anywhere.
  - **`Alt+D` / `Alt+S`** — dismiss or snooze for 5 minutes globally over
    any active view, including a focused agent or terminal PTY and the Hub.
  - **`d` / `s`** — dismiss or snooze for 5 minutes when focused on Home
    or Preview with no modal, Hub, or text input active.
- **Behaviour** — dismissing a non-recurring calendar item marks it dismissed;
  dismissing a recurring item advances `at` to its next occurrence and
  clears its snooze and notification state. Snoozing reschedules the
  reminder 5 minutes from now.

## Colour and tinting

The TUI speaks the same palette as the web surfaces. Both themes — `classic`
(bordered, Canopy green) and `modern` (borderless) — paint the big views and
the alert dialogs on meaning-tinted grounds instead of one flat green slab.
In `classic` those grounds are the operator's dark palette: tints of the same
lightness, differing only in hue, plus a neutral stage that big views stand
on.

- **Prompt Builder** — the window sits on the info tint, its section fields
  on the near-black stage ground, and the focused section on the selection
  colour. Borders and the title keep the theme's own colours, and the text
  on the new grounds stays at 4.5:1 contrast or better. The Normal / Raw
  tab strip paints the selected tab as the accent pill (dark ink on the
  theme's accent colour, bold) with the other tab dimmed.
- **Graph view** — the canvas sits on the same info tint. Each node bar carries
  its own kind-tinted ground once it has run (and a shared neutral ground
  before), with `classic` and `modern` supplying separate ground sets at the
  same contrast while sharing edge, line, and text colours. With 16 colours or
  `NO_COLOR`, the grounds are dropped and the marks carry state.
- **Alert dialogs** — confirmations of destructive actions are tinted for
  warning: deleting a project, permanently deleting a graph, and resetting a
  graph. A failed graph action is reported on the error tint. Every dialog
  still spells out what it does in words, so the tint is never the only
  signal; the quit and archive confirmations keep the neutral dialog ground.
- **Sidebar** — the sidebar is painted on its own theme surface, not on the
  terminal's default background: the Live / Automation / Knowledge tab strip,
  the agent and group rows, and the project graph cards all sit on the
  theme's sidebar background. On a terminal whose own background differs
  (a light or purple one, say), no part of the sidebar shows that foreign
  colour. The active tab keeps its accent colour and inactive tabs stay
  dimmed, both at readable contrast against that surface.
- **Hub** — the `F1` hub's tab strip paints the active tab as the accent pill
  (dark ink on the theme's accent colour) and the remaining tabs dimmed, so
  the selected tab never reads as dark text on the dark selection raise.
  The selected row of a hub list is the same accent pill: the Settings path
  lists and directory picker, a Shelf file, a Remote row or paired device,
  and the pairing code in the Remote overlay.

The header, footer and session panes are unchanged.

## Appearance and behaviour settings

The `[tui]` settings (see `canopy config list`) tune the interface without a
restart. Each keeps its default until you set it. All of them — and every
other registry setting — can also be edited in place from the hub's
**Settings** tab (`F1`), which writes through the daemon and shows each
value's apply mode.

| Setting | Default | What it does |
|---|---|---|
| `tui.datetime_format` | `%Y-%m-%d %H:%M` | chrono format for dates and times (validated by formatting a fixed instant). |
| `tui.time_format` | `%H:%M` | chrono format for time-only labels (validated the same way). |
| `tui.panel_dwell_seconds` | 10 | Seconds a panel event holds the right panel (0 disables the dwell). |
| `tui.brians_brain` | true | false keeps the home banner static. |
| `tui.atmosphere` | true | false disables fireflies and dandelions. At every terminal width, particles paint only on empty background cells — never over text, borders, or cells with their own background. |
| `tui.scroll_step` | 3 | Terminal scroll step, in lines. |
| `tui.page_step` | 15 | Terminal page step, in lines. |
| `tui.animations` | `reduced` | Animation budget: `full` (20 fps), `reduced` (8 fps, pauses on focus loss or 45 s idle), `off` (static frame). |
| `tui.perf_log` | false | Append slow-frame/slow-refresh lines and 60 s summaries to `~/.canopy/logs/tui-perf.log` (also enabled by `CANOPY_TUI_PERF=1`). |

Both animation toggles off is the master switch: the header spinner, sweep,
dialog waves and pulse indicators freeze, and an idle TUI performs no
redraws at all (near-zero CPU when nothing changes). `tui.animations = "off"`
freezes them the same way; `"reduced"` (the default) additionally pauses all
background animation while the terminal reports focus lost or after 45 s
without key or mouse input, resuming on focus gain or the next input.
