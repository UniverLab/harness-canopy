//! Live device peers: at most four, each revocable, each bridged to the hub.
//!
//! A peer registers here only after its offer verified and its answer was
//! built; the fifth offer gets `busy`. Every peer holds the
//! [`ConnectionRegistry`] token for its device, so a revoke (CLI or another
//! process) closes the peer within a second, and the data channel's close
//! detaches every session it attached.
//!
//! `ice` and `bye` bodies carry no device id: the relay envelope's `from` is
//! the address, so every handle remembers the connection id it answers to.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::sessions::outbound;
use crate::sessions::protocol::{error_frame, hello_frame, installed_harnesses, ERR_REVOKED};
use crate::sessions::ws::{OutTx, SessionsState};
use crate::sessions::HubEvent;

use super::bridge::RemoteBridge;
use super::peer::{LinkState, Peer, PeerEvent};
use super::peer_attempt::{classify, AttemptStats, EarlyIce};
use super::relay::{ConnectionRegistry, SignalTx};
use super::signaling::{self, IceCandidate, MAX_DEVICE_PEERS};
use super::trust::Grant;

/// What the relay routes into one live peer after the answer.
///
/// `Debug` is manual (in `connection_restart`): the restart's host key never
/// prints.
pub enum Control {
    /// An `ice` candidate from the device, with when the relay routed it.
    /// The arrival time predates any queueing: a candidate routed before
    /// the remote description still counts as early when the serve loop
    /// only adds it later.
    Ice(IceCandidate, Instant),
    /// A freshly resolved grant for a live guest: the bridge replaces its
    /// scope before the next frame is handled.
    Grant { grant: Grant, upload: bool },
    /// An ICE restart offer for this live peer: re-answer on the same
    /// connection, keeping the channel, the bridge and the streams.
    Restart(super::connection_restart::RestartRequest),
}

/// What a guest peer was opened with: the identity and grant snapshot the
/// reaper rechecks while the peer is live.
#[derive(Debug, Clone)]
pub struct GuestMeta {
    /// The tracked, normalized login.
    pub login: String,
    /// The grant resolved when the offer verified.
    pub grant: Grant,
    /// The upload flag resolved when the offer verified.
    pub upload: bool,
}

pub(super) struct PeerHandle {
    /// Relay connection id this peer answers `ice`/`bye` from.
    pub(super) from: String,
    pub(super) token: Arc<CancellationToken>,
    pub(super) control: mpsc::UnboundedSender<Control>,
    /// `Some` for guest peers, `None` for owner devices (never touched by
    /// the guest recheck).
    meta: Option<GuestMeta>,
    /// ICE credentials the connection was built with, for restart checks.
    pub(super) remote_creds: Option<(String, String)>,
    /// ICE restarts answered on this connection so far.
    pub(super) restarts: u8,
}

/// Live device peers, keyed by `device_id`.
#[derive(Clone, Default)]
pub struct DevicePeers {
    pub(super) inner: Arc<Mutex<HashMap<String, PeerHandle>>>,
    /// Devices whose peer must hear `error{code:"revoked"}` before its
    /// channel closes. Marked by [`Self::close_revoked`], taken by the serve
    /// loop, forgotten by [`Self::remove`] — always under the `inner` lock
    /// first, so a mark never leaks into a later generation.
    revoked: Arc<Mutex<HashSet<String>>>,
    /// Counts of `ice` candidates that arrived for a `from` connection id
    /// before any peer registered for it. Always locked after `inner`.
    early_ice: Arc<Mutex<HashMap<String, EarlyIce>>>,
}

/// Cap on distinct `from` keys retained in `early_ice` before any peer exists.
const MAX_EARLY_ICE_KEYS: usize = 64;

