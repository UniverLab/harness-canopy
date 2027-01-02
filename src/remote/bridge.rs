//! The session hub as a paired device sees it.
//!
//! A device peer is a remote client, not a local one: it speaks the same
//! protocol v1 frames as `/sessions/ws`, with one extra rule —
//!
//! * `resize` sizes the PTY only for the host owner's own paired device
//!   (clamped, at most one per 100 ms per session, latest wins); every
//!   guest answers `forbidden` (`not_found` outside its grant). Any resize
//!   reaches attached peers as `resized{id,cols,rows}` (see
//!   `bridge_resize.rs`).
//!
//!   `spawn`, `kill`, `graphs`, `graph_watch`, `graph_control`, `catalog`,
//!   `compose`, `resumable_list`, `session_resume` and `dir_list` are
//!   owner-only too: a guest inside its grant answers
//!   `forbidden` naming the frame, and `kill` outside the grant stays
//!   `not_found`.
//!
//!   `quick_prompts` lists the quick prompts' names and descriptions for
//!   any peer (bodies never leave the host). `quick_prompt{id,name}`
//!   delivers the named prompt inside the peer's grant, answering `composing`
//!   while the session holds unsent input. A bare `quick_prompt{text}` stays
//!   refused here.
//!
//! Terminal sessions are first-class here, as on the local socket: they
//! list, attach, and (for the owner) spawn without `cli` they open the
//! default shell. Only their shelf files stay hidden (see
//! `handle_shelf_list`).
//!
//! Outbound frames are size-bounded for a data channel: raw `out`,
//! `snapshot` and `file` payloads are split into chunks that keep the source
//! `seq`, the snapshot's first part staying in the `snapshot` frame (with
//! `cols`/`rows`) and the rest travelling as `snapshot_more{id,data,last}`.
//! Shelf transfers interleave with `out` frames, at most two per device — a
//! third `shelf_get` answers `error{code:"busy"}`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

use crate::remote::metrics::{
    handle_host_metrics, handle_host_metrics_unwatch, handle_host_metrics_watch, MetricsSource,
    MetricsWatch,
};
use crate::remote::trust::{Grant, GrantScope};
use crate::sessions::catalog::handle_catalog_for;
use crate::sessions::dir_list::handle_dir_list;
use crate::sessions::graphs::{
    handle_graph_control, handle_graph_unwatch, handle_graph_watch, handle_graphs,
};
use crate::sessions::protocol::{
    error_frame, exited_frame, parse_client_frame, resized_frame, session_added_frame,
    session_removed_frame, session_renamed_frame, sessions_frame, shelf_removed_frame, toast_frame,
    ClientFrame, SessionItem, ERR_BAD_REQUEST, ERR_DELIVERY_FAILED, ERR_FORBIDDEN, ERR_INTERNAL,
    ERR_NOT_FOUND,
};
use crate::sessions::protocol_resume::{handle_resumable_list, handle_session_resume};
use crate::sessions::ws::no_such_session;
use crate::sessions::ws::{quick_prompts_frame, OutTx, SessionsState};
use crate::sessions::{HubEvent, SessionKind, SessionStatus};

#[path = "bridge_common.rs"]
mod common;
pub use common::CHUNK_BYTES;
#[cfg(test)]
pub use common::MAX_FRAME_BYTES;
use common::{owner_denied, send, spawn_request};

/// Attached output forwarders of one device peer, by session id.
type Attached = HashMap<String, JoinHandle<()>>;

