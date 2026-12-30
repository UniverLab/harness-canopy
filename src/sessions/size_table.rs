//! Per-client size tracking for shared hub sessions.
//!
//! Two TUIs with different window sizes share one session, and a remote
//! owner device sizes it too. The hub keeps, per session, the last size
//! asked by each attached client — local TUIs on one side, remote owner
//! devices on the other — plus which side is active. While the local side
//! is active the session takes the smallest columns and rows across the
//! local entries; while a remote device is active it takes that device's
//! size. A client that detaches or disconnects loses its entry, and when
//! no local entry exists the session keeps its last size.
//!
//! When the remote device that owned the size leaves (it releases the
//! session, or it disconnects), another remote device still holding the
//! session takes it over. Otherwise a registered local window takes the
//! size at once. With no local window either, the session enters
//! `RemoteGone`: it keeps its last size, and only an action of the person
//! at the PC (attach, or input: keys and mouse) makes the local side active
//! again. A local resize while `RemoteGone` is recorded but never resizes
//! the session. A remote device that sizes the session again takes it for
//! the remote side.

use std::collections::HashMap;
use std::sync::Mutex;

/// Which side of a session currently owns its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Local,
    Remote,
    /// The remote device that owned the size left; no local action has
    /// happened since, so the session keeps its last size.
    RemoteGone,
}

/// One session's per-client sizes and which side is active.
#[derive(Debug)]
struct PerSession {
    /// Last size per attached local client (TUI socket id).
    local: HashMap<String, (u16, u16)>,
    /// Last size per attached remote owner device (bridge key).
    remote: HashMap<String, (u16, u16)>,
    /// Which side currently owns the size.
    active: Side,
    /// The remote device that owns the size while `active` is remote.
    active_remote: Option<String>,
    /// Display label per remote owner device (bridge key), when it has one.
    remote_labels: HashMap<String, String>,
}

impl PerSession {
    fn new() -> Self {
        Self {
            local: HashMap::new(),
            remote: HashMap::new(),
            active: Side::Local,
            active_remote: None,
            remote_labels: HashMap::new(),
        }
    }

    /// The size the session should have now: the active remote device's
    /// size, or the smallest columns and rows across the local entries.
    /// `None` means no entry covers the active side, so the session keeps
    /// its last size; that is always the case while `RemoteGone`.
    fn target(&self) -> Option<(u16, u16)> {
        if self.active == Side::RemoteGone {
            return None;
        }
        if self.active == Side::Remote {
            if let Some(key) = self.active_remote.as_ref() {
                if let Some(size) = self.remote.get(key) {
                    return Some(*size);
                }
            }
        }
        min_size(self.local.values().copied())
    }

    /// The active remote device left. Another remote device still holding
    /// the session takes it over; otherwise a registered local window takes
    /// it at once; with neither, the session enters `RemoteGone` and keeps
    /// its size until a local action or a remote resize.
    fn let_go(&mut self) {
        if let Some(next) = self.remote.keys().min().cloned() {
            self.active = Side::Remote;
            self.active_remote = Some(next);
            return;
        }
        self.active_remote = None;
        self.active = if self.local.is_empty() {
            Side::RemoteGone
        } else {
            Side::Local
        };
    }
}

/// The smallest columns and rows across the given sizes, or `None` when
/// there are none.
fn min_size(sizes: impl Iterator<Item = (u16, u16)>) -> Option<(u16, u16)> {
    let mut cols: Option<u16> = None;
    let mut rows: Option<u16> = None;
    for (c, r) in sizes {
        cols = Some(cols.map_or(c, |m: u16| m.min(c)));
        rows = Some(rows.map_or(r, |m: u16| m.min(r)));
    }
    match (cols, rows) {
        (Some(c), Some(r)) => Some((c, r)),
        _ => None,
    }
}

