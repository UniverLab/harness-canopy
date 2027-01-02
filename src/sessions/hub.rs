//! `SessionHub`: daemon-owned PTY sessions.
//!
//! Each hub session owns its PTY master, child process, writer and an
//! authoritative vt100 parser. A reader thread feeds PTY output into the
//! parser and publishes `(seq, chunk)` pairs on a broadcast channel;
//! WebSocket clients attach to sessions through [`crate::sessions::ws`] and
//! receive snapshots plus the chunks after them.

use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex};
#[cfg(test)]
use std::time::Duration;

use chrono::{DateTime, Utc};
use portable_pty::{native_pty_system, PtySize};
use tokio::sync::broadcast;

use crate::db::Database;

#[cfg(unix)]
use crate::tui::agent::pty::install_signal_handlers;

use super::compose_guard::ComposeState;
use super::hub_shutdown::HubShutdown;
use super::{spawn_identity, VT_SCROLLBACK_LINES};
mod first_prompt;
mod pre_escape;
mod raw_prompt;
mod screen_text;
#[path = "hub_session_io.rs"]
mod session_io;
#[path = "size_table.rs"]
mod size_table;

use size_table::SizeTable;
#[cfg(test)]
pub(crate) use size_table::REMOTE_DISCONNECT_GRACE;

/// Hub parser: vt100 with the unit no-op callbacks (the daemon forwards
/// nothing to any clipboard; attached clients handle OSC 52 themselves).
pub type HubVt = vt100::Parser<()>;

/// Live output subscription for one attached consumer: `(seq, chunk)` pairs
/// after an attach snapshot's `seq`.
pub type OutputReceiver = broadcast::Receiver<(u64, Vec<u8>)>;

/// Default PTY size for hub spawns — the spawn frame carries no size, so
/// sessions start here and clients resize after attaching.
pub const DEFAULT_COLS: u16 = 80;
pub const DEFAULT_ROWS: u16 = 24;

/// Default per-session output broadcast capacity.
const DEFAULT_BROADCAST_CAPACITY: usize = 256;

/// Hub lifecycle event broadcast capacity.
const EVENT_BROADCAST_CAPACITY: usize = 128;

/// Bytes of a harness's output a failed session row keeps as its `exit_detail`.
pub(crate) const EXIT_DETAIL_MAX_BYTES: usize = 2048;

/// What a hub session runs: an AI CLI (`agent`) or a plain shell (`terminal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    Agent,
    Terminal,
}

impl SessionKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SessionKind::Agent => "agent",
            SessionKind::Terminal => "terminal",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "agent" => Some(SessionKind::Agent),
            "terminal" => Some(SessionKind::Terminal),
            _ => None,
        }
    }
}

/// Liveness of a hub session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStatus {
    Running,
    Exited(i32),
}

impl SessionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            SessionStatus::Running => "running",
            SessionStatus::Exited(_) => "exited",
        }
    }

    pub fn exit_code(&self) -> Option<i32> {
        match self {
            SessionStatus::Running => None,
            SessionStatus::Exited(code) => Some(*code),
        }
    }
}

/// The hub's lifecycle event bus, defined in [`super::hub_event`] so this
/// file stays under the file-size cap; re-exported to keep the
/// `crate::sessions::hub::HubEvent` path stable.
pub use super::hub_event::HubEvent;
pub use first_prompt::{FirstPrompt, HARNESS_NOT_READY_REASON, STARTUP_QUESTION_REASON};

/// Everything under the parser lock: the authoritative screen, the output
/// sequence number, and the dimensions the screen was sized to. Snapshot and
/// resize take this lock once so screen, `seq` and size stay consistent.
struct OutputState {
    parser: HubVt,
    seq: u64,
    last_output_at: DateTime<Utc>,
    cols: u16,
    rows: u16,
}

