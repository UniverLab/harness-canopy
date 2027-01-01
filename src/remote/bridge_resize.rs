//! The remote bridge's `resize` arm: only the host owner's own paired
//! device may size a session's PTY.
//!
//! A guest — any grant, full or narrow — answers `forbidden` for a session
//! it can see and `not_found` for one outside its grant (the scope's usual
//! rule, so a refusal never confirms an ungranted session exists). The
//! owner's sizes are clamped to [`COLS`] x [`ROWS`] and applied through
//! [`SessionHub::resize_session`], so every other attached client, the
//! local TUI included, hears `resized`. Resizes of one session closer than
//! [`MIN_GAP`] apart are coalesced: the latest one is applied when the gap
//! has passed.

use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::sessions::protocol::{error_frame, ERR_FORBIDDEN, ERR_NOT_FOUND};
use crate::sessions::ws::{no_such_session, OutTx};
use crate::sessions::{HubEvent, SessionHub};

use super::RemoteBridge;

/// Columns a remote owner device may set.
pub(crate) const COLS: RangeInclusive<u16> = 20..=500;
/// Rows a remote owner device may set.
pub(crate) const ROWS: RangeInclusive<u16> = 5..=200;
/// Minimum gap between two applied resizes of one session from one device.
pub(crate) const MIN_GAP: Duration = Duration::from_millis(100);

/// One session's resize throttle for this device.
#[derive(Debug, Default)]
pub(crate) struct ResizeGate {
    /// When the last resize was applied.
    last: Option<Instant>,
    /// The newest size waiting for the gap to pass.
    pending: Option<(u16, u16)>,
    /// Whether a deferred apply is already scheduled.
    scheduled: bool,
}

/// Clamp a requested size into [`COLS`] x [`ROWS`].
pub(crate) fn clamp_size(cols: u16, rows: u16) -> (u16, u16) {
    (
        cols.clamp(*COLS.start(), *COLS.end()),
        rows.clamp(*ROWS.start(), *ROWS.end()),
    )
}

/// Apply `(cols, rows)` to session `id` for this device if it is still
/// live. Guests never reach here: `handle_resize` refuses them first.
fn apply(hub: &SessionHub, device_key: &str, id: &str, cols: u16, rows: u16) {
    if let Some(session) = hub.get(id) {
        hub.resize_session(&session, device_key, false, cols, rows);
    }
}

impl RemoteBridge {
    /// The label of the paired device this peer is, shown to the local TUI
    /// while this device holds a session's size, and recorded as the origin
    /// of the shelf reviews it writes. `None` when unknown or blank.
    pub(super) fn device_label(&self) -> Option<String> {
        let device_id = self.push.as_ref()?.device_id.as_str();
        let device = self.state.hub.db().get_remote_device(device_id).ok()??;
        let label = device.label.trim();
        (!label.is_empty()).then(|| label.to_string())
    }

    /// `resize{id,cols,rows}`: the owner device sizes the PTY; anyone else is
    /// refused. No answer frame on success — `resized` is the confirmation.
    pub(crate) fn handle_resize(&mut self, id: &str, cols: u16, rows: u16, out: &OutTx) {
        if !self.scope.granted(&self.state.hub, None, id, out) {
            return;
        }
        if !self.scope.is_owner() {
            let _ = out.send(error_frame(
                None,
                ERR_FORBIDDEN,
                &format!("resize is only available to the host owner's devices ('{id}')"),
            ));
            return;
        }
        let Some(session) = self.state.hub.get(id) else {
            let _ = out.send(error_frame(None, ERR_NOT_FOUND, &no_such_session(id)));
            return;
        };
        if let Some(label) = self.device_label() {
            self.state
                .hub
                .label_remote_device(&session, &self.resize_key, &label);
        }
        let (cols, rows) = clamp_size(cols, rows);
        let gate = Arc::clone(self.resize_gates.entry(id.to_string()).or_default());
        let Ok(mut state) = gate.lock() else {
            return;
        };
        let now = Instant::now();
        let due = state
            .last
            .map(|last| last + MIN_GAP)
            .filter(|due| *due > now);
        let Some(due) = due else {
            state.last = Some(now);
            state.pending = None;
            drop(state);
            let device_key = self.resize_key.clone();
            apply(&self.state.hub, &device_key, id, cols, rows);
            return;
        };
        state.pending = Some((cols, rows));
        if state.scheduled {
            return;
        }
        state.scheduled = true;
        drop(state);
        let hub = self.state.hub.clone();
        let id = id.to_string();
        let device_key = self.resize_key.clone();
        let gate = Arc::clone(&gate);
        let task = tokio::spawn(async move {
            tokio::time::sleep_until(due.into()).await;
            let size = {
                let Ok(mut state) = gate.lock() else {
                    return;
                };
                state.scheduled = false;
                state.last = Some(Instant::now());
                state.pending.take()
            };
            if let Some((cols, rows)) = size {
                apply(&hub, &device_key, &id, cols, rows);
            }
        });
        self.resize_tasks.retain(|task| !task.is_finished());
        self.resize_tasks.push(task);
    }

    /// `resize_release{id}`: this owner device stops sizing the session, so
    /// every attached client hears `size_released` and re-asserts its own
    /// size. Owner-only under the same scope rules as `resize`: a guest is
    /// refused (`forbidden` inside its grant, `not_found` outside it), and
    /// an unknown session is `not_found`. No answer frame on success.
    pub(crate) fn handle_resize_release(&mut self, id: &str, out: &OutTx) {
        if !self.scope.granted(&self.state.hub, None, id, out) {
            return;
        }
        if !self.scope.is_owner() {
            let _ = out.send(error_frame(
                None,
                ERR_FORBIDDEN,
                &format!("resize_release is only available to the host owner's devices ('{id}')"),
            ));
            return;
        }
        if self.state.hub.get(id).is_none() {
            let _ = out.send(error_frame(None, ERR_NOT_FOUND, &no_such_session(id)));
            return;
        }
        self.resize_gates.remove(id);
        // This device lets go: the session keeps its last size until a
        // local attach or input takes it back; the attached TUIs are told
        // by the size_released event below.
        self.state.hub.release_remote(id, &self.resize_key);
        self.state
            .hub
            .emit(HubEvent::SizeReleased { id: id.to_string() });
    }
}

/// Shared per-session gates, keyed by session id.
pub(crate) type ResizeGates = std::collections::HashMap<String, Arc<Mutex<ResizeGate>>>;