/// One device peer's view of the hub.
pub struct RemoteBridge {
    pub(crate) state: Arc<SessionsState>,
    attached: Attached,
    /// Running `graph_watch` polls, by graph id: aborted with the bridge
    /// (the data channel closed), so no watch outlives its connection.
    watches: HashMap<String, JoinHandle<()>>,
    /// At most two `shelf_get` transfers in flight per device.
    pub(crate) transfers: Arc<Semaphore>,
    /// Running shelf transfers, aborted when the peer goes away.
    shelf_tasks: Vec<JoinHandle<()>>,
    /// At most three uploads in flight per device.
    pub(crate) uploads: Arc<Semaphore>,
    /// The permit each in-flight upload holds; removing an entry frees its
    /// slot on end, abort or a lost grant.
    pub(crate) upload_permits: HashMap<String, tokio::sync::OwnedSemaphorePermit>,
    /// Terminal-session files hidden from this peer, so their later
    /// `shelf_removed` is hidden too.
    hidden_files: HashSet<String>,
    /// Where `host.metrics` reads: the sampler's last sample.
    metrics: MetricsSource,
    /// The channel's one metrics watch, if any.
    metrics_watch: Option<MetricsWatch>,
    /// What this peer's login may see and touch.
    pub(crate) scope: GrantScope,
    /// Per-session `resize` throttles for this device.
    pub(crate) resize_gates: resize::ResizeGates,
    /// Deferred (throttled) resizes, aborted when the peer goes away.
    pub(crate) resize_tasks: Vec<JoinHandle<()>>,
    /// This device's key in the hub's size table: its `resize` sizes for
    /// it, and its `resize_release` (or vanishing) lets go of it.
    pub(crate) resize_key: String,
    /// Which paired device this peer is, plus where the VAPID key lives
    /// (`None` until the connection serves the peer).
    pub(crate) push: Option<push_frames::PushContext>,
    /// Loopback tunnel forwards of this peer, in memory only.
    pub(crate) tunnel: crate::remote::tunnel::TunnelTable,
    /// In-flight tunnel pumps by request id, with their loopback port.
    pub(crate) tunnel_tasks: tunnel_frames::TunnelTasks,
    /// `http_req` bodies still collecting (`last: false` seen so far).
    pub(crate) tunnel_pending:
        std::collections::HashMap<String, crate::sessions::protocol::HttpReqArgs>,
    /// The device's dictation transcription, if one is collecting or running.
    pub(crate) transcription: Option<transcribe::Transcription>,
    /// The host's live device peers, for `guests` (`None` until served).
    peers: Option<crate::remote::connection::DevicePeers>,
    /// The host's live connection registry, so `guest_remove` closes the
    /// peer's connection as well as its bridge (`None` until served).
    pub(super) connections: Option<crate::remote::relay::ConnectionRegistry>,
}

impl RemoteBridge {
    /// Bridge the hub behind `state` for one device peer. Files already on
    /// a terminal shelf hide from the start, so their later `shelf_removed`
    /// stays hidden too (one indexed query per terminal session).
    pub fn new(state: Arc<SessionsState>) -> Self {
        Self::with_metrics(state, Arc::new(crate::system::host_metrics::snapshot))
    }

    /// Bridge the hub for one guest peer: [`Grant::All`] sees today's view;
    /// a scoped peer sees only its granted names, and anything outside the
    /// grant answers `not_found` (never `forbidden`: it would confirm it).
    pub fn with_grant(state: Arc<SessionsState>, grant: Grant, can_upload: bool) -> Self {
        let mut bridge = Self::new(state);
        bridge.scope = GrantScope::new(grant);
        bridge.scope.set_can_upload(can_upload);
        bridge.scope.set_owner(false);
        if !bridge.scope.is_all() {
            bridge.hide_unseen_shelf_files();
        }
        bridge
    }

    /// Mark this peer as the host owner's own paired device (the only remote
    /// party allowed to `resize`).
    pub fn set_owner(&mut self, owner: bool) {
        self.scope.set_owner(owner);
    }

