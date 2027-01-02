//! Daemon session-hub wiring: connect, attach-all, live dispatch, reconnect.
//!
//! The TUI owns no session: on start it connects to the hub, lists, and
//! attaches every live session; `session_added` / `session_removed` from
//! other clients update the sidebar; a dropped WebSocket marks the sessions
//! disconnected and reconnects with backoff, then re-attaches.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::application::ports::StateRepository;
use crate::domain::models::Cli;
use crate::sessions::client::{
    new_req, proto_mismatch_message, read_token, set_active, ws_url, HubClient, HubRecv,
};
use crate::sessions::protocol::{list_frame, HostFrame, SessionItem, PROTO_VERSION};
use crate::tui::agent::InteractiveAgent;

use super::types::App;

/// Initial reconnect delay; doubles per failed attempt up to `MAX_BACKOFF`.
const INITIAL_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(5);

/// The hub connection plus reconnect state. `Default` is disconnected and
/// idle: [`App::poll_session_hub`] only retries after an explicit connect
/// attempt (or a drop) armed `next_retry_at`, so `App::new` never dials.
pub(crate) struct SessionHubState {
    /// The live control connection, shared with the Shelf tab's listing
    /// and delete calls (`hub_shelf.rs`).
    pub(super) client: Option<HubClient>,
    url: String,
    token: String,
    next_retry_at: Option<Instant>,
    backoff: Duration,
}

impl Default for SessionHubState {
    fn default() -> Self {
        Self {
            client: None,
            url: String::new(),
            token: String::new(),
            next_retry_at: None,
            backoff: INITIAL_BACKOFF,
        }
    }
}

impl SessionHubState {
    /// Send a raw protocol frame over the hub control connection if live.
    pub(crate) fn send_frame(&self, frame: String) {
        if let Some(client) = &self.client {
            client.send(frame);
        }
    }

    /// True while the control connection is up. The slow tick reads daemon
    /// liveness from this instead of probing a TCP port every second.
    pub(crate) fn is_live(&self) -> bool {
        self.client.is_some()
    }

    /// Schedule the next reconnect attempt with the current backoff, then
    /// double it up to `MAX_BACKOFF`.
    fn arm_retry(&mut self) {
        self.next_retry_at = Some(Instant::now() + self.backoff);
        self.backoff = (self.backoff * 2).min(MAX_BACKOFF);
    }

    fn retry_due(&self) -> bool {
        self.next_retry_at.is_some_and(|at| Instant::now() >= at)
    }

    /// Close the WebSocket without touching the sessions.
    fn close(&mut self) {
        if let Some(client) = self.client.take() {
            client.close();
        }
        self.next_retry_at = None;
    }
}

impl App {
    /// Connect to the daemon hub and attach every live session. Runs once
    /// at startup, after `App::new`.
    pub fn connect_session_hub(&mut self) {
        let token = match read_token(&self.data_dir) {
            Ok(token) => token,
            Err(e) => {
                tracing::warn!("Cannot read the daemon token: {e}");
                return;
            }
        };
        let url = ws_url(self.hub_port());
        self.connect_session_hub_to(&url, &token);
    }

    /// The daemon's session-hub port: the one the daemon recorded when it
    /// started (it may have been launched with `--port`, so the configured
    /// default is only the fallback every other daemon call uses too).
    pub(crate) fn hub_port(&self) -> u16 {
        self.db
            .get_state("port")
            .ok()
            .flatten()
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or_else(|| {
                crate::tui::app::daemon_fallback::fallback_port(crate::resolve_port(None))
            })
    }

    /// Core of [`App::connect_session_hub`] against an explicit endpoint
    /// (tests pass a fake hub here).
    pub(crate) fn connect_session_hub_to(&mut self, url: &str, token: &str) {
        self.session_hub.url = url.to_string();
        self.session_hub.token = token.to_string();
        match HubClient::connect(url, token) {
            Ok(client) => {
                if self.adopt_hub_client(client) {
                    self.attach_all_hub_sessions();
                } else {
                    // Only a daemon restart can fix a protocol mismatch; keep
                    // the notice up and retry so that restart heals this TUI
                    // instead of leaving it stuck until it is restarted too.
                    self.session_hub.arm_retry();
                }
            }
            Err(e) => {
                tracing::warn!("Cannot reach the session hub at {url}: {e}");
                self.session_hub.arm_retry();
            }
        }
    }