/// One daemon-owned PTY session.
pub struct HubSession {
    pub id: String,
    name: Mutex<String>,
    pub kind: SessionKind,
    pub cli: String,
    pub model: Option<String>,
    pub workdir: String,
    pub started_at: DateTime<Utc>,
    pub pid: Option<i64>,
    state: Mutex<OutputState>,
    status: Mutex<SessionStatus>,
    /// What happened to the spawn prompt: set once at the end of
    /// [`SessionHub::spawn`] when `req.prompt` is present, read by
    /// `session_open` for its `prompt_status`. Defaults to delivered —
    /// a session opened without a prompt has nothing waiting.
    first_prompt: Mutex<FirstPrompt>,
    compose: Mutex<ComposeState>,
    writer: Mutex<Box<dyn Write + Send>>,
    #[cfg(test)]
    written_prompts: Mutex<Vec<String>>,
    child: Mutex<Box<dyn portable_pty::Child + Send>>,
    pub(crate) master: Mutex<Box<dyn portable_pty::MasterPty + Send>>,
    bcast: broadcast::Sender<(u64, Vec<u8>)>,
    /// Last sampled foreground: `Some(true)` when the shell's own process
    /// group holds the PTY, `Some(false)` when another group does, `None`
    /// before the first successful sample. See `sessions::foreground`.
    pub(crate) foreground_shell: Mutex<Option<bool>>,
    /// Hub event bus, so a foreground change can be broadcast from the
    /// session's own PTY I/O.
    pub(crate) events: broadcast::Sender<HubEvent>,
}

/// A point-in-time screen capture plus the output sequence number it covers.
pub struct Snapshot {
    pub seq: u64,
    pub cols: u16,
    pub rows: u16,
    pub data: Vec<u8>,
}

/// What [`SessionHub::spawn`] launches.
pub struct SpawnRequest {
    pub kind: SessionKind,
    /// Agent: CLI platform name; terminal: shell binary.
    pub cli: String,
    pub model: Option<String>,
    pub workdir: String,
    pub name: Option<String>,
    pub prompt: Option<String>,
    /// Explicit launch args from the New dialog (resume/yolo included);
    /// when `None` the hub falls back to the registry.
    pub interactive_args: Option<String>,
    pub fallback_args: Option<String>,
    pub model_flag: Option<String>,
    /// Resume identity: reuse this id instead of minting a fresh uuid.
    pub id: Option<String>,
    /// The harness's own conversation identifier for this spawn, when the
    /// launcher knows it. Recorded on the session row so the next resume of
    /// the same conversation resolves back to this session.
    pub harness_conversation_id: Option<String>,
    /// Canopy accent as `"r,g,b"`.
    pub accent: Option<String>,
    /// Skip the harness's approval prompts: append its registry `yolo_flag`
    /// to the interactive args. Handlers refuse `yolo` for a terminal or a
    /// harness with no flag before the hub ever sees it.
    pub yolo: bool,
    /// A resume relaunching an existing row: reactivate it without rewriting
    /// its recorded launch args — the resume command line is rebuilt from
    /// the stored harness conversation id at every startup, never stored.
    pub preserve_args: bool,
}

impl HubSession {
    /// Current display name. Mutable at runtime via rename.
    pub fn name(&self) -> String {
        self.name.lock().ok().map(|n| n.clone()).unwrap_or_default()
    }

    /// Update the display name (used by session rename).
    pub fn set_name(&self, name: String) {
        if let Ok(mut guard) = self.name.lock() {
            *guard = name;
        }
    }

    /// Ingest one PTY output chunk: feed the parser, bump `seq`, stamp
    /// `last_output_at`, and publish `(seq, chunk)` — all under the parser
    /// lock. The reader thread calls this per chunk; tests call it directly
    /// to drive a session deterministically.
    pub(crate) fn ingest_chunk(&self, chunk: &[u8]) {
        let Ok(mut out) = self.state.lock() else {
            return;
        };
        out.parser.process(chunk);
        out.seq += 1;
        out.last_output_at = Utc::now();
        let seq = out.seq;
        let _ = self.bcast.send((seq, chunk.to_vec()));
    }

    /// Attach a consumer: take a snapshot and subscribe to output in one
    /// step, under the parser lock, so no chunk is lost or duplicated —
    /// everything at or below the snapshot's `seq` is in the snapshot,
    /// everything after it arrives on the receiver.
    pub fn attach(&self) -> Option<(Snapshot, OutputReceiver)> {
        let mut out = self.state.lock().ok()?;
        let rx = self.bcast.subscribe();
        let snapshot = snapshot_locked(&mut out);
        Some((snapshot, rx))
    }