    fn with_metrics(state: Arc<SessionsState>, metrics: MetricsSource) -> Self {
        let mut hidden_files = HashSet::new();
        for session in state.hub.list() {
            if session.kind == SessionKind::Terminal {
                for item in state.shelf.list(Some(&session.id)) {
                    hidden_files.insert(item.file_id);
                }
            }
        }
        Self {
            state,
            attached: HashMap::new(),
            watches: HashMap::new(),
            transfers: Arc::new(Semaphore::new(2)),
            shelf_tasks: Vec::new(),
            uploads: Arc::new(Semaphore::new(3)),
            upload_permits: HashMap::new(),
            hidden_files,
            metrics,
            metrics_watch: None,
            scope: GrantScope::all(),
            resize_gates: resize::ResizeGates::new(),
            resize_tasks: Vec::new(),
            resize_key: uuid::Uuid::new_v4().to_string(),
            push: None,
            connections: None,
            tunnel: crate::remote::tunnel::TunnelTable::new(),
            tunnel_tasks: std::collections::HashMap::new(),
            tunnel_pending: std::collections::HashMap::new(),
            transcription: None,
            peers: None,
        }
    }

    /// Answer one inbound client frame. Sync frames answer inline; `prompt`
    /// and `kill` answer from a blocking task, exactly like the local socket.
    /// `graph_watch` and `graph_control` are awaited here (they validate and
    /// work off the executor) before the next frame is processed.
    pub async fn handle_text(&mut self, text: &str, out: &OutTx) {
        let Some(frame) = Self::parse_text_frame(text, out) else {
            return;
        };
        match frame {
            ClientFrame::List { req } => self.handle_list(&req, out),
            ClientFrame::Attach { id, accept } => {
                self.attach(&id, accept.iter().any(|e| e == "deflate"), out);
            }
            ClientFrame::Detach { id } => self.detach(&id, out),
            ClientFrame::Input { id, data } => self.handle_input(&id, &data, out),
            ClientFrame::Prompt { req, id, text } => self.handle_prompt_text(req, &id, text, out),
            ClientFrame::PromptDraft { req, id, draft } => {
                self.handle_prompt_draft_frame(out, req, &id, draft);
            }
            frame @ (ClientFrame::QuickPrompt { .. }
            | ClientFrame::QuickPrompts { .. }
            | ClientFrame::QuickPromptNamed { .. }) => self.handle_quick_prompt(frame, out),
            frame @ (ClientFrame::PromptSchedule { .. }
            | ClientFrame::ScheduledList { .. }
            | ClientFrame::ScheduledCancel { .. }) => self.handle_schedule(frame, out),
            ClientFrame::Resize { id, cols, rows } => self.handle_resize(&id, cols, rows, out),
            ClientFrame::ResizeRelease { id } => self.handle_resize_release(&id, out),
            ClientFrame::Spawn {
                req,
                kind,
                cli,
                model,
                workdir,
                name,
                prompt,
                ext,
            } => {
                if !self.scope.is_owner() {
                    owner_denied(out, Some(&req), "spawn");
                    return;
                }
                let request = spawn_request(cli, model, workdir, name, prompt, *ext);
                self.handle_spawn(req, &kind, request, out);
            }
            ClientFrame::Kill { req, id } => self.handle_kill(req, &id, out),
            frame @ (ClientFrame::PushKey { .. }
            | ClientFrame::PushSubscribe { .. }
            | ClientFrame::PushUnsubscribe { .. }
            | ClientFrame::PushPrefs { .. }
            | ClientFrame::PushPrefsSet { .. }
            | ClientFrame::NotificationsList { .. }
            | ClientFrame::NotificationsRead { .. }) => {
                self.handle_push_or_notification(frame, out);
            }
            frame @ (ClientFrame::TunnelPorts { .. }
            | ClientFrame::TunnelOpen { .. }
            | ClientFrame::TunnelClose { .. }
            | ClientFrame::HttpReq(..)
            | ClientFrame::HttpCancel { .. }) => {
                self.handle_tunnel_text(frame, out).await;
            }
            frame @ (ClientFrame::Transcribe { .. } | ClientFrame::TranscribeCancel { .. }) => {
                self.handle_dictation(frame, out);
            }
            frame @ (ClientFrame::Guests { .. }
            | ClientFrame::GuestPermission { .. }
            | ClientFrame::GuestSessions { .. }
            | ClientFrame::GuestExpiry { .. }
            | ClientFrame::GuestRemove { .. }) => self.handle_guest_frame(frame, out),
            frame @ (ClientFrame::ShelfPutBegin { .. }
            | ClientFrame::ShelfPutPart { .. }
            | ClientFrame::ShelfPutEnd { .. }
            | ClientFrame::ShelfPutAbort { .. }
            | ClientFrame::ShelfSeen { .. }
            | ClientFrame::ShelfComment { .. }
            | ClientFrame::ShelfCommentDelete { .. }
            | ClientFrame::ShelfComments { .. }
            | ClientFrame::ShelfDecide { .. }) => self.handle_shelf_put_or_review(frame, out),
            frame @ (ClientFrame::ShelfList { .. }
            | ClientFrame::ShelfGet { .. }
            | ClientFrame::ShelfDelete { .. }
            | ClientFrame::Compose { .. }
            | ClientFrame::Catalog { .. }
            | ClientFrame::Graphs { .. }
            | ClientFrame::GraphWatch { .. }
            | ClientFrame::GraphUnwatch { .. }
            | ClientFrame::GraphControl { .. }
            | ClientFrame::ResumableList { .. }
            | ClientFrame::SessionResume { .. }
            | ClientFrame::DirList { .. }
            | ClientFrame::HostMetrics { .. }
            | ClientFrame::HostMetricsWatch { .. }
            | ClientFrame::HostMetricsUnwatch
            | ClientFrame::ToastDismiss { .. }
            | ClientFrame::ToastSnooze { .. }) => self.handle_read_frame(frame, out).await,
        }
    }