    /// Adopt a fresh control connection: check the protocol, share it with
    /// spawns, and reset the backoff. False on a protocol mismatch — the
    /// notice names the restart and nothing attaches.
    fn adopt_hub_client(&mut self, client: HubClient) -> bool {
        if client.proto() != PROTO_VERSION {
            self.hub_notice = Some(proto_mismatch_message(client.proto()));
            client.close();
            if let Some(previous) = self.session_hub.client.take() {
                previous.close();
            }
            // The notice names the restart; the sidebar rebuilds next tick.
            self.slow_force = true;
            return false;
        }
        set_active(
            self.session_hub.url.clone(),
            self.session_hub.token.clone(),
            client.clone(),
            Arc::clone(&self.db),
        );
        self.session_hub.client = Some(client);
        self.session_hub.backoff = INITIAL_BACKOFF;
        self.session_hub.next_retry_at = None;
        self.hub_notice = None;
        // Adopting clears the hub notice, so the sidebar rebuilds next tick.
        self.slow_force = true;
        true
    }

    /// Poll the hub connection: dispatch frames, reconnect with backoff.
    /// Runs first on every refresh tick. True when the poll produced a
    /// visible change that needs a redraw.
    pub(crate) fn poll_session_hub(&mut self) -> bool {
        if self.session_hub.client.is_none() {
            self.retry_hub_connect();
            // A reconnect that changed membership (or the hub notice) armed
            // a slow refresh; report it so this tick redraws with fresh data.
            // (`slow_force` never survives a tick — the slow refresh clears
            // it — so it can only have been set by this retry.)
            return self.slow_force;
        }
        self.dispatch_hub_frames()
    }

    /// Close the hub WebSocket without touching the sessions.
    pub(crate) fn close_session_hub(&mut self) {
        self.session_hub.close();
    }

    /// Drain one tick's worth of hub frames. True unless only `Unknown`
    /// frames arrived (or none did): anything else — membership, exits,
    /// shelf changes, errors — is a visible change.
    fn dispatch_hub_frames(&mut self) -> bool {
        let mut dirty = false;
        loop {
            let event = self
                .session_hub
                .client
                .as_ref()
                .and_then(|client| client.try_recv());
            let Some(event) = event else {
                return dirty;
            };
            match event {
                HubRecv::Frame(frame) => {
                    if !matches!(frame, HostFrame::Unknown) {
                        dirty = true;
                    }
                    self.handle_hub_frame(frame);
                }
                HubRecv::Closed => {
                    self.note_hub_dropped();
                    return true;
                }
            }
        }
    }

    pub(crate) fn handle_hub_frame(&mut self, frame: HostFrame) {
        match frame {
            HostFrame::SessionAdded { item } => self.attach_hub_item(&item),
            HostFrame::SessionRemoved { id } => self.remove_hub_session(&id),
            HostFrame::SessionRenamed { id, name } => self.rename_hub_session(&id, &name),
            HostFrame::Exited { id, code } => self.note_hub_session_exited(&id, code),
            HostFrame::Foreground { id, shell } => self.note_hub_session_foreground(&id, shell),
            HostFrame::Resized {
                id,
                cols,
                rows,
                remote,
                remote_name,
            } => self.note_remote_resized(&id, cols, rows, remote, remote_name),
            HostFrame::SizeReleased { id } => self.note_remote_size_released(&id),
            HostFrame::ShelfAdded { item } => {
                // The hub reuses `shelf_added` for review refreshes of a
                // known file: replace it in place, without an arrival toast.
                let known = self
                    .hub
                    .shelf
                    .items
                    .iter()
                    .any(|existing| existing.file_id == item.file_id);
                if known {
                    self.note_shelf_review(*item);
                } else {
                    self.note_shelf_added(*item);
                }
            }
            HostFrame::ShelfRemoved { file_id } => self.note_shelf_removed(&file_id),
            HostFrame::Toast(toast) => {
                self.record_recent_activity(format!("calendar reminder: {}", toast.title));
                self.toast.push(toast);
            }
            HostFrame::Shelf { .. } | HostFrame::File { .. } | HostFrame::Unknown => {}
            HostFrame::Error {
                req: None,
                code,
                message,
            } => {
                tracing::warn!("Hub broadcast error {code}: {message}; re-listing to resync");
                self.relist_hub_sessions();
            }
            _ => {}
        }
    }

