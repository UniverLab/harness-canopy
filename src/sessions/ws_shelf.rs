//! Shelf `list` / `get` / `delete` handlers for the sessions WebSocket.
//! Split from `ws.rs` for the file-size gate.

use std::sync::Arc;

use super::{OutTx, SessionsState};
use crate::sessions::protocol::{
    error_frame, file_frame, ok_frame, shelf_comments_answer_frame, shelf_frame, ERR_BAD_REQUEST,
    ERR_DAMAGED, ERR_INTERNAL, ERR_NOT_FOUND,
};
use crate::sessions::shelf::review::ShelfReadError;
use crate::sessions::shelf::READ_CHUNK_BYTES;
use crate::sessions::shelf_feedback::{self, ReviewEvent};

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
            move || shelf.read_file_checked(&file_id)
        })
        .await;
        match read {
            Ok(Ok(bytes)) => {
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
            Ok(Err(ShelfReadError::Missing)) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_NOT_FOUND,
                    &format!("no shelf file '{file_id}'"),
                ));
            }
            Ok(Err(ShelfReadError::Damaged { expected, actual })) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_DAMAGED,
                    &format!(
                        "shelf file '{file_id}' is damaged: expected {expected} bytes, found {actual}"
                    ),
                ));
            }
            Ok(Err(ShelfReadError::Io(message))) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_INTERNAL,
                    &format!("shelf read failed: {message}"),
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
        ClientFrame::ShelfCommentDelete {
            req,
            file_id,
            comment_id,
        } => handle_shelf_comment_delete(state, out_tx, req, file_id, comment_id),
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

/// The origin recorded on reviews written in the hub.
const HUB_ORIGIN: &str = "hub";

/// The refreshed review broadcast plus the pending-message record for one
/// owner review change. Runs after a successful mutation, off the async
/// runtime like every other blocking hub call. Seen marks broadcast but
/// never start a message.
fn after_review_change(state: &Arc<SessionsState>, file_id: &str, event: Option<ReviewEvent>) {
    let state = Arc::clone(state);
    let file_id = file_id.to_string();
    tokio::task::spawn_blocking(move || {
        state.shelf.emit_review(&file_id);
        if let Some(event) = event {
            let session_id = state.shelf.get(&file_id).and_then(|row| row.session_id);
            shelf_feedback::record_review_change(
                state.hub.db(),
                &state.canopy_dir,
                session_id.as_deref(),
                event,
            );
        }
    });
}

/// `shelf_seen`: mark one shelf file seen by the owner. Seen marks
/// broadcast the refreshed row but never start a review message.
pub(crate) fn handle_shelf_seen(
    state: &Arc<SessionsState>,
    out_tx: &OutTx,
    req: String,
    file_id: String,
) {
    let shelf = state.shelf.clone();
    let out_tx = out_tx.clone();
    let id_for_error = file_id.clone();
    let state_for_review = Arc::clone(state);
    let id_for_review = file_id.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || shelf.mark_seen(&file_id)).await;
        match res {
            Ok(Ok(true)) => {
                let _ = out_tx.send(ok_frame(&req));
                after_review_change(&state_for_review, &id_for_review, None);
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
/// full comment list oldest first. The comment restarts the file's
/// session's 2-minute review batch.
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
    let state_for_review = Arc::clone(state);
    let id_for_review = file_id.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || {
            let saved = shelf.add_comment(&file_id, &trimmed, media_sec, HUB_ORIGIN)?;
            let Some(saved) = saved else {
                return Ok::<_, anyhow::Error>(None);
            };
            let saved_id = saved.id;
            let comments = shelf.list_comments(&file_id)?;
            Ok(Some((saved_id, comments)))
        })
        .await;
        match res {
            Ok(Ok(Some((saved_id, comments)))) => {
                let _ = out_tx.send(shelf_comments_answer_frame(&req, &id_for_reply, &comments));
                after_review_change(
                    &state_for_review,
                    &id_for_review,
                    Some(ReviewEvent::Comment {
                        file_id: id_for_review.clone(),
                        comment_id: saved_id,
                    }),
                );
            }
            Ok(Ok(None)) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_NOT_FOUND,
                    &format!("no shelf file '{id_for_reply}'"),
                ));
            }
            Ok(Err(stored)) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_BAD_REQUEST,
                    &format!("shelf_comment: {stored:#}"),
                ));
            }
            Err(_) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_INTERNAL,
                    "shelf comment failed",
                ));
            }
        }
    });
}

/// `shelf_comment_delete`: delete one of the owner's review comments and
/// answer with the file's remaining comments. A deleted comment is not in
/// the pending message when it leaves.
pub(crate) fn handle_shelf_comment_delete(
    state: &Arc<SessionsState>,
    out_tx: &OutTx,
    req: String,
    file_id: String,
    comment_id: i64,
) {
    let shelf = state.shelf.clone();
    let out_tx = out_tx.clone();
    let id_for_reply = file_id.clone();
    let state_for_review = Arc::clone(state);
    let id_for_review = file_id.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || {
            let Some(_) = shelf.get(&file_id) else {
                return Ok::<_, anyhow::Error>(None);
            };
            if !shelf.delete_comment(&file_id, comment_id)? {
                return Ok(None);
            }
            Ok(Some(shelf.list_comments(&file_id)?))
        })
        .await;
        match res {
            Ok(Ok(Some(comments))) => {
                let _ = out_tx.send(shelf_comments_answer_frame(&req, &id_for_reply, &comments));
                after_review_change(
                    &state_for_review,
                    &id_for_review,
                    Some(ReviewEvent::CommentDelete {
                        file_id: id_for_review.clone(),
                        comment_id,
                    }),
                );
            }
            Ok(Ok(None)) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_NOT_FOUND,
                    &format!("no shelf file '{id_for_reply}' or comment {comment_id}"),
                ));
            }
            Ok(Err(failed)) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_INTERNAL,
                    &format!("shelf comment delete failed: {failed:#}"),
                ));
            }
            Err(_) => {
                let _ = out_tx.send(error_frame(
                    Some(&req),
                    ERR_INTERNAL,
                    "shelf comment delete failed",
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

/// `shelf_decide`: set (`"approved"`/`"changes_requested"`) or clear
/// (`None`) a file's decision. A new decision restarts the file's
/// session's 2-minute review batch; a cleared decision is not in the
/// pending message when it leaves.
pub(crate) fn handle_shelf_decide(
    state: &Arc<SessionsState>,
    out_tx: &OutTx,
    req: String,
    file_id: String,
    decision: Option<String>,
) {
    if let Some(d) = decision.as_deref() {
        if d != "approved" && d != "changes_requested" {
            let _ = out_tx.send(error_frame(
                Some(&req),
                ERR_BAD_REQUEST,
                "shelf_decide: decision must be 'approved', 'changes_requested', or null",
            ));
            return;
        }
    }
    let shelf = state.shelf.clone();
    let out_tx = out_tx.clone();
    let id_for_error = file_id.clone();
    let state_for_review = Arc::clone(state);
    let id_for_review = file_id.clone();
    let decision_for_event = decision.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || {
            shelf.set_clear_decision(&file_id, decision.as_deref(), HUB_ORIGIN)
        })
        .await;
        match res {
            Ok(Ok(true)) => {
                let _ = out_tx.send(ok_frame(&req));
                after_review_change(
                    &state_for_review,
                    &id_for_review,
                    Some(ReviewEvent::Decision {
                        file_id: id_for_review.clone(),
                        decision: decision_for_event,
                    }),
                );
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