impl DevicePeers {
    /// How many peers are live. Status-surface API alongside [`Self::live_ids`].
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.inner.lock().map(|map| map.len()).unwrap_or(0)
    }

    /// Whether no peer is live.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The ids of the devices with a live peer.
    pub fn live_ids(&self) -> Vec<String> {
        self.inner
            .lock()
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Register one peer. `false` means [`MAX_DEVICE_PEERS`] other devices are
    /// already live (the caller answers `busy`). A device that reconnects
    /// replaces its own handle, so a reconnect never consumes a second slot.
    pub fn register(
        &self,
        device_id: &str,
        from: &str,
        token: Arc<CancellationToken>,
        control: mpsc::UnboundedSender<Control>,
    ) -> bool {
        self.register_inner(device_id, from, token, control, None)
    }

    /// Register one guest peer. Same slot cap and reconnect-replace as
    /// [`Self::register`], storing the grant snapshot for the recheck.
    pub fn register_guest(
        &self,
        key: &str,
        from: &str,
        token: Arc<CancellationToken>,
        control: mpsc::UnboundedSender<Control>,
        meta: GuestMeta,
    ) -> bool {
        self.register_inner(key, from, token, control, Some(meta))
    }

    /// One slot-capped reconnect-replace insert: owner peers carry no grant
    /// snapshot (`None`), guest peers carry `Some` of what the offer opened
    /// with for the reaper's recheck.
    fn register_inner(
        &self,
        key: &str,
        from: &str,
        token: Arc<CancellationToken>,
        control: mpsc::UnboundedSender<Control>,
        meta: Option<GuestMeta>,
    ) -> bool {
        let Ok(mut map) = self.inner.lock() else {
            return false;
        };
        if map.len() >= MAX_DEVICE_PEERS && !map.contains_key(key) {
            return false;
        }
        map.insert(
            key.to_string(),
            PeerHandle {
                from: from.to_string(),
                token,
                control,
                meta,
                remote_creds: None,
                restarts: 0,
            },
        );
        true
    }

    /// Hand one live guest peer its freshly resolved grant: the peer's
    /// bridge replaces its scope before the next frame, and the stored
    /// snapshot moves on so the next recheck compares against it. `false`
    /// when no live guest peer has this key.
    pub fn push_guest_grant(&self, key: &str, grant: Grant, upload: bool) -> bool {
        let Ok(mut map) = self.inner.lock() else {
            return false;
        };
        let Some(handle) = map.get_mut(key) else {
            return false;
        };
        let Some(meta) = handle.meta.as_mut() else {
            return false;
        };
        let control = Control::Grant {
            grant: grant.clone(),
            upload,
        };
        if handle.control.send(control).is_err() {
            return false;
        }
        meta.grant = grant;
        meta.upload = upload;
        true
    }

    /// The key and grant snapshot of every live guest peer.
    pub fn guest_snapshot(&self) -> Vec<(String, GuestMeta)> {
        self.inner
            .lock()
            .map(|map| {
                map.iter()
                    .filter_map(|(key, handle)| handle.meta.clone().map(|meta| (key.clone(), meta)))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Close every live guest peer of `login` (normalized) with a revoked
    /// mark plus cancel, so the guest hears `error{code:"revoked"}` before
    /// its channel closes — the same farewell [`Self::close_revoked`]
    /// gives owner devices. Returns how many closed. Owner peers (no
    /// meta) are never matched.
    pub fn close_guests_of(&self, login: &str) -> usize {
        let login = super::trust::normalize_login(login);
        let keys: Vec<String> = self
            .inner
            .lock()
            .map(|map| {
                map.iter()
                    .filter(|(_, handle)| {
                        handle.meta.as_ref().is_some_and(|meta| meta.login == login)
                    })
                    .map(|(key, _)| key.clone())
                    .collect()
            })
            .unwrap_or_default();
        let mut closed = 0;
        for key in keys {
            if let (Ok(map), Ok(mut revoked)) = (self.inner.lock(), self.revoked.lock()) {
                if let Some(handle) = map.get(&key) {
                    revoked.insert(key.clone());
                    handle.token.cancel();
                    closed += 1;
                }
            }
        }
        closed
    }

    /// Route one control body to the peer that answers on relay connection
    /// `from`. Test-only: production ICE uses [`Self::route_ice`].
    #[cfg(test)]
    pub fn route(&self, from: &str, control: Control) -> bool {
        let Ok(map) = self.inner.lock() else {
            return false;
        };
        map.values()
            .find(|handle| handle.from == from)
            .is_some_and(|handle| handle.control.send(control).is_ok())
    }

    /// Route one remote `ice` candidate to the peer on `from`, or record its
    /// classified type/family as early-lost when no live peer exists yet.
    ///
    /// Does not buffer unrouted candidates: counting only, no behavior change.
    pub fn route_ice(&self, from: &str, candidate: IceCandidate) -> bool {
        let Ok(map) = self.inner.lock() else {
            return false;
        };
        let arrived_at = Instant::now();
        if let Some(handle) = map.values().find(|handle| handle.from == from) {
            return handle
                .control
                .send(Control::Ice(candidate, arrived_at))
                .is_ok();
        }
        if !candidate.candidate.trim().is_empty() {
            self.record_early_ice(from, &candidate.candidate);
        }
        false
    }

    fn record_early_ice(&self, from: &str, raw: &str) {
        let (typ, family) = classify(raw);
        let Ok(mut early) = self.early_ice.lock() else {
            return;
        };
        if early.len() < MAX_EARLY_ICE_KEYS || early.contains_key(from) {
            early
                .entry(from.to_string())
                .or_default()
                .record_lost(typ, family);
        }
    }

    /// Take and clear any early-ICE counts recorded for `from`.
    pub fn take_early_ice(&self, from: &str) -> EarlyIce {
        self.early_ice
            .lock()
            .ok()
            .and_then(|mut early| early.remove(from))
            .unwrap_or_default()
    }

    /// Close the peer on relay connection `from` now (`bye`).
    pub fn close_from(&self, from: &str) {
        if let Ok(mut map) = self.inner.lock() {
            let device_id = map
                .iter()
                .find(|(_, handle)| handle.from == from)
                .map(|(device_id, _)| device_id.clone());
            if let Some(device_id) = device_id {
                if let Some(handle) = map.remove(&device_id) {
                    handle.token.cancel();
                }
            }
        }
    }

    /// Close one device's peer now (a disconnect or a `bye`).
    pub fn close(&self, device_id: &str) {
        if let Ok(mut map) = self.inner.lock() {
            if let Some(handle) = map.remove(device_id) {
                handle.token.cancel();
            }
        }
    }

    /// Mark one device revoked and cancel its peer now, keeping the entry
    /// until the serve loop's cleanup removes it: the loop takes the mark
    /// and sends `error{code:"revoked"}` before the channel closes. No mark
    /// when the device has no live peer — there is no open channel to hear
    /// it, and nothing must leak into its next connection.
    ///
    /// Callers cancel through here first: the mark lands under the same
    /// locks, so a peer woken by the cancel always finds it. Cancelling the
    /// shared registry token beforehand would let the serve loop take (and
    /// miss) before the mark lands.
    pub fn close_revoked(&self, device_id: &str) {
        if let (Ok(map), Ok(mut revoked)) = (self.inner.lock(), self.revoked.lock()) {
            if let Some(handle) = map.get(device_id) {
                revoked.insert(device_id.to_string());
                handle.token.cancel();
            }
        }
    }

    /// Take one device's revoked mark, if set. The serve loop calls this as
    /// it ends, so only the revoked generation hears the error.
    pub fn take_revoked(&self, device_id: &str) -> bool {
        self.revoked
            .lock()
            .map(|mut revoked| revoked.remove(device_id))
            .unwrap_or(false)
    }

    /// Forget a peer that ended on its own — unless the device already
    /// reconnected and a newer handle took the slot. A revoked mark set
    /// after this peer passed its own check is forgotten with it, so the
    /// next generation of the same device starts unmarked.
    pub fn remove(&self, device_id: &str, token: &Arc<CancellationToken>) {
        if let (Ok(mut map), Ok(mut revoked)) = (self.inner.lock(), self.revoked.lock()) {
            if map
                .get(device_id)
                .is_some_and(|handle| Arc::ptr_eq(&handle.token, token))
            {
                map.remove(device_id);
                revoked.remove(device_id);
            }
        }
    }
}

/// Everything one established peer needs to run.
pub struct PeerSession {
    /// The transport.
    pub peer: Peer,
    /// The device that signed the offer.
    pub device_id: String,
    /// Hub state the bridge answers from.
    pub state: Arc<SessionsState>,
    /// Live peers, so the slot is released when the channel closes.
    pub peers: DevicePeers,
    /// Registry the revoke token came from.
    pub connections: ConnectionRegistry,
    /// Cancelled when the device is revoked.
    pub token: Arc<CancellationToken>,
    /// `ice`/`bye` routed by the relay after the answer.
    pub control: mpsc::UnboundedReceiver<Control>,
    /// Where local ICE candidates go.
    pub signal: SignalTx,
    /// Relay peer id to address the candidates to.
    pub from: String,
    /// What this peer's login may see, resolved when its offer verified.
    pub grant: Grant,
    /// Whether this peer may upload files (the `upload` grant).
    pub can_upload: bool,
    /// Whether this peer is the host owner's own paired device (its login
    /// is the owner's, on the device path): the only peer that may resize.
    pub owner: bool,
    /// Canopy data dir: where the VAPID key for the `push_*` frames lives.
    pub data_dir: std::path::PathBuf,
    /// Largest outbound frame for this peer, from its offer SDP (see
    /// [`peer_frame_cap`]): [`MAX_CHANNEL_FRAME`] for a desktop, less for a
    /// peer that advertised less.
    pub max_frame: usize,
    /// Per-attempt diagnostic counters shared with [`Peer`] and its handler.
    pub stats: Arc<Mutex<AttemptStats>>,
}

/// Receive cap when the offer carries no usable `a=max-message-size`
/// (RFC 8841 §6: absent means 64 KiB).
const DEFAULT_REMOTE_MAX_FRAME: usize = 64 * 1024;

/// How long a revoked peer's farewell frame gets to leave before the
/// connection closes.
const REVOKED_FAREWELL_WAIT: Duration = Duration::from_millis(250);

/// How often the serve loop re-reads the transport's buffered amount. Output
/// dropped while a snapshot drains never produces a frame, so
/// `set_transport_backlog` cannot wait for `on_out_frame` alone:
/// without this tick the gauge would stay high and output would stay dropped.
/// Held output also paces off this gauge, so the tick runs fast enough that
/// a draining link releases promptly even between sends.
const BACKLOG_REFRESH: Duration = Duration::from_millis(50);

/// The largest frame a peer accepts, from its offer SDP: the minimum of
/// every `a=max-message-size` it advertises (a zero advertises no limit and
/// is skipped), or the 64 KiB RFC default when it advertises nothing usable.
/// Never above [`MAX_CHANNEL_FRAME`]: the const stays the ceiling.
///
/// Why the SDP and not the SCTP association's negotiated max: the
/// association reconciles the remote advertisement with this stack's own
/// 64 KiB ceiling, so its minimum would cap a desktop peer that accepts the
/// full const. Our sends are bounded by what the remote receives — its own
/// advertisement — and Chrome advertises the full 256 KiB.
pub(crate) fn peer_frame_cap(offer_sdp: &str) -> usize {
    let mut cap = DEFAULT_REMOTE_MAX_FRAME;
    let mut seen = false;
    for line in offer_sdp.lines() {
        let Some(value) = line.trim().strip_prefix("a=max-message-size:") else {
            continue;
        };
        let Ok(advertised) = value.trim().parse::<usize>() else {
            continue;
        };
        if advertised == 0 {
            continue;
        }
        cap = if seen {
            cap.min(advertised)
        } else {
            advertised
        };
        seen = true;
    }
    MAX_CHANNEL_FRAME.min(cap)
}

/// Largest frame the data channel carries for a peer that negotiated at
/// least this much. Chrome advertises `a=max-message-size:262144` and
/// closes the channel on a bigger message, so one oversized answer used to
/// end the whole peer; a peer that negotiated less gets its own smaller cap
/// instead (see [`PeerSession::max_frame`).
pub(crate) const MAX_CHANNEL_FRAME: usize = 256 * 1024;

/// The frame to send for `frame`: itself when it fits `max_frame`,
/// otherwise an `error` answering the same `req` so the device stops
/// waiting for it.
fn fitting_frame(frame: String, max_frame: usize) -> String {
    if frame.len() <= max_frame {
        return frame;
    }
    let parsed: Option<serde_json::Value> = serde_json::from_str(&frame).ok();
    let field = |key: &str| {
        parsed
            .as_ref()
            .and_then(|value| value.get(key))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let kind = field("t").unwrap_or_else(|| "?".to_string());
    tracing::warn!(
        "remote: dropping a {} byte `{kind}` frame over the {max_frame} byte channel limit",
        frame.len()
    );
    error_frame(
        field("req").as_deref(),
        "frame_too_large",
        &format!("the host's `{kind}` answer is too large for the data channel"),
    )
}

/// Serve-watchdog timing: production runs minutes; reconnect tests pass seconds.
#[derive(Debug, Clone, Copy)]
pub struct WatchdogConfig {
    /// How often the serve loop re-checks transport liveness.
    pub tick: Duration,
    /// How long `Disconnected` may last before the peer ends.
    pub disconnect_grace: Duration,
    /// How long a peer that never opened its channel may live.
    pub open_grace: Duration,
}

impl WatchdogConfig {
    /// The production timing: a 5 s check with 60 s graces.
    const fn production() -> Self {
        Self {
            tick: Duration::from_secs(5),
            disconnect_grace: Duration::from_secs(60),
            open_grace: Duration::from_secs(60),
        }
    }
}

/// Serve one established peer: relay its ICE, bridge its data channel, and
/// stop as soon as the channel closes or the device is revoked.
pub fn spawn(session: PeerSession) {
    spawn_with_config(session, WatchdogConfig::production());
}

fn spawn_with_config(mut session: PeerSession, config: WatchdogConfig) {
    tokio::spawn(async move {
        serve(&mut session, config).await;
    });
}

/// Test hook: serve one peer with shortened watchdog timing, so the
/// reconnect tests watch eviction in seconds instead of a minute.
#[cfg(test)]
pub fn spawn_with_watchdog(session: PeerSession, config: WatchdogConfig) {
    spawn_with_config(session, config);
}

pub(crate) async fn serve(session: &mut PeerSession, config: WatchdogConfig) {
    let (out_tx, mut out_rx) = outbound::channel();
    let mut bridge = RemoteBridge::with_grant(
        session.state.clone(),
        session.grant.clone(),
        session.can_upload,
    );
    bridge.set_owner(session.owner);
    bridge.set_peers(session.peers.clone());
    bridge.set_connections(session.connections.clone());
    bridge.set_push_context(&session.device_id, &session.data_dir);
    let mut events = session.state.hub.subscribe_events();
    // Like the local socket, the first frame the device sees is `hello`; any
    // hub event produced before the channel exists is dropped (the device
    // resynchronises with `list`), never reordered around the greeting.
    let mut greeted = false;
    let started = Instant::now();
    let mut disconnected_since: Option<Instant> = None;
    let mut watchdog = tokio::time::interval(config.tick);
    let mut backlog_refresh = tokio::time::interval(BACKLOG_REFRESH);
    backlog_refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Every arm resolves to why the peer ends, if it does; one break point
    // below keeps the loop readable as arms are added.
    let ended = loop {
        let reason: Option<&'static str> = tokio::select! {
            _ = session.token.cancelled() => Some("revoked or closed by the device"),
            message = session.control.recv() => {
                on_control(session, message, &mut bridge, &out_tx).await.err()
            }
            frame = out_rx.recv() => on_out_frame(session, &out_tx, frame, greeted).await.err(),
            event = session.peer.next() => {
                on_peer_event(session, event, &mut greeted, &mut bridge, &out_tx)
                    .await
                    .err()
            }
            hub_event = events.recv() => {
                on_hub_event(&mut bridge, &out_tx, greeted, hub_event).err()
            }
            _ = watchdog.tick() => {
                watchdog_check(
                    session.peer.link_state(),
                    &mut disconnected_since,
                    greeted,
                    started,
                    config,
                )
            }
            _ = backlog_refresh.tick() => {
                on_backlog_tick(session, &mut bridge, &out_tx, greeted).await;
                None
            }
        };
        if let Some(ended) = reason {
            break ended;
        }
    };
    log_peer_end(session, greeted, ended).await;
    send_revoked_farewell(session).await;
    bridge.abort();
    session.peer.close().await;
    session.peers.remove(&session.device_id, &session.token);
    session
        .connections
        .release(&session.device_id, &session.token);
}

async fn on_backlog_tick(
    session: &PeerSession,
    bridge: &mut RemoteBridge,
    out_tx: &OutTx,
    greeted: bool,
) {
    if !greeted {
        return;
    }
    out_tx.set_transport_backlog(session.peer.buffered_amount().await);
    // Idle tunnel forwards close on their 15-minute clock even when no tunnel
    // frame arrives: this tick runs every 50 ms on a live peer, quiet or not.
    bridge.reap_idle_tunnel(out_tx);
}

async fn log_peer_end(session: &PeerSession, greeted: bool, ended: &'static str) {
    if greeted {
        tracing::info!("remote: device {} disconnected: {ended}", session.device_id);
        return;
    }
    let line = session.peer.finish_attempt(ended).await;
    tracing::info!("{line}");
}

/// One watchdog pass over the transport: `Some` reason ends the peer so its
/// slot frees through the existing `remove`, `None` keeps serving. A failed
/// or closed link ends now; a disconnected one gets its grace, then ends;
/// a peer whose channel never opened gets its own grace, then ends. Pure
/// over the reported link state so the reconnect tests pin every arm; the
/// integration zombies only ever hold `Up` links.
pub(crate) fn watchdog_check(
    link: LinkState,
    disconnected_since: &mut Option<Instant>,
    greeted: bool,
    started: Instant,
    config: WatchdogConfig,
) -> Option<&'static str> {
    match link {
        LinkState::Down => Some("the transport failed or closed"),
        LinkState::Disconnected => {
            let since = disconnected_since.get_or_insert_with(Instant::now);
            if since.elapsed() > config.disconnect_grace {
                Some("the transport stayed disconnected past its grace")
            } else {
                None
            }
        }
        LinkState::Up => {
            *disconnected_since = None;
            if !greeted && started.elapsed() > config.open_grace {
                Some("the channel never opened past its grace")
            } else {
                None
            }
        }
    }
}

/// Handle one relay-routed control message; `Err` carries why the peer ends.
async fn on_control(
    session: &mut PeerSession,
    message: Option<Control>,
    bridge: &mut RemoteBridge,
    out: &OutTx,
) -> Result<(), &'static str> {
    match message {
        Some(Control::Ice(candidate, arrived_at)) => {
            let _ = session
                .peer
                .add_remote_candidate(&candidate, arrived_at)
                .await;
            Ok(())
        }
        Some(Control::Grant { grant, upload }) => {
            bridge.replace_grant(grant, upload, out);
            Ok(())
        }
        Some(Control::Restart(request)) => {
            let (mid, mline) = signaling::offer_data_section(&request.sdp);
            if let Ok(mut guard) = session.stats.lock() {
                guard.ice_mid = mid;
                guard.ice_mline = mline;
            }
            super::connection_restart::spawn_restart_answer(
                session.peer.live_handle(),
                session.from.clone(),
                request,
            );
            Ok(())
        }
        None => Err("replaced by a newer connection"),
    }
}

/// Forward one queued outbound frame; `Err` carries why the peer ends.
async fn on_out_frame(
    session: &PeerSession,
    out: &OutTx,
    frame: Option<String>,
    greeted: bool,
) -> Result<(), &'static str> {
    let Some(frame) = frame else {
        return Ok(());
    };
    if !greeted {
        return Ok(());
    }
    let sent = session
        .peer
        .send_text(&fitting_frame(frame, session.max_frame))
        .await;
    // Count what the transport still buffers toward the connection's budget.
    out.set_transport_backlog(session.peer.buffered_amount().await);
    sent.map_err(|_| "the data channel refused a write")
}