    /// A fresh snapshot for a lagged subscriber: same bytes as [`Self::attach`]
    /// but no new subscription (the receiver keeps its position and the
    /// caller drops everything at or below the snapshot's `seq`).
    pub fn fresh_snapshot(&self) -> Option<Snapshot> {
        self.state
            .lock()
            .ok()
            .map(|mut out| snapshot_locked(&mut out))
    }

    /// Mark this session's database row finished, the way the TUI does when
    /// a session of the same kind ends. The status flip and the failure
    /// detail commit in one update: a reader polling the row can never
    /// observe `error` ahead of its explanation. The caller passes the exit
    /// code it transitioned the status with while holding the status lock,
    /// so the recorded code always matches the transition.
    fn finish_db_row(&self, db: &Database, code: i32) {
        match self.kind {
            SessionKind::Agent => {
                let detail = (code != 0).then(|| self.exit_detail_text(code));
                let _ =
                    db.finish_interactive_session_with_detail(&self.id, code, detail.as_deref());
            }
            SessionKind::Terminal => {
                let _ = db.finish_terminal_session(&self.id);
            }
        }
    }

    /// Mark this session's database row finished after an explicit `kill`:
    /// the user closed it, so no failure detail is recorded or kept — a
    /// killed session reads as closed, never as a failure with a tail, and
    /// the TUI drops it instead of retaining an error card for it. The
    /// caller passes the exit code while holding the status lock, so a
    /// concurrent natural exit cannot interleave a failure tail after this
    /// clear (see `record_natural_exit`).
    fn finish_db_row_killed(&self, db: &Database, code: i32) {
        match self.kind {
            SessionKind::Agent => {
                let _ = db.finish_interactive_session_with_detail(&self.id, code, None);
            }
            SessionKind::Terminal => {
                let _ = db.finish_terminal_session(&self.id);
            }
        }
    }

    /// This session's nonzero-exit detail: its output's head and tail,
    /// or the bare code when it died silent (see the free function).
    fn exit_detail_text(&self, code: i32) -> String {
        exit_detail_text(&self.state, code)
    }

    /// Test pin for the tail helper (production detail goes through
    /// `exit_detail_text`). `None` only when the output lock is poisoned.
    #[cfg(test)]
    pub(crate) fn output_tail(&self, max_bytes: usize) -> Option<String> {
        self.state.lock().ok().map(|out| {
            let contents = out.parser.screen().contents();
            tail_chars(contents.trim_end(), max_bytes)
        })
    }

    /// One non-blocking exit poll; `None` while the child is still alive.
    fn poll_exit_code(&self) -> Option<i32> {
        self.child
            .lock()
            .ok()
            .and_then(|mut child| child.try_wait().ok().flatten())
            .map(|status| status.exit_code().try_into().unwrap_or(-1))
    }
}

#[path = "hub_snapshot.rs"]
mod snapshot;
use snapshot::snapshot_locked;
#[path = "hub_process.rs"]
mod child;
#[cfg(unix)]
use child::send_sighup_to_group;
pub(crate) use child::shutdown_sessions_with_grace;
#[cfg(test)]
use child::tail_chars;
use child::{exit_detail_text, spawn_reader_thread, wait_for_exit_code};
#[cfg(test)]
pub(crate) use snapshot::{scrollback_formatted, SNAPSHOT_SCROLLBACK_LINES};

/// The daemon's session hub: owns hub sessions and broadcasts their
/// lifecycle events. Clone shares the hub.
#[derive(Clone)]
pub struct SessionHub {
    inner: Arc<HubInner>,
}