    /// Reconnect when the backoff is due, then re-attach the survivors.
    fn retry_hub_connect(&mut self) {
        if !self.session_hub.retry_due() {
            return;
        }
        let url = self.session_hub.url.clone();
        let token = self.session_hub.token.clone();
        match HubClient::connect(&url, &token) {
            Ok(client) => {
                if self.adopt_hub_client(client) {
                    self.reconcile_after_reconnect();
                } else {
                    self.session_hub.arm_retry();
                }
            }
            Err(e) => {
                tracing::warn!("Session hub reconnect failed: {e}");
                self.session_hub.arm_retry();
            }
        }
    }

    /// Mark every session disconnected and arm the reconnect backoff.
    fn note_hub_dropped(&mut self) {
        for agent in self
            .interactive_agents
            .iter()
            .chain(self.terminal_agents.iter())
        {
            agent.note_disconnected();
        }
        if let Some(client) = self.session_hub.client.take() {
            client.close();
        }
        self.session_hub.arm_retry();
        tracing::warn!("Session hub connection dropped; reconnecting");
    }

    fn list_hub_sessions(&self) -> Option<Vec<SessionItem>> {
        let req = new_req();
        let answer = self
            .session_hub
            .client
            .as_ref()?
            .request(&req, list_frame(&req))
            .ok()?;
        match answer {
            HostFrame::Sessions { items, .. } => Some(items),
            _ => None,
        }
    }

    /// Attach every live session, in the order the sidebar shows them
    /// (see [`Self::attach_new_hub_sessions`]).
    fn attach_all_hub_sessions(&mut self) {
        let Some(items) = self.list_hub_sessions() else {
            // The connection accepted `list` and never answered: drop it and
            // retry cleanly instead of leaving every session invisible.
            self.note_hub_dropped();
            return;
        };
        self.attach_new_hub_sessions(&items);
        let _ = self.refresh_agents();
    }

    /// Re-list after a reconnect: drop what the hub lost, reattach the
    /// survivors' streams, attach the arrivals.
    fn reconcile_after_reconnect(&mut self) {
        let Some(items) = self.list_hub_sessions() else {
            // The list failed on a live connection; drop and retry cleanly.
            self.note_hub_dropped();
            return;
        };
        self.drop_gone_hub_sessions(&items);
        let own_id = self.own_live_session_id().map(str::to_owned);
        let inside_own =
            own_id.is_some() || items.iter().any(|item| self.is_own_running_item(item));
        let shown_id = self.shown_live_session_id().map(str::to_owned);
        for agent in self
            .interactive_agents
            .iter_mut()
            .chain(self.terminal_agents.iter_mut())
        {
            if own_id.as_deref() == Some(agent.id.as_str()) {
                agent.note_connected();
                continue;
            }
            let send_resize = !inside_own || shown_id.as_deref() == Some(agent.id.as_str());
            if let Err(e) = agent.reattach_with_resize(send_resize) {
                tracing::warn!("Cannot reattach to session '{}': {e}", agent.name);
                if let Some(notice) = agent.proto_error.clone() {
                    self.hub_notice = Some(notice);
                }
            }
        }
        self.attach_new_hub_sessions(&items);
        let _ = self.refresh_agents();
    }

    /// Re-list after a hub broadcast error: drop what the hub lost, attach
    /// the arrivals. Streams stay as they are.
    fn relist_hub_sessions(&mut self) {
        let Some(items) = self.list_hub_sessions() else {
            return;
        };
        self.drop_gone_hub_sessions(&items);
        self.attach_new_hub_sessions(&items);
        let _ = self.refresh_agents();
        self.slow_force = true;
    }

