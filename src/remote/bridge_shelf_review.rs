//! Shelf review writes from remote device peers: the paired owner's viewer.
//!
//! Split from `bridge.rs` for the file-size gate: which shelf content a peer
//! may see (`terminal`, `hidden_terminal_file`) and the dispatch arms that
//! route shelf frames to the read/upload handlers, review writes from the
//! paired owner device, or the guest refusal.
//!
//! A guest who sends any review frame gets `forbidden`, and listings a
//! guest receives carry none of the review state (see `shelf_path` and
//! `bridge_read`). The paired owner device may mark a file as seen, add a
//! comment, delete one of the owner's comments, and set or clear the
//! decision; the origin recorded is the device's label (`"remote"` when it
//! has none). Every write broadcasts the refreshed row to the owner's other
//! connected devices through `ShelfReview`.

use std::sync::Arc;

use super::{owner_denied, send, RemoteBridge};
use crate::sessions::protocol::{
    error_frame, ok_frame, shelf_comments_answer_frame, ClientFrame, ERR_BAD_REQUEST, ERR_INTERNAL,
    ERR_NOT_FOUND,
};
use crate::sessions::shelf_feedback::{record_review_change, ReviewEvent};
use crate::sessions::ws::{OutTx, SessionsState};
use crate::sessions::SessionKind;

impl RemoteBridge {
    pub(super) fn terminal(&self, id: &str) -> bool {
        self.state
            .hub
            .get(id)
            .is_some_and(|session| session.kind == SessionKind::Terminal)
    }

    /// A file that stays hidden from this peer: it belongs to a live
    /// terminal session.
    pub(super) fn hidden_terminal_file(&self, session_id: Option<&str>) -> bool {
        session_id.is_some_and(|id| self.terminal(id))
    }

    pub(super) fn handle_shelf_put_or_review(&mut self, frame: ClientFrame, out: &OutTx) {
        match frame {
            frame @ ClientFrame::ShelfPutBegin { .. } => self.handle_shelf_put_begin(frame, out),
            frame @ ClientFrame::ShelfPutPart { .. } => self.handle_shelf_put_part(frame, out),
            ClientFrame::ShelfPutEnd { file_id } => self.handle_shelf_put_end(&file_id, out),
            ClientFrame::ShelfPutAbort { file_id } => self.handle_shelf_put_abort(&file_id),
            frame => self.handle_shelf_review(frame, out),
        }
    }

    /// One review frame from a device peer: forbidden for guests, routed to
    /// the store with the device's origin for the paired owner device.
    fn handle_shelf_review(&self, frame: ClientFrame, out: &OutTx) {
        if !self.scope.is_owner() {
            owner_denied(out, review_req(&frame).as_deref(), "shelf_review");
            return;
        }
        let origin = self.device_label().unwrap_or_else(|| "remote".to_string());
        match frame {
            ClientFrame::ShelfSeen { req, file_id } => {
                self.review_seen(req, file_id, out);
            }
            ClientFrame::ShelfComment {
                req,
                file_id,
                body,
                media_sec,
            } => self.review_comment(req, file_id, &body, media_sec, origin, out),
            ClientFrame::ShelfCommentDelete {
                req,
                file_id,
                comment_id,
            } => self.review_comment_delete(req, file_id, comment_id, out),
            ClientFrame::ShelfComments { req, file_id } => {
                self.review_comments(req, file_id, out);
            }
            ClientFrame::ShelfDecide {
                req,
                file_id,
                decision,
            } => self.review_decide(req, file_id, decision, origin, out),
            _ => unreachable!("non-review frame routed to handle_shelf_review"),
        }
    }

    /// `shelf_seen` from the paired owner device. A seen mark refreshes
    /// the owner's other devices but never starts a review message.
    fn review_seen(&self, req: String, file_id: String, out: &OutTx) {
        let state = Arc::clone(&self.state);
        let out = out.clone();
        let op_state = Arc::clone(&state);
        let id = file_id.clone();
        tokio::spawn(async move {
            let seen =
                tokio::task::spawn_blocking(move || op_state.shelf.mark_seen(&file_id)).await;
            match seen {
                Ok(Ok(true)) => {
                    send(&out, ok_frame(&req));
                    state.shelf.emit_review(&id);
                }
                Ok(Ok(false)) => {
                    send(
                        &out,
                        error_frame(Some(&req), ERR_NOT_FOUND, &format!("no shelf file '{id}'")),
                    );
                }
                _ => {
                    send(
                        &out,
                        error_frame(Some(&req), ERR_INTERNAL, "shelf seen failed"),
                    );
                }
            }
        });
    }

