//! A live grant change on one guest peer: the scope swap, and the frames
//! that tell the guest what moved.
//!
//! The reaper pushes a freshly resolved grant through `Control::Grant`; the
//! serve loop calls [`RemoteBridge::replace_grant`] before it handles the
//! next frame, so no frame is answered under the old scope. The guest hears
//! `session_added` for each session that came into the grant,
//! `session_removed` for each that left it (its open attachment closes, so
//! any later frame about it answers `not_found`), and a fresh `catalog`
//! carrying the write permissions.

use serde_json::{json, Value};

use super::{send, RemoteBridge};
use crate::remote::trust::Grant;
use crate::sessions::protocol::{session_added_frame, session_removed_frame, shelf_missing_frame};
use crate::sessions::ws::{handle_shelf_delete, OutTx};

impl RemoteBridge {
    /// Replace this guest's grant and tell it what changed: session
    /// additions, session removals, then the catalog's write permissions.
    pub(crate) fn replace_grant(&mut self, grant: Grant, upload: bool, out: &OutTx) {
        let previous = self.scope.grant().clone();
        self.scope.set_grant(grant);
        self.scope.set_can_upload(upload);
        self.announce_added(&previous, out);
        self.announce_removed(out);
        send(out, guest_catalog_frame(&self.granted_sessions()));
    }

    /// Announce each live session that the previous grant did not allow.
    fn announce_added(&mut self, previous: &Grant, out: &OutTx) {
        for session in self.state.hub.list() {
            let name = session.name();
            if !previous.allows(&name) && self.scope.note_listed(&session.id, &name) {
                let mut item = session.item();
                item.error_detail = None;
                send(out, session_added_frame(&item));
            }
        }
    }

    /// Withdraw each listed or attached session that the new grant no longer
    /// allows: its forwarder stops, and the guest hears `session_removed`.
    fn announce_removed(&mut self, out: &OutTx) {
        let mut candidates = self.scope.visible_ids();
        candidates.extend(self.attached.keys().cloned());
        candidates.sort();
        candidates.dedup();
        for id in candidates {
            let Some(session) = self.state.hub.get(&id) else {
                continue;
            };
            if self.scope.allows(&session.name()) {
                continue;
            }
            if let Some(task) = self.attached.remove(&id) {
                task.abort();
            }
            self.scope.unlist(&id);
            send(out, session_removed_frame(&id));
        }
    }

    /// The live sessions inside the grant, as `(id, writable)`, by id.
    fn granted_sessions(&self) -> Vec<(String, bool)> {
        let mut sessions: Vec<(String, bool)> = self
            .state
            .hub
            .list()
            .iter()
            .filter(|session| self.scope.allows(&session.name()))
            .map(|session| {
                (
                    session.id.clone(),
                    self.scope.grant().can_write(&session.name()),
                )
            })
            .collect();
        sessions.sort();
        sessions
    }
}

/// The catalog a guest receives after a grant change. The guest's catalog
/// lists nothing (its lists are owner-only); what matters is the write
/// permission: `write: false` when it can write in none of its sessions,
/// `write_sessions` (ids) when only some, and neither when every granted
/// session is writable, which is what an older host's catalog means.
pub(crate) fn guest_catalog_frame(sessions: &[(String, bool)]) -> String {
    let mut frame: Value = json!({
        "t": "catalog", "req": "", "clis": [], "projects": [], "presets": [], "skills": [],
    });
    let writable: Vec<&str> = sessions
        .iter()
        .filter(|(_, write)| *write)
        .map(|(id, _)| id.as_str())
        .collect();
    if writable.is_empty() {
        frame["write"] = json!(false);
    } else if writable.len() < sessions.len() {
        frame["write_sessions"] = json!(writable);
    }
    frame.to_string()
}

impl RemoteBridge {
    /// Session metadata row scoped for this peer: guests never receive
    /// `error_detail`.
    pub(super) fn session_item(
        &self,
        session: &crate::sessions::HubSession,
    ) -> crate::sessions::protocol::SessionItem {
        let mut item = session.item();
        if !self.scope.is_owner() {
            item.error_detail = None;
        }
        item
    }

    /// Files already on a shelf this peer may not see hide from the start, so
    /// their later `shelf_removed` stays hidden too.
    pub(super) fn hide_unseen_shelf_files(&mut self) {
        let sessions = self.state.hub.list();
        let shelves =
            std::iter::once(None).chain(sessions.iter().map(|session| Some(session.id.clone())));
        for shelf in shelves {
            if !self.scope.hidden_file(&self.state.hub, shelf.as_deref()) {
                continue;
            }
            for item in self.state.shelf.list(shelf.as_deref()) {
                self.hidden_files.insert(item.file_id);
            }
        }
    }

    /// Delete a shelf file unless the grant hides it, which answers as if it
    /// were missing.
    pub(super) fn handle_shelf_delete_frame(&self, req: String, file_id: String, out: &OutTx) {
        if self
            .scope
            .hidden_shelf_file(&self.state.hub, &self.state.shelf, &file_id)
        {
            let _ = out.send(shelf_missing_frame(&req, &file_id));
        } else {
            handle_shelf_delete(&self.state, out, req, file_id);
        }
    }
}
