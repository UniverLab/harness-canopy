//! The remote bridge's shelf reads and its schedule frames, each behind the
//! peer's grant. Split from `bridge.rs` for the file-size gate.

use std::time::Duration;

use crate::sessions::catalog::handle_schedule_frame;
use crate::sessions::outbound::{BACKLOG_HOLD, SHELF_BUDGET};
use crate::sessions::protocol::{
    error_frame, file_frame, shelf_added_frame, shelf_added_value_frame, shelf_frame,
    shelf_frame_values, shelf_missing_frame, ClientFrame, ShelfItem, ERR_BUSY, ERR_DAMAGED,
    ERR_FORBIDDEN, ERR_INTERNAL, ERR_NOT_FOUND,
};
use crate::sessions::shelf::review::ShelfReadError;
use crate::sessions::shelf_path::{list_values, with_path};
use crate::sessions::ws::OutTx;

use super::{send, RemoteBridge, CHUNK_BYTES};

/// Longest a shelf download may wait for outbound budget or transport drain
/// without clearing before it aborts and releases its transfer permit.
pub const SHELF_SEND_STALL_TIMEOUT: Duration = Duration::from_secs(30);

impl RemoteBridge {
    /// `prompt_schedule`, `scheduled_list`, `scheduled_cancel`: a scoped guest
    /// reaches only the sessions in its grant, listing included.
    pub(super) fn handle_schedule(&self, frame: ClientFrame, out: &OutTx) {
        let (ClientFrame::PromptSchedule { req, id, .. }
        | ClientFrame::ScheduledList { req, id }
        | ClientFrame::ScheduledCancel { req, id, .. }) = &frame
        else {
            return;
        };
        if !self.scope.granted(&self.state.hub, Some(req), id, out) {
            return;
        }
        // A scheduled prompt is a future write into the session, and a
        // cancel changes which writes happen: both need write. Listing only
        // reads.
        let mutates = matches!(
            frame,
            ClientFrame::PromptSchedule { .. } | ClientFrame::ScheduledCancel { .. }
        );
        if mutates && !self.scope.writable(&self.state.hub, Some(req), id, out) {
            return;
        }
        handle_schedule_frame(&self.state, out, frame);
    }

    pub(super) fn handle_shelf_list(&self, req: String, id: Option<String>, out: &OutTx) {
        if id.as_deref().is_some_and(|id| self.terminal(id)) {
            send(out, shelf_frame(&req, id.as_deref(), &[]));
            return;
        }
        // An ungranted session's shelf, or the host shelf for a peer whose
        // grant is narrower than every session, lists empty.
        if self.scope.hidden_file(&self.state.hub, id.as_deref()) {
            send(out, shelf_frame(&req, id.as_deref(), &[]));
            return;
        }
        let shelf = self.state.shelf.clone();
        let out = out.clone();
        let echo = id.clone();
        let owner = self.scope.is_owner();
        // No per-item filter here: `shelf.list(id)` lists exactly one shelf,
        // and that shelf was allowed or emptied above. Only the owner's
        // items carry a host `path`.
        tokio::spawn(async move {
            let listed =
                tokio::task::spawn_blocking(move || list_values(&shelf, id.as_deref(), owner))
                    .await;
            match listed {
                Ok(items) => send(&out, shelf_frame_values(&req, echo.as_deref(), &items)),
                Err(_) => send(
                    &out,
                    error_frame(Some(&req), ERR_INTERNAL, "shelf list failed"),
                ),
            }
        });
    }