/// The hub's per-session, per-client size table. Every method returns the
/// session's recomputed target size (`None` keeps its last size); the
/// caller applies it through the shrink-safe `HubSession::resize` path.
#[derive(Debug, Default)]
pub struct SizeTable {
    inner: Mutex<HashMap<String, PerSession>>,
}

impl SizeTable {
    /// Record one client's size and make its side active: a TUI resize
    /// makes the local side active (but never leaves `RemoteGone`, where it
    /// only records the entry), an owner-device resize makes that device
    /// active.
    pub fn upsert(
        &self,
        session_id: &str,
        key: &str,
        is_local: bool,
        cols: u16,
        rows: u16,
    ) -> Option<(u16, u16)> {
        let mut inner = self.inner.lock().ok()?;
        let entry = inner
            .entry(session_id.to_string())
            .or_insert_with(PerSession::new);
        if is_local {
            entry.local.insert(key.to_string(), (cols, rows));
            if entry.active != Side::RemoteGone {
                entry.active = Side::Local;
                entry.active_remote = None;
            }
        } else {
            entry.remote.insert(key.to_string(), (cols, rows));
            entry.active = Side::Remote;
            entry.active_remote = Some(key.to_string());
        }
        entry.target()
    }

    /// A local attach or keystroke makes the local side active without
    /// changing any entry (the TUI's `resize` right after attach records
    /// its own size). This is the only way out of `RemoteGone` besides a
    /// remote device sizing the session again.
    pub fn mark_local_active(&self, session_id: &str) -> Option<(u16, u16)> {
        let mut inner = self.inner.lock().ok()?;
        let entry = inner
            .entry(session_id.to_string())
            .or_insert_with(PerSession::new);
        entry.active = Side::Local;
        entry.active_remote = None;
        entry.target()
    }

    /// Drop one client's entry for one session. When the dropped client
    /// was the active remote device, another remote still holding the
    /// session takes it over, else a registered local window takes it at
    /// once; with neither the session enters `RemoteGone`.
    pub fn remove_from_session(&self, session_id: &str, key: &str) -> Option<(u16, u16)> {
        let mut inner = self.inner.lock().ok()?;
        let entry = inner.get_mut(session_id)?;
        let had_local = entry.local.remove(key).is_some();
        let had_remote = entry.remote.remove(key).is_some();
        if !had_local && !had_remote && entry.active_remote.as_deref() != Some(key) {
            return entry.target();
        }
        if entry.active == Side::Remote && entry.active_remote.as_deref() == Some(key) {
            entry.let_go();
        }
        entry.target()
    }

    /// Drop one client everywhere it appears (a socket or device going
    /// away), returning the recomputed target per session it touched. A
    /// session whose active remote device left hands over to another
    /// remote still holding it, else to a registered local window at
    /// once; with neither it enters `RemoteGone` and keeps its size.
    pub fn remove_client(&self, key: &str) -> Vec<(String, Option<(u16, u16)>)> {
        let Ok(mut inner) = self.inner.lock() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (id, entry) in inner.iter_mut() {
            let had_local = entry.local.remove(key).is_some();
            let had_remote = entry.remote.remove(key).is_some();
            let was_active = entry.active_remote.as_deref() == Some(key);
            if !had_local && !had_remote && !was_active {
                continue;
            }
            if entry.active == Side::Remote && was_active {
                entry.let_go();
            }
            out.push((id.clone(), entry.target()));
        }
        out
    }

    /// The active remote device lets go of one session: another remote
    /// still holding it takes it over, else a registered local window
    /// takes it at once; with neither the session enters `RemoteGone`
    /// and keeps its last size until a local action.
    pub fn release_remote(&self, session_id: &str, key: &str) -> Option<(u16, u16)> {
        let mut inner = self.inner.lock().ok()?;
        let entry = inner.get_mut(session_id)?;
        entry.remote.remove(key);
        if entry.active == Side::Remote && entry.active_remote.as_deref() == Some(key) {
            entry.let_go();
        }
        entry.target()
    }