    /// Push or notification preference frames: split back out so the
    /// `handle_text` match stays under the function-size gate.
    fn handle_push_or_notification(&mut self, frame: ClientFrame, out: &OutTx) {
        match frame {
            frame @ (ClientFrame::PushKey { .. }
            | ClientFrame::PushSubscribe { .. }
            | ClientFrame::PushUnsubscribe { .. }
            | ClientFrame::PushPrefs { .. }
            | ClientFrame::PushPrefsSet { .. }) => self.handle_push_frame(frame, out),
            frame @ (ClientFrame::NotificationsList { .. }
            | ClientFrame::NotificationsRead { .. }) => {
                self.handle_notification_frame(&frame, out);
            }
            _ => unreachable!("non-push frame routed to handle_push_or_notification"),
        }
    }

    /// Parse one text frame, answering `bad_request` when it does not
    /// parse. Split out so `handle_text` stays under the function-size gate.
    fn parse_text_frame(text: &str, out: &OutTx) -> Option<ClientFrame> {
        match parse_client_frame(text) {
            Ok(frame) => Some(frame),
            Err(error) => {
                let _ = out.send(error_frame(
                    error.req.as_deref(),
                    ERR_BAD_REQUEST,
                    &error.message,
                ));
                None
            }
        }
    }

    /// One-shot prompt frames: split out so the `handle_text` match stays
    /// under the function-size gate.
    fn handle_quick_prompt(&mut self, frame: ClientFrame, out: &OutTx) {
        match frame {
            ClientFrame::QuickPrompt { req, .. } => quick_prompt::refuse_quick_prompt(out, &req),
            ClientFrame::QuickPrompts { req } => send(out, quick_prompts_frame(&req)),
            ClientFrame::QuickPromptNamed { req, id, name } => {
                self.handle_quick_prompt_named(req, &id, &name, out);
            }
            _ => unreachable!("non-prompt frame routed to handle_quick_prompt"),
        }
    }

    /// Kill a session: the grant check runs first, so a session outside the
    /// grant still answers `not_found` and never confirms it exists.
    fn handle_kill(&self, req: String, id: &str, out: &OutTx) {
        if !self.scope.granted(&self.state.hub, Some(&req), id, out) {
            return;
        }
        if !self.scope.is_owner() {
            owner_denied(out, Some(&req), "kill");
            return;
        }
        kill::deliver_kill(self.state.hub.clone(), req, id.to_string(), out.clone());
    }