struct HubInner {
    sessions: Mutex<HashMap<String, Arc<HubSession>>>,
    events: broadcast::Sender<HubEvent>,
    db: Arc<Database>,
    bcast_capacity: usize,
    host_label: String,
    shelf: super::hub_shelf::ShelfLink,
    /// Where fresh muse spawns look for their conversation id; unset means
    /// the live store ([`super::muse_conversation::muse_store_dir`]). Tests
    /// point it at a scratch store.
    muse_store_override: std::sync::OnceLock<std::path::PathBuf>,
    /// Where fresh antigravity spawns look for history fallback; unset means
    /// [`super::antigravity_conversation::default_history_path`]. Tests point
    /// it at a scratch file.
    antigravity_history_override: std::sync::OnceLock<std::path::PathBuf>,
    #[cfg(test)]
    command_override: std::sync::OnceLock<String>,
    /// Set when the daemon's stop signal arrives: child exits from then on
    /// keep their rows resumable instead of finishing them.
    shutdown: Arc<HubShutdown>,
    /// Last size per attached client of each session, and which side owns
    /// it: while local TUIs own it the session is the smallest local
    /// size, while a remote device owns it the session is that device's.
    sizes: SizeTable,
}

impl SessionHub {
    pub fn new(db: Arc<Database>, host_label: String) -> Self {
        Self::with_broadcast_capacity(db, host_label, DEFAULT_BROADCAST_CAPACITY)
    }

    pub fn with_broadcast_capacity(
        db: Arc<Database>,
        host_label: String,
        bcast_capacity: usize,
    ) -> Self {
        let (events, _) = broadcast::channel(EVENT_BROADCAST_CAPACITY);
        Self {
            inner: Arc::new(HubInner {
                sessions: Mutex::new(HashMap::new()),
                events,
                db,
                bcast_capacity: bcast_capacity.max(1),
                host_label,
                shelf: super::hub_shelf::ShelfLink::default(),
                muse_store_override: std::sync::OnceLock::new(),
                antigravity_history_override: std::sync::OnceLock::new(),
                #[cfg(test)]
                command_override: std::sync::OnceLock::new(),
                shutdown: Arc::new(HubShutdown::new()),
                sizes: SizeTable::default(),
            }),
        }
    }

    /// Mark the daemon as shutting down: a session child that exits from now
    /// on keeps its row resumable (the next start brings it back) instead of
    /// finishing it.
    pub fn set_shutting_down(&self) {
        self.inner.shutdown.set();
    }

    /// Whether the daemon's stop signal has arrived.
    pub fn is_shutting_down(&self) -> bool {
        self.inner.shutdown.is_set()
    }
    pub fn wire_shelf(&self, shelf: Arc<super::shelf::ShelfStore>) {
        self.inner.shelf.wire(self.inner.events.clone(), shelf);
    }

    pub fn host_label(&self) -> &str {
        &self.inner.host_label
    }

    /// Override the spawned executable in unit tests so tests never invoke
    /// external binaries from `~/.canopy/config.toml`.
    #[cfg(test)]
    pub(crate) fn set_command_override(&self, command: &str) {
        let _ = self.inner.command_override.set(command.to_string());
    }

    /// The database the hub records its session rows in. Startup
    /// reconciliation reads the rows it resumes through this.
    pub fn db(&self) -> &Arc<Database> {
        &self.inner.db
    }

    fn resolve_spawn_identity(&self, req: &SpawnRequest) -> (String, String) {
        let existing: Vec<String> = self
            .inner
            .sessions
            .lock()
            .map(|map| map.values().map(|s| s.name()).collect())
            .unwrap_or_default();
        let existing_refs: Vec<&str> = existing.iter().map(String::as_str).collect();
        let live_ids: std::collections::HashSet<String> = self
            .inner
            .sessions
            .lock()
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default();
        let wanted_id = req.id.as_deref().filter(|id| !live_ids.contains(*id));
        match req.kind {
            SessionKind::Agent => spawn_identity(wanted_id, req.name.as_deref(), &existing_refs),
            SessionKind::Terminal => {
                let name = req.name.clone().unwrap_or_else(|| {
                    crate::tui::agent::naming::pick_terminal_name(&existing_refs)
                });
                let id = wanted_id
                    .map(str::to_owned)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                (id, name)
            }
        }
    }