/// Handle one hub receive; `Err` carries why the peer ends.
fn on_hub_event(
    bridge: &mut RemoteBridge,
    out_tx: &OutTx,
    greeted: bool,
    hub_event: Result<HubEvent, tokio::sync::broadcast::error::RecvError>,
) -> Result<(), &'static str> {
    match hub_event {
        Ok(event) => {
            forward_hub_event(bridge, out_tx, greeted, event);
            Ok(())
        }
        Err(tokio::sync::broadcast::error::RecvError::Closed) => Err("the hub stopped"),
        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => Ok(()),
    }
}

/// Forward one hub event once `hello` is queued; pre-greeting shelf events
/// still feed the hidden set, so a terminal file hides its later removal.
fn forward_hub_event(bridge: &mut RemoteBridge, out_tx: &OutTx, greeted: bool, event: HubEvent) {
    if greeted {
        bridge.handle_event(event, out_tx);
    } else {
        bridge.note_hidden(&event);
    }
}

/// A revoke lands as a cancelled token; the device hears why before the
/// channel closes, so its app can say the device was removed.
async fn send_revoked_farewell(session: &PeerSession) {
    if session.peers.take_revoked(&session.device_id) {
        let _ = session
            .peer
            .send_text(&error_frame(None, ERR_REVOKED, "this device was revoked"))
            .await;
        // The farewell gets a moment to leave: shutting the connection down
        // in the same instant drops it from the SCTP queue on some stacks.
        tokio::time::sleep(REVOKED_FAREWELL_WAIT).await;
    }
}