    /// Answer one read frame: shelf, catalog, graphs and host metrics, plus
    /// the owner-only `graph_control` that pauses or continues a graph.
    /// The session-mutating arms stay in [`Self::handle_text`], which only
    /// routes the variants matched here, so both matches stay exhaustive: a
    /// new frame fails to compile until both sides name it.
    async fn handle_read_frame(&mut self, frame: ClientFrame, out: &OutTx) {
        match frame {
            ClientFrame::ShelfList { .. }
            | ClientFrame::ShelfGet { .. }
            | ClientFrame::ShelfDelete { .. } => self.handle_shelf_read_frame(frame, out),
            ClientFrame::Compose { req, draft } => self.handle_compose_frame(out, req, draft),
            ClientFrame::Catalog { req } => {
                if self.owner_allowed(out, &req, "catalog") {
                    handle_catalog_for(&self.state, out, req, self.scope.is_owner());
                }
            }
            ClientFrame::Graphs { req } => {
                if self.owner_allowed(out, &req, "graphs") {
                    handle_graphs(&self.state, out, req);
                }
            }
            ClientFrame::GraphWatch { req, id } => {
                if self.owner_allowed(out, &req, "graph_watch") {
                    handle_graph_watch(&self.state, out, &mut self.watches, req, id).await;
                }
            }
            ClientFrame::GraphUnwatch { id } => {
                handle_graph_unwatch(&mut self.watches, &id);
            }
            ClientFrame::GraphControl { req, id, action } => {
                if self.owner_allowed(out, &req, "graph_control") {
                    handle_graph_control(&self.state, out, req, id, action).await;
                }
            }
            ClientFrame::ResumableList { req } => {
                if self.owner_allowed(out, &req, "resumable_list") {
                    handle_resumable_list(&self.state, out, req);
                }
            }
            ClientFrame::SessionResume { req, id } => {
                if self.owner_allowed(out, &req, "session_resume") {
                    handle_session_resume(&self.state, out, req, id);
                }
            }
            ClientFrame::DirList { req, path } => {
                if self.owner_allowed(out, &req, "dir_list") {
                    handle_dir_list(&self.state, out, req, path);
                }
            }
            frame @ (ClientFrame::HostMetrics { .. }
            | ClientFrame::HostMetricsWatch { .. }
            | ClientFrame::HostMetricsUnwatch
            | ClientFrame::ToastDismiss { .. }
            | ClientFrame::ToastSnooze { .. }) => self.handle_metrics_or_toast(frame, out),
            ClientFrame::List { .. }
            | ClientFrame::Attach { .. }
            | ClientFrame::Detach { .. }
            | ClientFrame::Input { .. }
            | ClientFrame::Prompt { .. }
            | ClientFrame::QuickPrompt { .. }
            | ClientFrame::QuickPrompts { .. }
            | ClientFrame::QuickPromptNamed { .. }
            | ClientFrame::PromptDraft { .. }
            | ClientFrame::PromptSchedule { .. }
            | ClientFrame::ScheduledList { .. }
            | ClientFrame::ScheduledCancel { .. }
            | ClientFrame::Resize { .. }
            | ClientFrame::ResizeRelease { .. }
            | ClientFrame::Spawn { .. }
            | ClientFrame::Kill { .. }
            | ClientFrame::PushKey { .. }
            | ClientFrame::PushSubscribe { .. }
            | ClientFrame::PushUnsubscribe { .. }
            | ClientFrame::PushPrefs { .. }
            | ClientFrame::PushPrefsSet { .. }
            | ClientFrame::NotificationsList { .. }
            | ClientFrame::NotificationsRead { .. }
            | ClientFrame::ShelfPutBegin { .. }
            | ClientFrame::ShelfPutPart { .. }
            | ClientFrame::ShelfPutEnd { .. }
            | ClientFrame::ShelfPutAbort { .. }
            | ClientFrame::ShelfSeen { .. }
            | ClientFrame::ShelfComment { .. }
            | ClientFrame::ShelfCommentDelete { .. }
            | ClientFrame::ShelfComments { .. }
            | ClientFrame::ShelfDecide { .. }
            | ClientFrame::Transcribe { .. }
            | ClientFrame::TranscribeCancel { .. }
            | ClientFrame::TunnelPorts { .. }
            | ClientFrame::TunnelOpen { .. }
            | ClientFrame::TunnelClose { .. }
            | ClientFrame::HttpReq(..)
            | ClientFrame::HttpCancel { .. }
            | ClientFrame::Guests { .. }
            | ClientFrame::GuestPermission { .. }
            | ClientFrame::GuestSessions { .. }
            | ClientFrame::GuestExpiry { .. }
            | ClientFrame::GuestRemove { .. } => {
                unreachable!("session frames never route to handle_read_frame");
            }
        }
    }

