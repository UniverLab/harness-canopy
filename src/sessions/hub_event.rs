//! `HubEvent`: what the session hub broadcasts to every `/sessions/ws`
//! connection. Lives in its own module so each side of the bus (session
//! lifecycle, shelf arrivals/removals) can grow without pushing `hub.rs`
//! over the file-size cap.

use crate::db::notifications::NotificationRow;

use super::protocol::{SessionItem, ShelfItem, ToastNotification};

/// Hub lifecycle event, broadcast to every connection. `Exited` from a
/// natural child exit goes to attached connections only (`to_all: false`);
/// `kill` sends its `Exited` to every connection (`to_all: true`).
/// Shelf events ride the same bus so every client sees arrivals and
/// removals without polling.
#[derive(Debug, Clone)]
pub enum HubEvent {
    SessionAdded(Box<SessionItem>),
    SessionRemoved(String),
    Exited {
        id: String,
        code: i32,
        to_all: bool,
    },
    /// The session's PTY foreground process group changed: `shell` is true
    /// when the shell's own group holds it again. Forwarded to attached
    /// connections.
    SessionForeground {
        id: String,
        shell: bool,
    },
    /// The session's display name changed.
    SessionRenamed {
        id: String,
        name: String,
    },
    /// The session's PTY size changed; forwarded to attached connections.
    /// `remote` is true when a remote owner device holds the size, and
    /// `remote_name` is that device's label when it has one.
    Resized {
        id: String,
        cols: u16,
        rows: u16,
        remote: bool,
        remote_name: Option<String>,
    },
    /// The device that sized the session let go (or vanished); forwarded
    /// to attached connections, which re-assert their own size.
    SizeReleased {
        id: String,
    },
    ShelfAdded(Box<ShelfItem>),
    ShelfRemoved {
        file_id: String,
    },
    /// The owner's review of a shelf file changed (seen, comment, comment
    /// deletion or decision). Owner surfaces only: the hub re-renders the
    /// row, and owner devices refresh it. Guests never receive it, and a
    /// guest listing strips the review fields.
    ShelfReview {
        item: Box<ShelfItem>,
    },
    /// Calendar reminder toast, broadcast to every connected TUI.
    Toast(ToastNotification),
    /// A notification was stored (graph outcome or file received); `unread`
    /// is the count after it. Owner browsers only.
    Notification {
        item: Box<NotificationRow>,
        unread: i64,
    },
    /// Notifications were marked read: the ids (empty when `all`) and the
    /// unread count after. Owner browsers only.
    NotificationsRead {
        ids: Vec<i64>,
        all: bool,
        unread: i64,
    },
}