    /// Spawn a hub session: build the child exactly like the TUI does, open
    /// its PTY, record its database row, start its reader thread, and announce
    /// it. `prompt`, when given, is delivered through the paste path.
    pub fn spawn(&self, req: &SpawnRequest) -> anyhow::Result<Arc<HubSession>> {
        #[cfg(unix)]
        install_signal_handlers();

        let (id, name) = self.resolve_spawn_identity(req);

        if req.kind == SessionKind::Agent {
            let home = std::env::var_os("CANOPY_HOME_OVERRIDE")
                .map(std::path::PathBuf::from)
                .or_else(dirs::home_dir);
            if let Some(home) = home {
                crate::domain::instruction_file::ensure_canopy_block(&req.cli, &home);
            }
        }

        #[cfg(not(test))]
        let (cmd, args, generated_cid) = super::hub_command::build_spawn_command(req, &id, &name);
        #[cfg(test)]
        let (cmd, args, generated_cid) = super::hub_command::build_spawn_command_with_command(
            req,
            &id,
            &name,
            self.inner.command_override.get().map(String::as_str),
        );
        // Sampled before the child exists: its conversation lock is newer.
        let spawn_since = std::time::SystemTime::now();
        let pty_system = native_pty_system();
        let pair = pty_system.openpty(PtySize {
            rows: DEFAULT_ROWS,
            cols: DEFAULT_COLS,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| anyhow::anyhow!("spawn {}: {e}", req.cli))?;
        drop(pair.slave);
        let pid = child.process_id().map(|p| p as i64);

        let writer = pair.master.take_writer()?;
        let reader = pair.master.try_clone_reader()?;
        let master = pair.master;
        let (bcast, _) = broadcast::channel(self.inner.bcast_capacity);
        let now = Utc::now();
        let session = Arc::new(HubSession {
            id: id.clone(),
            name: Mutex::new(name),
            kind: req.kind,
            cli: req.cli.clone(),
            model: req.model.clone(),
            workdir: req.workdir.clone(),
            started_at: now,
            pid,
            state: Mutex::new(OutputState {
                parser: HubVt::new_with_callbacks(
                    DEFAULT_ROWS,
                    DEFAULT_COLS,
                    VT_SCROLLBACK_LINES,
                    (),
                ),
                seq: 0,
                last_output_at: now,
                cols: DEFAULT_COLS,
                rows: DEFAULT_ROWS,
            }),
            status: Mutex::new(SessionStatus::Running),
            first_prompt: Mutex::new(FirstPrompt::Delivered),
            compose: Mutex::new(ComposeState::new()),
            writer: Mutex::new(writer),
            #[cfg(test)]
            written_prompts: Mutex::new(Vec::new()),
            child: Mutex::new(child),
            master: Mutex::new(master),
            bcast,
            foreground_shell: Mutex::new(None),
            events: self.inner.events.clone(),
        });

        if let Ok(mut map) = self.inner.sessions.lock() {
            map.insert(id, Arc::clone(&session));
        }
        child::insert_db_row(
            &self.inner.db,
            req,
            &session,
            args.as_deref(),
            generated_cid.as_deref(),
        );
        if generated_cid.is_none() {
            child::record_harness_conversation(
                Arc::clone(&self.inner.db),
                req,
                &session,
                spawn_since,
                self.inner.muse_store_override.get().cloned(),
                self.inner.antigravity_history_override.get().cloned(),
            );
        }
        spawn_reader_thread(self.clone(), Arc::clone(&session), reader);
        super::foreground::spawn_foreground_watch(&session);
        self.emit(HubEvent::SessionAdded(Box::new(session.item())));

        if let Some(prompt) = req.prompt.as_deref() {
            let status = self.deliver_first_prompt(&session, prompt);
            session.set_first_prompt(status);
        }
        Ok(session)
    }

    /// Name the remote owner device `key` for the size table, so the
    /// `resized` events that device causes carry its label.
    pub fn label_remote_device(&self, session: &HubSession, key: &str, label: &str) {
        self.inner.sizes.set_remote_label(&session.id, key, label);
    }

    /// Record one client's size and make its side active — a local TUI's
    /// `resize` (or input, or attach) hands the session to the local side,
    /// an owner device's `resize` hands it to that device — then resize
    /// the session to the recomputed target and, when it really changed,
    /// tell every attached connection (`resized`). The one resize path
    /// for the local socket and the remote bridge alike. `key`
    /// identifies the client (socket id for a TUI, device key for a
    /// remote); `is_local` tells which side it sizes for. A local resize
    /// after a remote device left is recorded but never resizes the
    /// session (only a local attach or input takes the size back). Returns
    /// whether the session's size changed.
    pub fn resize_session(
        &self,
        session: &HubSession,
        key: &str,
        is_local: bool,
        cols: u16,
        rows: u16,
    ) -> bool {
        let target = self
            .inner
            .sizes
            .upsert(&session.id, key, is_local, cols.max(1), rows.max(1));
        self.apply_size(session, target)
    }

    /// A local attach hands the session to the local side without changing
    /// any entry (the TUI's `resize` right after attach records its size);
    /// the session moves to the local minimum when that differs.
    pub(crate) fn note_local_attach(&self, session: &HubSession) {
        let target = self.inner.sizes.mark_local_active(&session.id);
        self.apply_size(session, target);
    }

    /// A local keystroke hands the session to the local side, the way a
    /// TUI resize does; the session moves to the local minimum when that
    /// differs.
    pub(crate) fn note_local_input(&self, session: &HubSession) {
        let target = self.inner.sizes.mark_local_active(&session.id);
        self.apply_size(session, target);
    }

    /// Drop one client's entry for one session (a detach): the session
    /// moves to the recomputed target when that differs.
    pub(crate) fn remove_client_from_session(&self, session: &HubSession, key: &str) {
        let target = self.inner.sizes.remove_from_session(&session.id, key);
        self.apply_size(session, target);
    }

    /// Drop one client everywhere it appears (its socket or device went
    /// away). A disconnected active remote with no other remote holding the
    /// session keeps its size for the grace period before handing it back.
    pub fn remove_client(&self, key: &str) {
        let outcome = self.inner.sizes.remove_client(key);
        for (id, target) in outcome.immediate {
            if let Some(session) = self.get(&id) {
                self.apply_size(&session, target);
            }
        }
        for (id, token) in outcome.graced {
            size_table::spawn_grace_expiry(self.clone(), id, token);
        }
    }

    /// Finish a disconnect grace period if its token is still current.
    pub(crate) fn expire_remote_grace(&self, session_id: &str, token: u64) {
        let Some(target) = self.inner.sizes.expire_grace(session_id, token) else {
            return;
        };
        if let Some(session) = self.get(session_id) {
            self.apply_size(&session, target);
        }
    }

    /// The active remote device lets go of one session (or vanishes): another
    /// remote still holding it takes it over, else a registered local window
    /// takes it at once. With no local window the session keeps its last
    /// size until a local attach or input (`note_local_attach`,
    /// `note_local_input`); a local TUI resize in the meantime never resizes it.
    pub fn release_remote(&self, session_id: &str, key: &str) {
        let target = self.inner.sizes.release_remote(session_id, key);
        if let Some(session) = self.get(session_id) {
            self.apply_size(&session, target);
        }
    }

    /// Move `session` to `target` through the shrink-safe resize path and
    /// announce it when it really changed. `None` keeps the last size.
    /// Returns whether the session's size changed.
    fn apply_size(&self, session: &HubSession, target: Option<(u16, u16)>) -> bool {
        let Some((cols, rows)) = target else {
            return false;
        };
        if !session.resize(cols, rows) {
            return false;
        }
        let remote = self.inner.sizes.remote_active(&session.id);
        let remote_name = self.inner.sizes.remote_label(&session.id);
        self.emit(HubEvent::Resized {
            id: session.id.clone(),
            cols,
            rows,
            remote,
            remote_name,
        });
        true
    }

    /// Point fresh muse spawns at a scratch session store.
    #[cfg(test)]
    pub(crate) fn set_muse_store_dir(&self, dir: std::path::PathBuf) {
        let _ = self.inner.muse_store_override.set(dir);
    }

    pub fn get(&self, id: &str) -> Option<Arc<HubSession>> {
        self.inner.sessions.lock().ok()?.get(id).cloned()
    }

    pub fn list(&self) -> Vec<Arc<HubSession>> {
        self.inner
            .sessions
            .lock()
            .map(|map| map.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<HubEvent> {
        self.inner.events.subscribe()
    }

    pub(crate) fn emit(&self, event: HubEvent) {
        let _ = self.inner.events.send(event);
    }

    /// Record a natural child exit: mark the session exited and its row
    /// finished, tell attached connections, drop it from the list, and tell
    /// every connection it is gone. A no-op when `kill` already recorded
    /// the exit, so the events are sent once. The status lock is held across
    /// the transition AND the row finish so a concurrent `kill` — which
    /// finishes the same row with no detail under this same lock — strictly
    /// orders with this write: the transition winner finishes its row
    /// before the loser observes the status, and `kill` always finishes
    /// with no detail, so a killed session can never keep a failure tail
    /// written after the kill's clear.
    pub(crate) fn record_natural_exit(&self, session: &HubSession, code: i32) {
        let Ok(mut status) = session.status.lock() else {
            return;
        };
        if *status != SessionStatus::Running {
            return;
        }
        *status = SessionStatus::Exited(code);
        // During a daemon stop the child dies because the daemon is going
        // away, not because the session ended: leave the row as it was so
        // the next start resumes it (agent `active`, terminal `idle`).
        if !self.is_shutting_down() {
            session.finish_db_row(&self.inner.db, code);
        }
        // Drop from the list only after the row write commits: a concurrent
        // `kill` that finds no session still clears the failure tail, and
        // that clear must land after this write, never before it.
        if let Ok(mut sessions) = self.inner.sessions.lock() {
            sessions.remove(session.id.as_str());
        }
        self.inner.sizes.drop_session(&session.id);
        drop(status);
        self.emit(HubEvent::Exited {
            id: session.id.clone(),
            code,
            to_all: false,
        });
        self.emit(HubEvent::SessionRemoved(session.id.clone()));
    }

    /// End a session the way closing it in the TUI does (signal to the
    /// process group), mark its row finished, remove it, and send `exited`
    /// plus `session_removed` to every connection. Returns the exit code, or
    /// `None` when there is no such session.
    pub fn kill(&self, id: &str) -> Option<i32> {
        let session = self.inner.sessions.lock().ok()?.remove(id);
        self.inner.sizes.drop_session(id);
        let Some(session) = session else {
            // Already finished naturally (e.g. the reader thread won the
            // race): still treat this as an explicit close and drop any
            // failure tail so the row reads as closed, not failed.
            if !self.is_shutting_down() {
                let _ = self.inner.db.clear_session_exit_detail(id);
            }
            return None;
        };
        if let Ok(mut child) = session.child.lock() {
            #[cfg(unix)]
            send_sighup_to_group(child.as_mut());
            let _ = child.kill();
        }
        let code = match session.status() {
            SessionStatus::Exited(code) => code,
            SessionStatus::Running => wait_for_exit_code(&session).unwrap_or(-9),
        };
        // Finish under the same status lock `record_natural_exit` holds
        // across its transition and row write: the lock is held across this
        // path's transition AND its row write too, so the two writes are
        // strictly ordered and this path — which always finishes with no
        // detail — wins whenever it raced a natural exit. The wait above
        // stays outside the lock; the reader thread needs the lock to make
        // progress while this waits for the child.
        // During a daemon stop the child is killed because the daemon is going
        // away, not because the user closed the session: leave the row as it
        // was so the next start resumes it (agent `active`, terminal `idle`).
        let shutting_down = self.is_shutting_down();
        if let Ok(mut status) = session.status.lock() {
            if *status == SessionStatus::Running {
                *status = SessionStatus::Exited(code);
            }
            let final_code = status.exit_code().unwrap_or(code);
            if !shutting_down {
                session.finish_db_row_killed(&self.inner.db, final_code);
            }
        } else if !shutting_down {
            session.finish_db_row_killed(&self.inner.db, code);
        }
        self.emit(HubEvent::Exited {
            id: id.to_string(),
            code,
            to_all: true,
        });
        self.emit(HubEvent::SessionRemoved(id.to_string()));
        self.inner.shelf.reap_and_emit(self);
        Some(code)
    }
}

#[cfg(test)]
mod tests;