    /// `shelf_comment` from the paired owner device, recorded under the
    /// device's origin.
    fn review_comment(
        &self,
        req: String,
        file_id: String,
        body: &str,
        media_sec: Option<i64>,
        origin: String,
        out: &OutTx,
    ) {
        let trimmed = body.trim().to_string();
        if trimmed.is_empty() {
            send(
                out,
                error_frame(
                    Some(&req),
                    ERR_BAD_REQUEST,
                    "shelf_comment: body cannot be empty",
                ),
            );
            return;
        }
        let state = Arc::clone(&self.state);
        let out = out.clone();
        let op_state = Arc::clone(&state);
        let missing = file_id.clone();
        tokio::spawn(async move {
            let saved = tokio::task::spawn_blocking(move || {
                op_state
                    .shelf
                    .add_comment(&file_id, &trimmed, media_sec, &origin)
            })
            .await;
            match saved {
                Ok(Ok(Some(comment))) => {
                    answer_comments(&state, &out, &req, &comment.file_id);
                    review_changed(
                        &state,
                        &comment.file_id,
                        ReviewEvent::Comment {
                            file_id: comment.file_id.clone(),
                            comment_id: comment.id,
                        },
                    );
                }
                Ok(Ok(None)) => {
                    send(
                        &out,
                        error_frame(
                            Some(&req),
                            ERR_NOT_FOUND,
                            &format!("no shelf file '{missing}'"),
                        ),
                    );
                }
                Ok(Err(stored)) => {
                    send(
                        &out,
                        error_frame(
                            Some(&req),
                            ERR_BAD_REQUEST,
                            &format!("shelf_comment: {stored:#}"),
                        ),
                    );
                }
                Err(_) => {
                    send(
                        &out,
                        error_frame(Some(&req), ERR_INTERNAL, "shelf comment failed"),
                    );
                }
            }
        });
    }

    /// `shelf_comment_delete` from the paired owner device.
    fn review_comment_delete(&self, req: String, file_id: String, comment_id: i64, out: &OutTx) {
        let state = Arc::clone(&self.state);
        let out = out.clone();
        let op_state = Arc::clone(&state);
        let missing = file_id.clone();
        tokio::spawn(async move {
            let deleted = tokio::task::spawn_blocking(move || {
                delete_review_comment(&op_state, &file_id, comment_id)
            })
            .await;
            match deleted {
                Ok(Ok(Some(()))) => {
                    answer_comments(&state, &out, &req, &missing);
                    review_changed(
                        &state,
                        &missing,
                        ReviewEvent::CommentDelete {
                            file_id: missing.clone(),
                            comment_id,
                        },
                    );
                }
                Ok(Ok(None)) => {
                    send(
                        &out,
                        error_frame(
                            Some(&req),
                            ERR_NOT_FOUND,
                            &format!("no shelf file '{missing}' or comment {comment_id}"),
                        ),
                    );
                }
                _ => {
                    send(
                        &out,
                        error_frame(Some(&req), ERR_INTERNAL, "shelf comment delete failed"),
                    );
                }
            }
        });
    }

    /// `shelf_comments` from the paired owner device: the frame returns the
    /// comments of a file.
    fn review_comments(&self, req: String, file_id: String, out: &OutTx) {
        review_comments_inner(&self.state, req, file_id, out.clone());
    }

