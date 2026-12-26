//! Shelf `list` / `get` / `delete` handlers for the sessions WebSocket.
//! Split from `ws.rs` for the file-size gate.

use std::sync::Arc;

use super::{OutTx, SessionsState};
use crate::sessions::protocol::{
    error_frame, file_frame, ok_frame, shelf_frame, ERR_INTERNAL, ERR_NOT_FOUND,
};
use crate::sessions::shelf::READ_CHUNK_BYTES;

/// `shelf_list`: one shelf's items (host shelf when `id` is absent), newest
/// first. The query runs off the executor like every other blocking hub call.
pub(crate) fn handle_shelf_list(
    state: &Arc<SessionsState>,
    out_tx: &OutTx,
    req: String,
    id: Option<String>,
) {
    let shelf = state.shelf.clone();
    let out_tx = out_tx.clone();
    let echo = id.clone();
    tokio::spawn(async move {
        let listed = tokio::task::spawn_blocking(move || shelf.list(id.as_deref())).await;
        match listed {
            Ok(items) => {
                let _ = out_tx.send(shelf_frame(&req, echo.as_deref(), &items));
            }
            Err(_) => {
                let _ = out_tx.send(error_frame(Some(&req), ERR_INTERNAL, "shelf list failed"));
            }
        }
    });
}

/// `shelf_get`: stream one file back as `file` parts of at most 12 KiB raw,
/// starting at `from_part` when it names a real part. The id is matched
/// against rows first, so nothing outside the shelf directory is ever read
/// (FR: `shelf_get` takes a `file_id`, plus the optional `from_part`).
pub(crate) fn handle_shelf_get(
    state: &Arc<SessionsState>,
    out_tx: &OutTx,
    req: String,
    file_id: String,
    from_part: Option<u32>,
) {
    let shelf = state.shelf.clone();
    let out_tx = out_tx.clone();
    tokio::spawn(async move {
        let read = tokio::task::spawn_blocking({
            let file_id = file_id.clone();
            move || shelf.read_file(&file_id)
        })
        .await;
        match read {
            Ok(Some(bytes)) => {
                if bytes.is_empty() {
                    let _ = out_tx.send(file_frame(&req, &file_id, 0, &[], true));
                    return;
                }
                let total = bytes.len().div_ceil(READ_CHUNK_BYTES);
                let start = resume_start(bytes.len(), READ_CHUNK_BYTES, from_part);
                for (offset, chunk) in bytes.chunks(READ_CHUNK_BYTES).skip(start).enumerate() {
                    let part = start + offset;
                    let last = part + 1 == total;
                    let _ = out_tx.send(file_frame(&req, &file_id, part as u32, chunk, last));
                }
            }
            Ok(None) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_NOT_FOUND,
                    &format!("no shelf file '{file_id}'"),
                ));
            }
            Err(_) => {
                let _ = out_tx.send(error_frame(Some(&req), ERR_INTERNAL, "shelf read failed"));
            }
        }
    });
}

/// First part to send: `from_part` when it names a real part, else 0.
/// An empty file never reaches here (it answers one empty part 0).
pub(crate) fn resume_start(len: usize, chunk_bytes: usize, from_part: Option<u32>) -> usize {
    let total = len.div_ceil(chunk_bytes);
    from_part
        .filter(|part| (*part as usize) < total)
        .map_or(0, |part| part as usize)
}

/// `shelf_delete`: remove one file; the store broadcasts `shelf_removed` to
/// every connection (including the requester) when it did.
pub(crate) fn handle_shelf_delete(
    state: &Arc<SessionsState>,
    out_tx: &OutTx,
    req: String,
    file_id: String,
) {
    let shelf = state.shelf.clone();
    let out_tx = out_tx.clone();
    let id_for_error = file_id.clone();
    tokio::spawn(async move {
        let deleted = tokio::task::spawn_blocking(move || shelf.delete(&file_id)).await;
        match deleted {
            Ok(true) => {
                let _ = out_tx.send(ok_frame(&req));
            }
            Ok(false) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_NOT_FOUND,
                    &format!("no shelf file '{id_for_error}'"),
                ));
            }
            Err(_) => {
                let _ = out_tx.send(error_frame(Some(&req), ERR_INTERNAL, "shelf delete failed"));
            }
        }
    });
}