    fn handle_metrics_or_toast(&mut self, frame: ClientFrame, out: &OutTx) {
        match frame {
            ClientFrame::HostMetrics { req } => {
                if self.owner_allowed(out, &req, "host.metrics") {
                    handle_host_metrics(&self.metrics, out, &req);
                }
            }
            ClientFrame::HostMetricsWatch { interval_s } => {
                if self.owner_allowed_noreq(out, "host.metrics.watch") {
                    handle_host_metrics_watch(
                        &mut self.metrics_watch,
                        &self.metrics,
                        out,
                        interval_s,
                    );
                }
            }
            ClientFrame::HostMetricsUnwatch => {
                handle_host_metrics_unwatch(&mut self.metrics_watch);
            }
            frame @ (ClientFrame::ToastDismiss { .. } | ClientFrame::ToastSnooze { .. }) => {
                let req = match &frame {
                    ClientFrame::ToastDismiss { req, .. }
                    | ClientFrame::ToastSnooze { req, .. } => req.clone(),
                    _ => String::new(),
                };
                if self.owner_allowed(out, &req, "toast") {
                    let reply = crate::sessions::ws_toast::handle(self.state.hub.db(), frame);
                    send(out, reply);
                }
            }
            _ => {}
        }
    }

    /// `true` when this peer may run an owner-only frame; a guest already
    /// got its `forbidden` answer naming the frame.
    fn owner_allowed(&self, out: &OutTx, req: &str, frame: &str) -> bool {
        if self.scope.is_owner() {
            return true;
        }
        owner_denied(out, Some(req), frame);
        false
    }

    /// `true` when this peer may run an owner-only frame without a `req`
    /// id; a guest already got its `forbidden` answer naming the frame.
    fn owner_allowed_noreq(&self, out: &OutTx, frame: &str) -> bool {
        if self.scope.is_owner() {
            return true;
        }
        owner_denied(out, None, frame);
        false
    }