    /// Record the display label of a remote owner device for this session.
    /// Call before the device's `upsert`, so `remote_label` can answer as
    /// soon as the device holds the size.
    pub fn set_remote_label(&self, session_id: &str, key: &str, label: &str) {
        if let Ok(mut inner) = self.inner.lock() {
            let entry = inner
                .entry(session_id.to_string())
                .or_insert_with(PerSession::new);
            entry
                .remote_labels
                .insert(key.to_string(), label.to_string());
        }
    }

    /// The label of the remote device holding the session's size, if it has
    /// one. `None` while the local side holds it or after the holder left.
    pub fn remote_label(&self, session_id: &str) -> Option<String> {
        let inner = self.inner.lock().ok()?;
        let entry = inner.get(session_id)?;
        if entry.active != Side::Remote {
            return None;
        }
        entry
            .remote_labels
            .get(entry.active_remote.as_deref()?)
            .cloned()
    }

    /// Whether a remote owner device holds the session's size, or held it
    /// and left (`RemoteGone`), so the session is still shown as remote-
    /// sized. Unknown sessions are local.
    pub fn remote_active(&self, session_id: &str) -> bool {
        self.inner.lock().is_ok_and(|inner| {
            inner
                .get(session_id)
                .is_some_and(|entry| entry.active != Side::Local)
        })
    }