    /// `shelf_decide` from the paired owner device, recorded under the
    /// device's origin.
    fn review_decide(
        &self,
        req: String,
        file_id: String,
        decision: Option<String>,
        origin: String,
        out: &OutTx,
    ) {
        if let Some(d) = decision.as_deref() {
            if d != "approved" && d != "changes_requested" {
                send(
                    out,
                    error_frame(
                        Some(&req),
                        ERR_BAD_REQUEST,
                        "shelf_decide: decision must be 'approved', 'changes_requested', or null",
                    ),
                );
                return;
            }
        }
        let state = Arc::clone(&self.state);
        let out = out.clone();
        let op_state = Arc::clone(&state);
        let op_decision = decision.clone();
        let missing = file_id.clone();
        let event_decision = decision;
        tokio::spawn(async move {
            let decided = tokio::task::spawn_blocking(move || {
                op_state
                    .shelf
                    .set_clear_decision(&file_id, op_decision.as_deref(), &origin)
            })
            .await;
            match decided {
                Ok(Ok(true)) => {
                    send(&out, ok_frame(&req));
                    review_changed(
                        &state,
                        &missing,
                        ReviewEvent::Decision {
                            file_id: missing.clone(),
                            decision: event_decision,
                        },
                    );
                }
                Ok(Ok(false)) => {
                    send(
                        &out,
                        error_frame(
                            Some(&req),
                            ERR_NOT_FOUND,
                            &format!("no shelf file '{missing}'"),
                        ),
                    );
                }
                _ => {
                    send(
                        &out,
                        error_frame(Some(&req), ERR_INTERNAL, "shelf decide failed"),
                    );
                }
            }
        });
    }

    pub(super) fn handle_shelf_read_frame(&mut self, frame: ClientFrame, out: &OutTx) {
        match frame {
            ClientFrame::ShelfList { req, id } => self.handle_shelf_list(req, id, out),
            ClientFrame::ShelfGet {
                req,
                file_id,
                from_part,
            } => self.handle_shelf_get(req, file_id, from_part, out),
            ClientFrame::ShelfDelete { req, file_id } => {
                self.handle_shelf_delete_frame(req, file_id, out);
            }
            _ => unreachable!("non-shelf frame routed to handle_shelf_read_frame"),
        }
    }
}

/// The `req` of a review frame, for the guest refusal.
fn review_req(frame: &ClientFrame) -> Option<String> {
    match frame {
        ClientFrame::ShelfSeen { req, .. }
        | ClientFrame::ShelfComment { req, .. }
        | ClientFrame::ShelfCommentDelete { req, .. }
        | ClientFrame::ShelfComments { req, .. }
        | ClientFrame::ShelfDecide { req, .. } => Some(req.clone()),
        _ => None,
    }
}

/// The blocking half of `review_comments`: the caller's String moves into
/// the task, and the one clone serves the reply.
fn review_comments_inner(state: &Arc<SessionsState>, req: String, file_id: String, out: OutTx) {
    let answer_id = file_id.clone();
    let op_state = Arc::clone(state);
    tokio::spawn(async move {
        let comments =
            tokio::task::spawn_blocking(move || op_state.shelf.list_comments(&file_id)).await;
        match comments {
            Ok(Ok(comments)) => {
                send(
                    &out,
                    shelf_comments_answer_frame(&req, &answer_id, &comments),
                );
            }
            _ => {
                send(
                    &out,
                    error_frame(Some(&req), ERR_INTERNAL, "shelf comments failed"),
                );
            }
        }
    });
}

/// Answer with a file's review comments, oldest first, after a write.
fn answer_comments(state: &SessionsState, out: &OutTx, req: &str, file_id: &str) {
    match state.shelf.list_comments(file_id) {
        Ok(comments) => {
            send(out, shelf_comments_answer_frame(req, file_id, &comments));
        }
        Err(failed) => {
            send(
                out,
                error_frame(
                    Some(req),
                    ERR_INTERNAL,
                    &format!("shelf comment failed: {failed:#}"),
                ),
            );
        }
    }
}

/// Delete one of the owner's comments: `None` when the file or the comment
/// does not exist. Blocking work, for `spawn_blocking`.
fn delete_review_comment(
    state: &SessionsState,
    file_id: &str,
    comment_id: i64,
) -> anyhow::Result<Option<()>> {
    if state.shelf.get(file_id).is_none() {
        return Ok(None);
    }
    if !state.shelf.delete_comment(file_id, comment_id)? {
        return Ok(None);
    }
    Ok(Some(()))
}

#[cfg(test)]
#[path = "bridge_shelf_review_tests.rs"]
mod tests;

/// Broadcast the refreshed row to the owner's other connected devices and
/// record the change for the sending session's batched message.
fn review_changed(state: &Arc<SessionsState>, file_id: &str, event: ReviewEvent) {
    state.shelf.emit_review(file_id);
    let session_id = state.shelf.get(file_id).and_then(|row| row.session_id);
    record_review_change(
        state.hub.db(),
        &state.canopy_dir,
        session_id.as_deref(),
        event,
    );
}
