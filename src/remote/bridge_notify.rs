//! The remote bridge's notification centre: the owner's `notifications_list`
//! and `notifications_read` requests. The pushes to the owner's browsers
//! (`notification`, `notifications_state`) are forwarded from the hub's bus
//! in `bridge.rs`. Split from `bridge.rs` for the file-size gate.

use crate::db::Database;
use crate::sessions::protocol::{
    error_frame, notification_frame, notifications_frame, notifications_state_frame, ok_frame,
    ClientFrame, ERR_INTERNAL, ERR_NOT_FOUND,
};
use crate::sessions::ws::OutTx;
use crate::sessions::HubEvent;

use super::RemoteBridge;

impl RemoteBridge {
    /// Forward a raised or read notification to the owner's browsers only.
    pub(super) fn forward_notification(&self, event: &HubEvent, out: &OutTx) {
        if !self.scope.is_owner() {
            return;
        }
        let frame = match event {
            HubEvent::Notification { item, unread } => notification_frame(item, *unread),
            HubEvent::NotificationsRead { ids, all, unread } => {
                notifications_state_frame(ids, *all, *unread)
            }
            _ => return,
        };
        let _ = out.send(frame);
    }

    /// Answer one notification request. Owner devices only: a guest gets the
    /// same `forbidden` refusal as the other owner-only frames.
    pub(super) fn handle_notification_frame(&self, frame: &ClientFrame, out: &OutTx) {
        let (req, name) = match frame {
            ClientFrame::NotificationsList { req, .. } => (req, "notifications_list"),
            ClientFrame::NotificationsRead { req, .. } => (req, "notifications_read"),
            _ => return,
        };
        if !self.owner_allowed(out, req, name) {
            return;
        }
        match frame {
            ClientFrame::NotificationsList { before, .. } => {
                self.handle_notifications_list(req, *before, out);
            }
            ClientFrame::NotificationsRead { id, all, .. } => {
                self.handle_notifications_read(req, *id, *all, out);
            }
            _ => {}
        }
    }

    /// Answer `notifications_list` with one page and the unread count.
    fn handle_notifications_list(&self, req: &str, before: Option<i64>, out: &OutTx) {
        let db = self.state.hub.db();
        let page = match db.list_notifications_page(before) {
            Ok(page) => page,
            Err(err) => {
                tracing::warn!("notifications: could not list: {err:#}");
                let _ = out.send(error_frame(
                    Some(req),
                    ERR_INTERNAL,
                    "could not list notifications",
                ));
                return;
            }
        };
        let unread = unread_count(db);
        let _ = out.send(notifications_frame(req, &page.items, unread, page.more));
    }

    /// Mark one notification (by `id`) or all of them read, answer `ok`, and
    /// let the hub tell every owner browser about the change.
    fn handle_notifications_read(&self, req: &str, id: Option<i64>, all: bool, out: &OutTx) {
        let db = self.state.hub.db();
        let (ids, all) = if all {
            if let Err(err) = db.mark_all_notifications_read() {
                tracing::warn!("notifications: could not mark all read: {err:#}");
                let _ = out.send(error_frame(Some(req), ERR_INTERNAL, "could not mark read"));
                return;
            }
            (Vec::new(), true)
        } else {
            let Some(id) = id else {
                return;
            };
            match db.mark_notification_read(id) {
                Ok(Some(_)) => (vec![id], false),
                Ok(None) => {
                    let _ = out.send(error_frame(
                        Some(req),
                        ERR_NOT_FOUND,
                        "no such notification",
                    ));
                    return;
                }
                Err(err) => {
                    tracing::warn!("notifications: could not mark read: {err:#}");
                    let _ = out.send(error_frame(Some(req), ERR_INTERNAL, "could not mark read"));
                    return;
                }
            }
        };
        let unread = unread_count(db);
        self.state
            .hub
            .emit(HubEvent::NotificationsRead { ids, all, unread });
        let _ = out.send(ok_frame(req));
    }
}

/// The unread count, or 0 (logged) when it cannot be read.
fn unread_count(db: &Database) -> i64 {
    db.unread_notification_count().unwrap_or_else(|err| {
        tracing::warn!("notifications: could not count unread: {err:#}");
        0
    })
}

#[cfg(test)]
#[path = "bridge_notify_tests.rs"]
mod tests;