/// Handle one transport event; `Err` carries why the peer ends.
async fn on_peer_event(
    session: &PeerSession,
    event: Option<PeerEvent>,
    greeted: &mut bool,
    bridge: &mut RemoteBridge,
    out_tx: &OutTx,
) -> Result<(), &'static str> {
    match event {
        Some(PeerEvent::Open) => {
            if !*greeted {
                *greeted = true;
                let _ = out_tx.send(hello_frame(
                    session.state.hub.host_label(),
                    &installed_harnesses(),
                    session.owner,
                ));
            }
        }
        Some(PeerEvent::LocalCandidate(candidate)) => {
            let (typ, _) = super::peer_attempt::classify(&candidate);
            let (mid, mline) = session.stats.lock().map_or(("0".to_string(), 0), |guard| {
                (guard.ice_mid.clone(), guard.ice_mline)
            });
            let body = signaling::ice_body(&IceCandidate::with_section(candidate, mid, mline));
            let sent = session.signal.send((session.from.clone(), body)).is_ok();
            if let Ok(mut guard) = session.stats.lock() {
                if sent {
                    guard.local_sent += 1;
                    guard.record_trickled(typ);
                } else {
                    guard.local_dropped += 1;
                }
            }
        }
        Some(PeerEvent::Channel(bytes)) => {
            if let Ok(text) = String::from_utf8(bytes) {
                bridge.handle_text(&text, out_tx).await;
            }
        }
        Some(PeerEvent::Closed) | None => return Err("the channel or the connection closed"),
    }
    Ok(())
}

#[cfg(test)]
#[path = "connection_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "connection_trickle_tests.rs"]
mod trickle_tests;