    /// Forward one hub lifecycle event, with ungranted sessions
    /// filtered out.
    pub fn handle_event(&mut self, event: HubEvent, out: &OutTx) {
        match event {
            HubEvent::SessionAdded(mut item) => {
                if self.scope.note_listed(&item.id, &item.name) {
                    if !self.scope.is_owner() {
                        item.error_detail = None;
                    }
                    send(out, session_added_frame(&item));
                }
            }
            HubEvent::SessionRemoved(id) => {
                let mut was_attached = false;
                if let Some(task) = self.attached.remove(&id) {
                    task.abort();
                    was_attached = true;
                }
                if self.scope.removed_forwards(&id, was_attached) {
                    send(out, session_removed_frame(&id));
                }
            }
            HubEvent::SessionRenamed { id, name } => {
                if self.scope.allows(&name) {
                    self.scope.note_listed(&id, &name);
                    send(out, session_renamed_frame(&id, &name));
                } else if self
                    .scope
                    .removed_forwards(&id, self.attached.contains_key(&id))
                {
                    if let Some(task) = self.attached.remove(&id) {
                        task.abort();
                    }
                    send(out, session_removed_frame(&id));
                }
            }
            HubEvent::Exited { id, code, to_all } => {
                if self
                    .scope
                    .exited_forwards(&id, to_all, self.attached.contains_key(&id))
                {
                    send(out, exited_frame(&id, code));
                }
            }
            HubEvent::SessionForeground { id, shell } => self.forward_foreground(out, &id, shell),
            HubEvent::Resized {
                id,
                cols,
                rows,
                remote,
                remote_name,
            } => {
                // Attach is grant-checked, so an attached session is granted.
                if self.attached.contains_key(&id) {
                    let name = remote_name.as_deref();
                    send(out, resized_frame(&id, cols, rows, remote, name));
                }
            }
            // Releases stay host-local: remote peers never size, so they
            // never need to re-assert a size.
            HubEvent::SizeReleased { .. } => {}
            HubEvent::ShelfAdded(item) => {
                if self.hidden_terminal_file(item.session_id.as_deref())
                    || self
                        .scope
                        .hidden_file(&self.state.hub, item.session_id.as_deref())
                {
                    self.hidden_files.insert(item.file_id.clone());
                } else {
                    self.send_shelf_added(&item, out);
                }
            }
            HubEvent::ShelfRemoved { file_id } => {
                if self.hidden_files.remove(&file_id) {
                    // Hidden on arrival: the removal stays hidden too.
                } else {
                    send(out, shelf_removed_frame(&file_id));
                }
            }
            HubEvent::ShelfReview { item } => {
                // Owner surfaces only: the owner's devices refresh the row;
                // guests never receive the owner's review state.
                if !self.scope.is_owner() {
                    return;
                }
                if self.hidden_terminal_file(item.session_id.as_deref())
                    || self
                        .scope
                        .hidden_file(&self.state.hub, item.session_id.as_deref())
                {
                    return;
                }
                self.send_shelf_added(&item, out);
            }
            HubEvent::Toast(toast) => send(out, toast_frame(&toast)),
            HubEvent::Notification { .. } | HubEvent::NotificationsRead { .. } => {
                self.forward_notification(&event, out);
            }
        }
    }

    /// Abort every output forwarder, graph watch, shelf transfer and
    /// metrics watch (the data channel closed or the device was revoked).
    /// In-flight uploads are abandoned with their temps: only this bridge
    /// knows their reserved ids, so nothing else can finish them, and an
    /// in-map temp would otherwise survive the orphan sweep until a restart.
    pub fn abort(&mut self) {
        for task in self.attached.drain() {
            task.1.abort();
        }
        for task in self.watches.drain() {
            task.1.abort();
        }
        for task in self.shelf_tasks.drain(..) {
            task.abort();
        }
        for task in self.resize_tasks.drain(..) {
            task.abort();
        }
        // A device that vanishes lets go of every session it sized: each
        // keeps its last size until a local attach or input takes it back.
        // One release per sized session tells the attached TUIs.
        let sized: Vec<String> = self.resize_gates.keys().cloned().collect();
        self.resize_gates.clear();
        for id in sized {
            self.state.hub.release_remote(&id, &self.resize_key);
            self.state.hub.emit(HubEvent::SizeReleased { id });
        }
        for file_id in self.upload_permits.keys().cloned().collect::<Vec<_>>() {
            self.state.shelf.abort_upload(&file_id);
        }
        self.upload_permits.clear();
        self.transcription = None;
        self.metrics_watch = None;
        self.abort_tunnel();
    }

    /// Record a shelf event's hidden-ness without forwarding it. The serve
    /// loop feeds pre-greeting events here: nothing may overtake `hello`,
    /// but a terminal file that lands during the handshake must still hide
    /// its later removal.
    pub fn note_hidden(&mut self, event: &HubEvent) {
        match event {
            HubEvent::ShelfAdded(item) => {
                if self.hidden_terminal_file(item.session_id.as_deref())
                    || self
                        .scope
                        .hidden_file(&self.state.hub, item.session_id.as_deref())
                {
                    self.hidden_files.insert(item.file_id.clone());
                }
            }
            HubEvent::ShelfRemoved { file_id } => {
                self.hidden_files.remove(file_id);
            }
            _ => {}
        }
    }