    pub(super) fn handle_shelf_get(
        &mut self,
        req: String,
        file_id: String,
        from_part: Option<u32>,
        out: &OutTx,
    ) {
        let Some(row) = self.state.shelf.get(&file_id) else {
            let _ = out.send(shelf_missing_frame(&req, &file_id));
            return;
        };
        if self
            .scope
            .hidden_file(&self.state.hub, row.session_id.as_deref())
        {
            let _ = out.send(shelf_missing_frame(&req, &file_id));
            return;
        }
        if self.hidden_terminal_file(row.session_id.as_deref()) {
            let _ = out.send(error_frame(
                Some(&req),
                ERR_FORBIDDEN,
                "terminal sessions are not shared with remote devices",
            ));
            return;
        }
        let Ok(permit) = self.transfers.clone().try_acquire_owned() else {
            let _ = out.send(error_frame(
                Some(&req),
                ERR_BUSY,
                "too many downloads in flight",
            ));
            return;
        };
        let shelf = self.state.shelf.clone();
        let out = out.clone();
        let task = tokio::spawn(async move {
            let _permit = permit;
            let read = tokio::task::spawn_blocking({
                let file_id = file_id.clone();
                move || shelf.read_file_checked(&file_id)
            })
            .await;
            let bytes = match read {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(error)) => {
                    send_shelf_read_error(&out, &req, &file_id, error);
                    return;
                }
                Err(_) => {
                    send(
                        &out,
                        error_frame(Some(&req), ERR_INTERNAL, "shelf read failed"),
                    );
                    return;
                }
            };
            if bytes.is_empty() {
                send(&out, file_frame(&req, &file_id, 0, &[], true));
                return;
            }
            let total = bytes.len().div_ceil(CHUNK_BYTES);
            let start = crate::sessions::ws::resume_start(bytes.len(), CHUNK_BYTES, from_part);
            for (offset, chunk) in bytes.chunks(CHUNK_BYTES).skip(start).enumerate() {
                let part = start + offset;
                let last = part + 1 == total;
                // Terminal output never waits, so it always jumps ahead of
                // the parts still to come: park here instead of queueing the
                // whole file first (see `wait_for_shelf_send`).
                if !wait_for_shelf_send(&out).await {
                    send(
                        &out,
                        error_frame(Some(&req), ERR_INTERNAL, "shelf download stalled"),
                    );
                    return;
                }
                if out
                    .send(file_frame(&req, &file_id, part as u32, chunk, last))
                    .is_err()
                {
                    return;
                }
            }
        });
        self.shelf_tasks.retain(|task| !task.is_finished());
        self.shelf_tasks.push(task);
    }
}

/// Send the error frame one checked shelf read failed with: a missing file
/// reads `not_found`, a size gap reads `damaged`, a failed read is internal.
fn send_shelf_read_error(out: &OutTx, req: &str, file_id: &str, error: ShelfReadError) {
    match error {
        ShelfReadError::Missing => send(
            out,
            error_frame(
                Some(req),
                ERR_NOT_FOUND,
                &format!("no shelf file '{file_id}'"),
            ),
        ),
        ShelfReadError::Damaged { expected, actual } => send(
            out,
            error_frame(
                Some(req),
                ERR_DAMAGED,
                &format!(
                    "shelf file '{file_id}' is damaged: expected {expected} bytes, found {actual}"
                ),
            ),
        ),
        ShelfReadError::Io(message) => send(
            out,
            error_frame(
                Some(req),
                ERR_INTERNAL,
                &format!("shelf read failed: {message}"),
            ),
        ),
    }
}

/// Park a shelf transfer while the queued bytes are over budget, or while the
/// transport itself still holds more than an echo may wait behind: feeding a
/// slow link would hold the terminal for the whole transfer. A drain wakes
/// the park; the short sleep re-checks after a missed wake, so a quiet link
/// never strands the transfer. Returns `true` when ready to send (or when the
/// connection is closed, leaving the caller's send to report it), and `false`
/// if the wait stayed stalled past [`SHELF_SEND_STALL_TIMEOUT`].
async fn wait_for_shelf_send(out: &OutTx) -> bool {
    let deadline = tokio::time::Instant::now() + SHELF_SEND_STALL_TIMEOUT;
    while out.pending() >= SHELF_BUDGET || out.transport_backlog() > BACKLOG_HOLD {
        if out.is_closed() {
            return true;
        }
        let step = async {
            out.wait_for_budget(SHELF_BUDGET).await;
            // Register before re-checking the transport gauge so no falling-gauge
            // wake is missed between the check and the select.
            let drained = out.drain_notified();
            tokio::pin!(drained);
            drained.as_mut().enable();
            if out.pending() < SHELF_BUDGET && out.transport_backlog() > BACKLOG_HOLD {
                // Under the queue budget but transport-bound: the budget wait
                // above returned at once, so wait out the drain here.
                tokio::select! {
                    () = &mut drained => {}
                    () = tokio::time::sleep(Duration::from_millis(50)) => {}
                }
            }
        };
        if tokio::time::timeout_at(deadline, step).await.is_err() {
            return false;
        }
    }
    true
}

impl RemoteBridge {
    /// `shelf_added` for one arriving item. The owner's devices get the host
    /// `path` on it; a guest's frame never carries one, nor any of the
    /// owner's review state.
    pub(super) fn send_shelf_added(&self, item: &ShelfItem, out: &OutTx) {
        if self.scope.is_owner() {
            let value = with_path(&self.state.shelf, item);
            send(out, shelf_added_value_frame(&value));
        } else {
            send(out, shelf_added_frame(&item.clone().stripped_for_guest()));
        }
    }
}

#[cfg(test)]
#[path = "bridge_shelf_path_tests.rs"]
mod shelf_path_tests;

#[cfg(test)]
#[path = "bridge_read_tests.rs"]
mod read_tests;