    /// Remove sidebar sessions the hub no longer has.
    fn drop_gone_hub_sessions(&mut self, items: &[SessionItem]) {
        let live: HashSet<&str> = items.iter().map(|item| item.id.as_str()).collect();
        let gone: Vec<String> = self
            .interactive_agents
            .iter()
            .chain(self.terminal_agents.iter())
            .filter(|agent| !live.contains(agent.id.as_str()))
            .map(|agent| agent.id.clone())
            .collect();
        for id in &gone {
            // A daemon restart can fail a resume while this TUI is away: no
            // `exited` frame ever arrives, so reload the row's verdict first
            // — a recorded failure keeps its error card, everything else
            // drops as before.
            self.revive_gone_failed_session(id);
            self.remove_hub_session(id);
        }
    }

    /// A session the hub lost while this TUI was away (daemon restart) whose
    /// row records a failure: reload its exit code and detail so the removal
    /// keeps it as an error card instead of dropping it silently.
    fn revive_gone_failed_session(&mut self, id: &str) {
        let Ok(Some(row)) = self.db.get_interactive_session(id) else {
            return;
        };
        if row.status != "error" {
            return;
        }
        let Ok(detail) = self.db.get_session_exit_detail(id) else {
            return;
        };
        let Some(detail) = detail.filter(|detail| !detail.trim().is_empty()) else {
            return;
        };
        let code = self
            .db
            .get_session_exit_code(id)
            .ok()
            .flatten()
            .unwrap_or(1);
        if code == 0 {
            return;
        }
        if let Some(agent) = self.interactive_agents.iter_mut().find(|a| a.id == id) {
            agent.note_exited(code);
            agent.exit_detail = Some(detail);
        }
    }

    /// Attach the listed sessions the sidebar does not have yet, in the
    /// order the sidebar shows them: newest first — the `started_at DESC`
    /// order `get_active_sessions` resumed them in before this change, so a
    /// restart does not reorder the section (FR6).
    pub(super) fn attach_new_hub_sessions(&mut self, items: &[SessionItem]) {
        let inside_own =
            self.inside_own_session() || items.iter().any(|item| self.is_own_running_item(item));
        let mut items: Vec<&SessionItem> = items.iter().collect();
        items.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        for item in items {
            self.attach_hub_item_with_resize(item, !inside_own);
        }
    }

    /// Attach one hub session into its sidebar list, unless attached.
    fn attach_hub_item(&mut self, item: &SessionItem) {
        let send_resize = !self.inside_own_session();
        self.attach_hub_item_with_resize(item, send_resize);
    }

    fn attach_hub_item_with_resize(&mut self, item: &SessionItem, send_resize: bool) {
        if self.hub_session_attached(&item.id) {
            return;
        }
        // Only a *live* session is attached. One that already exited before
        // this TUI attached is not: attaching it would replay its exit
        // handling (a failure notification, mission closing) for work that
        // ended in an earlier run, and would put a finished card back in the
        // sidebar on every start. The hub drops an exited session from the
        // list, but an exited item can still arrive in a list taken before
        // the removal.
        if item.status != "running" {
            return;
        }
        let is_terminal = item.kind == "terminal";
        let cli = Cli::from_str(&item.cli);
        let accent = if is_terminal {
            self.theme.header_color
        } else {
            let config = crate::domain::canopy_config::CanopyConfig::load(&self.data_dir);
            Self::resume_session_accent(config.get_cli(cli.as_str()))
        };
        if self.is_own_running_item(item) {
            let agent = InteractiveAgent::own_session_placeholder(item, cli, accent);
            self.push_hub_agent(agent, is_terminal);
            let shown = self.shown_live_session_id().map(str::to_owned);
            self.release_hidden_sizes(shown.as_deref());
            self.sized_session_id = None;
            return;
        }
        let (cols, rows) = Self::session_panel_size();
        match InteractiveAgent::attach_item_with_resize(item, cli, accent, cols, rows, send_resize)
        {
            Ok(agent) => self.push_hub_agent(agent, is_terminal),
            Err(e) => tracing::warn!("Cannot attach to hub session '{}': {e}", item.name),
        }
    }

    fn push_hub_agent(&mut self, agent: InteractiveAgent, is_terminal: bool) {
        if is_terminal {
            // The snapshot already carries the scrollback; only the command
            // history needs its cache entry.
            let hist = crate::tui::terminal_history::load_history(&self.data_dir, &agent.name);
            self.terminal_histories.insert(agent.name.clone(), hist);
            self.terminal_agents.push(agent);
        } else {
            self.interactive_agents.push(agent);
        }
        self.reindex_sessions();
        self.slow_force = true;
    }

