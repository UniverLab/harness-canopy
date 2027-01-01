//! Shelf `list` / `get` / `delete` handlers for the sessions WebSocket.
//! Split from `ws.rs` for the file-size gate.

use std::sync::Arc;

use super::{OutTx, SessionsState};
use crate::sessions::protocol::{
    error_frame, file_frame, ok_frame, shelf_comments_answer_frame, shelf_frame, ERR_BAD_REQUEST,
    ERR_INTERNAL, ERR_NOT_FOUND,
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

/// Dispatch one shelf frame (`list`, `get`, `delete`, or review action).
pub(crate) fn handle_shelf_frame(
    state: &Arc<SessionsState>,
    out_tx: &OutTx,
    frame: crate::sessions::protocol::ClientFrame,
) {
    use crate::sessions::protocol::ClientFrame;
    match frame {
        ClientFrame::ShelfList { req, id } => handle_shelf_list(state, out_tx, req, id),
        ClientFrame::ShelfGet {
            req,
            file_id,
            from_part,
        } => handle_shelf_get(state, out_tx, req, file_id, from_part),
        ClientFrame::ShelfDelete { req, file_id } => {
            handle_shelf_delete(state, out_tx, req, file_id);
        }
        ClientFrame::ShelfSeen { req, file_id } => handle_shelf_seen(state, out_tx, req, file_id),
        ClientFrame::ShelfComment {
            req,
            file_id,
            body,
            media_sec,
        } => handle_shelf_comment(state, out_tx, req, file_id, &body, media_sec),
        ClientFrame::ShelfComments { req, file_id } => {
            handle_shelf_comments(state, out_tx, req, file_id);
        }
        ClientFrame::ShelfDecide {
            req,
            file_id,
            decision,
        } => handle_shelf_decide(state, out_tx, req, file_id, decision),
        _ => {}
    }
}

/// `shelf_seen`: mark one shelf file seen by the owner.
pub(crate) fn handle_shelf_seen(
    state: &Arc<SessionsState>,
    out_tx: &OutTx,
    req: String,
    file_id: String,
) {
    let shelf = state.shelf.clone();
    let out_tx = out_tx.clone();
    let id_for_error = file_id.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || shelf.mark_seen(&file_id)).await;
        match res {
            Ok(Ok(true)) => {
                let _ = out_tx.send(ok_frame(&req));
            }
            Ok(Ok(false)) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_NOT_FOUND,
                    &format!("no shelf file '{id_for_error}'"),
                ));
            }
            _ => {
                let _ = out_tx.send(error_frame(Some(&req), ERR_INTERNAL, "shelf seen failed"));
            }
        }
    });
}

/// `shelf_comment`: append an owner comment and answer with the file's
/// full comment list oldest first.
pub(crate) fn handle_shelf_comment(
    state: &Arc<SessionsState>,
    out_tx: &OutTx,
    req: String,
    file_id: String,
    body: &str,
    media_sec: Option<i64>,
) {
    let trimmed = body.trim().to_string();
    if trimmed.is_empty() {
        let _ = out_tx.send(error_frame(
            Some(&req),
            ERR_BAD_REQUEST,
            "shelf_comment: body cannot be empty",
        ));
        return;
    }
    let shelf = state.shelf.clone();
    let out_tx = out_tx.clone();
    let id_for_reply = file_id.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || {
            let Some(_) = shelf.add_comment(&file_id, &trimmed, media_sec)? else {
                return Ok::<_, anyhow::Error>(None);
            };
            Ok(Some(shelf.list_comments(&file_id)?))
        })
        .await;
        match res {
            Ok(Ok(Some(comments))) => {
                let _ = out_tx.send(shelf_comments_answer_frame(&req, &id_for_reply, &comments));
            }
            Ok(Ok(None)) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_NOT_FOUND,
                    &format!("no shelf file '{id_for_reply}'"),
                ));
            }
            _ => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_INTERNAL,
                    "shelf comment failed",
                ));
            }
        }
    });
}

/// `shelf_comments`: list one shelf file's comments oldest first.
pub(crate) fn handle_shelf_comments(
    state: &Arc<SessionsState>,
    out_tx: &OutTx,
    req: String,
    file_id: String,
) {
    let shelf = state.shelf.clone();
    let out_tx = out_tx.clone();
    let id_for_reply = file_id.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || shelf.list_comments(&file_id)).await;
        match res {
            Ok(Ok(comments)) => {
                let _ = out_tx.send(shelf_comments_answer_frame(&req, &id_for_reply, &comments));
            }
            _ => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_INTERNAL,
                    "shelf comments failed",
                ));
            }
        }
    });
}

/// `shelf_decide`: set (`"approved"`/`"changes"`) or clear (`None`) a file's
/// review decision.
pub(crate) fn handle_shelf_decide(
    state: &Arc<SessionsState>,
    out_tx: &OutTx,
    req: String,
    file_id: String,
    decision: Option<String>,
) {
    if let Some(d) = decision.as_deref() {
        if d != "approved" && d != "changes" {
            let _ = out_tx.send(error_frame(
                Some(&req),
                ERR_BAD_REQUEST,
                "shelf_decide: decision must be 'approved', 'changes', or null",
            ));
            return;
        }
    }
    let shelf = state.shelf.clone();
    let out_tx = out_tx.clone();
    let id_for_error = file_id.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || {
            shelf.set_clear_decision(&file_id, decision.as_deref())
        })
        .await;
        match res {
            Ok(Ok(true)) => {
                let _ = out_tx.send(ok_frame(&req));
            }
            Ok(Ok(false)) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_NOT_FOUND,
                    &format!("no shelf file '{id_for_error}'"),
                ));
            }
            _ => {
                let _ = out_tx.send(error_frame(Some(&req), ERR_INTERNAL, "shelf decide failed"));
            }
        }
    });
}
