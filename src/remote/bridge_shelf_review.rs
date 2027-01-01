//! Shelf visibility and shelf-review dispatch for remote device peers.
//!
//! Split from `bridge.rs` for the file-size gate: which shelf content a peer
//! may see (`terminal`, `hidden_terminal_file`) and the two dispatch arms
//! that route shelf frames to the read/upload handlers or refuse the
//! owner-only review frames.

use super::{owner_denied, RemoteBridge};
use crate::sessions::protocol::ClientFrame;
use crate::sessions::ws::OutTx;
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
            ClientFrame::ShelfSeen { req, .. }
            | ClientFrame::ShelfComment { req, .. }
            | ClientFrame::ShelfComments { req, .. }
            | ClientFrame::ShelfDecide { req, .. } => {
                owner_denied(out, Some(&req), "shelf_review");
            }
            _ => unreachable!("non-shelf frame routed to handle_shelf_put_or_review"),
        }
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