    fn handle_list(&mut self, req: &str, out: &OutTx) {
        let mut items: Vec<SessionItem> = self
            .state
            .hub
            .list()
            .iter()
            .filter(|session| self.scope.allows(&session.name()))
            .map(|session| self.session_item(session))
            .collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        for item in &items {
            self.scope.note_listed(&item.id, &item.name);
        }
        send(out, sessions_frame(req, &items));
    }

    fn attach(&mut self, id: &str, deflate: bool, out: &OutTx) {
        if !self.scope.granted(&self.state.hub, None, id, out) {
            return;
        }
        let Some(session) = self.state.hub.get(id) else {
            let _ = out.send(error_frame(None, ERR_NOT_FOUND, &no_such_session(id)));
            return;
        };
        let Some((snapshot, rx)) = session.attach() else {
            let _ = out.send(error_frame(None, ERR_INTERNAL, "session unavailable"));
            return;
        };
        if let Some(previous) = self.attached.remove(id) {
            previous.abort();
        }
        let frames = forward::split_snapshot_frames(
            id,
            snapshot.cols,
            snapshot.rows,
            snapshot.seq,
            &snapshot.data,
            deflate,
        );
        // The snapshot's wire bytes still owe a pass through the connection's
        // byte budget: the forwarder credits them so output produced while
        // the snapshot travels queues behind it instead of asking for a
        // second snapshot.
        let wire = frames.iter().map(String::len).sum();
        for frame in frames {
            send(out, frame);
        }
        let task = forward::spawn_forwarder(session, snapshot.seq, rx, out.clone(), wire, deflate);
        self.attached.insert(id.to_string(), task);
    }

    fn detach(&mut self, id: &str, out: &OutTx) {
        if self.state.hub.get(id).is_none() {
            let _ = out.send(error_frame(None, ERR_NOT_FOUND, &no_such_session(id)));
            return;
        }
        if let Some(task) = self.attached.remove(id) {
            task.abort();
        }
    }

    fn handle_input(&mut self, id: &str, data: &[u8], out: &OutTx) {
        if !self.scope.granted(&self.state.hub, None, id, out) {
            return;
        }
        if !self.scope.writable(&self.state.hub, None, id, out) {
            return;
        }
        let Some(session) = self.state.hub.get(id) else {
            let _ = out.send(error_frame(None, ERR_NOT_FOUND, &no_such_session(id)));
            return;
        };
        if session.status() != SessionStatus::Running {
            let _ = out.send(error_frame(None, ERR_FORBIDDEN, "session has exited"));
            return;
        }
        if let Err(error) = session.write_to_pty(data) {
            let _ = out.send(error_frame(None, ERR_DELIVERY_FAILED, &error.to_string()));
        }
    }
}

#[cfg(test)]
#[path = "bridge_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "bridge_transcribe_tests.rs"]
mod transcribe_tests;

#[cfg(test)]
#[path = "bridge_deflate_tests.rs"]
mod deflate_tests;

#[cfg(test)]
#[path = "bridge_error_detail_tests.rs"]
mod error_detail_tests;

#[path = "bridge_read.rs"]
mod read;

#[path = "bridge_upload.rs"]
mod upload;

#[path = "bridge_grant.rs"]
mod grant_swap;

#[path = "bridge_transcribe.rs"]
mod transcribe;

#[path = "bridge_resize.rs"]
pub(crate) mod resize;

#[path = "bridge_forward.rs"]
mod forward;

#[path = "bridge_push.rs"]
mod push_frames;

#[path = "bridge_notify.rs"]
mod notify_frames;

#[path = "bridge_kill.rs"]
mod kill;

#[path = "bridge_tunnel.rs"]
mod tunnel_frames;

#[path = "bridge_prompt.rs"]
mod prompt;

#[path = "bridge_quick_prompt.rs"]
mod quick_prompt;

#[path = "bridge_guests.rs"]
mod guests;

#[path = "bridge_shelf_review.rs"]
mod shelf_review;