    /// Forget a session outright (it exited or was killed).
    pub fn drop_session(&self, session_id: &str) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.remove(session_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> SizeTable {
        SizeTable::default()
    }

    #[test]
    fn remote_active_follows_the_owner_device() {
        let t = table();
        assert!(!t.remote_active("s"), "an unknown session is local");
        t.upsert("s", "tui", true, 100, 30);
        assert!(!t.remote_active("s"));
        t.upsert("s", "dev", false, 200, 50);
        assert!(t.remote_active("s"));
        t.release_remote("s", "dev");
        assert!(
            !t.remote_active("s"),
            "a registered local window takes the size at once"
        );
        t.mark_local_active("s");
        assert!(!t.remote_active("s"), "a local action hands the size back");
    }

    /// Two locals share a session: the target is the smallest columns and
    /// the smallest rows, each possibly from a different client.
    #[test]
    fn two_locals_resolve_to_the_smallest_sides() {
        let sizes = table();
        assert_eq!(sizes.upsert("s", "a", true, 100, 30), Some((100, 30)));
        assert_eq!(sizes.upsert("s", "b", true, 80, 40), Some((80, 30)));
    }

    /// A re-asserted size that changes nothing still reports the target,
    /// so the caller can no-op on it.
    #[test]
    fn same_size_reports_the_unchanged_target() {
        let sizes = table();
        sizes.upsert("s", "a", true, 100, 30);
        assert_eq!(sizes.upsert("s", "a", true, 100, 30), Some((100, 30)));
    }

    /// While a remote device is active its own size wins over the locals.
    #[test]
    fn remote_resize_overrides_the_local_minimum() {
        let sizes = table();
        sizes.upsert("s", "a", true, 100, 30);
        sizes.upsert("s", "b", true, 80, 40);
        assert_eq!(sizes.upsert("s", "dev", false, 200, 50), Some((200, 50)));
    }

    /// Releasing the active device hands the size to the local minimum at
    /// once; releasing an unknown device changes nothing.
    #[test]
    fn release_remote_returns_to_the_local_minimum() {
        let sizes = table();
        sizes.upsert("s", "a", true, 100, 30);
        sizes.upsert("s", "dev", false, 200, 50);
        assert_eq!(sizes.release_remote("s", "dev"), Some((100, 30)));
        assert_eq!(sizes.release_remote("s", "dev"), Some((100, 30)));
    }

    /// Disconnecting the active device hands the size to the remaining
    /// local window at once.
    #[test]
    fn removing_the_active_remote_falls_back_to_local() {
        let sizes = table();
        sizes.upsert("s", "a", true, 100, 30);
        sizes.upsert("s", "dev", false, 200, 50);
        let touched = sizes.remove_client("dev");
        assert_eq!(touched, vec![("s".to_string(), Some((100, 30)))]);
    }

    /// With no local window, the remote device leaving keeps the session at
    /// its size. A local resize is recorded without resizing it, and a local
    /// action then restores the local window's size.
    #[test]
    fn remote_gone_keeps_the_size_until_a_local_action() {
        let sizes = table();
        sizes.upsert("s", "dev", false, 60, 40);
        assert_eq!(sizes.release_remote("s", "dev"), None);
        assert_eq!(sizes.upsert("s", "local", true, 31, 50), None);
        assert!(sizes.remote_active("s"), "RemoteGone still reads as remote");
        assert_eq!(sizes.mark_local_active("s"), Some((31, 50)));
        assert!(!sizes.remote_active("s"));
    }

    /// Another remote device still holding the session takes it over at its
    /// own size when the active device lets go.
    #[test]
    fn another_remote_holding_keeps_the_size() {
        let sizes = table();
        sizes.upsert("s", "dev2", false, 150, 40);
        sizes.upsert("s", "dev", false, 200, 50);
        assert_eq!(sizes.release_remote("s", "dev"), Some((150, 40)));
        assert!(sizes.remote_active("s"));
    }

    /// A remote device sizing the session again after it left takes the
    /// size for the remote side, at its own size.
    #[test]
    fn a_returning_remote_takes_the_size_again() {
        let sizes = table();
        sizes.upsert("s", "local", true, 31, 50);
        sizes.upsert("s", "dev", false, 60, 40);
        sizes.release_remote("s", "dev");
        assert_eq!(sizes.upsert("s", "dev", false, 60, 40), Some((60, 40)));
        assert_eq!(sizes.upsert("s", "dev", false, 70, 45), Some((70, 45)));
        assert!(sizes.remote_active("s"));
    }

    /// A second device that never sized the session cannot change it: after
    /// the active device leaves, that device's own departures change nothing.
    #[test]
    fn a_non_active_remote_leaving_changes_nothing() {
        let sizes = table();
        sizes.upsert("s", "local", true, 31, 50);
        sizes.upsert("s", "dev", false, 60, 40);
        assert_eq!(sizes.release_remote("s", "dev"), Some((31, 50)));
        assert_eq!(sizes.release_remote("s", "dev2"), Some((31, 50)));
        assert!(sizes.remove_client("dev2").is_empty());
        assert!(
            !sizes.remote_active("s"),
            "dev2 did not touch the local side"
        );
    }

    /// A detach drops only its own entry; strangers are untouched.
    #[test]
    fn detach_drops_only_its_own_entry() {
        let sizes = table();
        sizes.upsert("s", "a", true, 100, 30);
        sizes.upsert("s", "b", true, 80, 40);
        assert_eq!(
            sizes.remove_from_session("s", "b"),
            Some((100, 30)),
            "only a's size survives"
        );
        assert!(sizes.remove_client("nobody").is_empty());
    }

    /// With no local entry the target is empty: the session keeps its
    /// last size instead of snapping to a default.
    #[test]
    fn no_local_entry_means_keep_the_last_size() {
        let sizes = table();
        assert_eq!(sizes.mark_local_active("fresh"), None);
        sizes.upsert("s", "dev", false, 200, 50);
        sizes.release_remote("s", "dev");
        assert_eq!(sizes.mark_local_active("s"), None);
    }

    /// Local input while a device owns the size flips back to local.
    #[test]
    fn local_activity_reclaims_the_size_from_remote() {
        let sizes = table();
        sizes.upsert("s", "a", true, 100, 30);
        sizes.upsert("s", "dev", false, 200, 50);
        assert_eq!(sizes.mark_local_active("s"), Some((100, 30)));
    }
}