    pub(super) fn hub_session_attached(&self, id: &str) -> bool {
        self.interactive_agents.iter().any(|a| a.id == id)
            || self.terminal_agents.iter().any(|a| a.id == id)
    }

    fn rename_hub_session(&mut self, id: &str, new_name: &str) {
        let mut changed = false;
        let mut old_name = None;
        let mut old_terminal_name = None;
        for agent in self
            .interactive_agents
            .iter_mut()
            .chain(self.terminal_agents.iter_mut())
        {
            if agent.id != id {
                continue;
            }
            if agent.is_terminal {
                old_terminal_name = Some(agent.name.clone());
            }
            old_name = Some(agent.name.clone());
            agent.name = new_name.to_string();
            changed = true;
            break;
        }
        if let Some(old_name) = old_terminal_name {
            self.rename_terminal_history(&old_name, new_name);
        }
        if changed {
            if let Some(old) = old_name {
                self.record_recent_activity(format!("session renamed: {old} → {new_name}"));
            }
            self.reindex_sessions();
            self.slow_force = true;
        }
    }

    fn rename_terminal_history(&mut self, old_name: &str, new_name: &str) {
        if let Some(hist) = self.terminal_histories.remove(old_name) {
            self.terminal_histories.insert(new_name.to_string(), hist);
        }
    }

    /// Drop one hub session from the sidebar — unless it is a failed
    /// interactive session, which stays as an `error · <tail>` card until
    /// the user dismisses it. Without this the `exited` frame that carries
    /// the failure and the `session_removed` frame that drops the card land
    /// in the same tick, and no failure is ever visible. Terminals always
    /// drop: their poll reaps every exited terminal anyway.
    pub(crate) fn remove_hub_session(&mut self, id: &str) {
        if self.retain_failed_hub_session(id) {
            return;
        }
        self.interactive_agents.retain(|agent| agent.id != id);
        self.terminal_agents.retain(|agent| agent.id != id);
        self.reindex_sessions();
        self.slow_force = true;
    }

    /// Keep a failed interactive session as its error card: fold the arrived
    /// exit code into its status so the row reads `error · <first detail
    /// line>` and the exit poll handles (but never reaps) it. True when the
    /// session was retained. Only a nonzero exit WITH a recorded detail is
    /// kept — an explicit `kill` clears the detail, so a user-closed session
    /// still drops instead of lingering as a false failure.
    fn retain_failed_hub_session(&mut self, id: &str) -> bool {
        let Some(agent) = self.interactive_agents.iter_mut().find(|a| a.id == id) else {
            return false;
        };
        agent.poll();
        let failed = matches!(
            agent.status,
            crate::tui::agent::AgentStatus::Exited(code) if code != 0
        ) && agent
            .exit_detail
            .as_deref()
            .is_some_and(|detail| !detail.trim().is_empty());
        if failed {
            self.slow_force = true;
        }
        failed
    }

    /// Record an `exited` frame from the control connection. A natural exit
    /// also arrives on the session's own stream; both fold into the same
    /// exit code and `poll` picks it up on this tick. A nonzero exit also
    /// loads the row's failure detail (the hub wrote the harness's head and
    /// tail there before emitting this frame) so the sidebar card shows
    /// *why* without opening logs.
    /// A `foreground` frame: the session's PTY foreground group changed.
    fn note_hub_session_foreground(&mut self, id: &str, shell: bool) {
        for agent in self
            .interactive_agents
            .iter_mut()
            .chain(self.terminal_agents.iter_mut())
            .filter(|agent| agent.id == id)
        {
            agent.note_foreground(shell);
        }
    }

    fn note_hub_session_exited(&mut self, id: &str, code: i32) {
        let detail = if code == 0 {
            None
        } else {
            self.db.get_session_exit_detail(id).ok().flatten()
        };
        for agent in self
            .interactive_agents
            .iter_mut()
            .chain(self.terminal_agents.iter_mut())
        {
            if agent.id == id {
                agent.note_exited(code);
                if detail.is_some() {
                    agent.exit_detail = detail.clone();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
