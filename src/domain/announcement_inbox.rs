//! Announcements waiting to be shown in the TUI.
//!
//! The daemon appends each new announcement here when it reads the feed, and
//! the TUI shows the list until the person closes it. The list is kept in the
//! `announcements_pending` state row, so an announcement that arrives while
//! canopy is closed is shown the next time canopy opens.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::application::ports::StateRepository;

/// State row holding the pending announcements as a JSON array.
pub(crate) const PENDING_STATE_KEY: &str = "announcements_pending";

/// Most announcements kept waiting at once; the oldest are dropped first.
pub(crate) const PENDING_CAP: usize = 50;

/// One announcement from the feed, ready to show as plain text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Announcement {
    pub id: String,
    pub title: String,
    pub body: String,
}

impl Announcement {
    /// Build an announcement from feed text, removing every control
    /// character (escape sequences, newlines, tabs) from the title and body.
    pub(crate) fn sanitized(id: &str, title: &str, body: &str) -> Self {
        Self {
            id: id.to_string(),
            title: sanitize(title),
            body: sanitize(body),
        }
    }
}

/// Drop control characters so network text is shown as plain text.
pub(crate) fn sanitize(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// Append `new` after the entries already pending, skipping any id already
/// pending (so an announcement is never listed twice), then drop the oldest
/// entries beyond [`PENDING_CAP`].
pub(crate) fn append_new(
    pending: &mut Vec<Announcement>,
    new: impl IntoIterator<Item = Announcement>,
) {
    for item in new {
        if !pending.iter().any(|queued| queued.id == item.id) {
            pending.push(item);
        }
    }
    if pending.len() > PENDING_CAP {
        let excess = pending.len() - PENDING_CAP;
        pending.drain(..excess);
    }
}

/// Remove the announcements the person has been shown.
pub(crate) fn remove_shown(pending: &mut Vec<Announcement>, shown_ids: &[String]) {
    pending.retain(|item| !shown_ids.contains(&item.id));
}

/// The pending announcements, oldest first. A missing or unreadable row reads
/// as an empty list.
pub(crate) fn load(store: &dyn StateRepository) -> Vec<Announcement> {
    store
        .get_state(PENDING_STATE_KEY)
        .ok()
        .flatten()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

/// Replace the stored pending list.
pub(crate) fn save(store: &dyn StateRepository, pending: &[Announcement]) -> Result<()> {
    let json = serde_json::to_string(pending)?;
    store.set_state(PENDING_STATE_KEY, &json)
}

/// Remove the shown announcements from the stored list, keeping the rest.
pub(crate) fn dismiss(store: &dyn StateRepository, shown_ids: &[String]) -> Result<()> {
    let mut pending = load(store);
    remove_shown(&mut pending, shown_ids);
    save(store, &pending)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use tempfile::tempdir;

    fn item(id: &str) -> Announcement {
        Announcement::sanitized(id, &format!("Title {id}"), &format!("Body {id}"))
    }

    fn test_db() -> (tempfile::TempDir, Database) {
        let dir = tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        (dir, db)
    }

    #[test]
    fn sanitize_strips_escape_sequences_and_newlines() {
        assert_eq!(sanitize("ok\x1b[2J\nnext\tline\r"), "ok[2Jnextline");
        assert_eq!(sanitize("plain text, ünïcode"), "plain text, ünïcode");
    }

    #[test]
    fn sanitized_announcement_has_no_control_characters() {
        let built = Announcement::sanitized("id", "Hi\x07", "line one\nline two\x1b");
        assert_eq!(built.title, "Hi");
        assert_eq!(built.body, "line oneline two");
        assert_eq!(built.id, "id");
    }

    #[test]
    fn append_new_keeps_order_and_caps_at_fifty_dropping_oldest() {
        let mut pending = Vec::new();
        append_new(
            &mut pending,
            (0..PENDING_CAP + 5).map(|i| item(&i.to_string())),
        );

        assert_eq!(pending.len(), PENDING_CAP);
        assert_eq!(pending.first().unwrap().id, "5");
        assert_eq!(pending.last().unwrap().id, format!("{}", PENDING_CAP + 4));
    }

    #[test]
    fn append_new_never_lists_the_same_id_twice() {
        let mut pending = vec![item("a")];
        append_new(&mut pending, vec![item("a"), item("b"), item("b")]);
        let ids: Vec<&str> = pending.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b"]);
    }

    #[test]
    fn remove_shown_keeps_the_announcements_not_shown() {
        let mut pending = vec![item("a"), item("b"), item("c")];
        remove_shown(&mut pending, &["a".to_string(), "c".to_string()]);
        assert_eq!(pending, vec![item("b")]);
    }

    #[test]
    fn save_then_load_round_trips_through_the_state_row() {
        let (_dir, db) = test_db();
        assert!(load(&db).is_empty());

        save(&db, &[item("x"), item("y")]).unwrap();

        assert_eq!(load(&db), vec![item("x"), item("y")]);
    }

    #[test]
    fn dismiss_empties_the_stored_list_when_everything_was_shown() {
        let (_dir, db) = test_db();
        save(&db, &[item("x"), item("y")]).unwrap();

        dismiss(&db, &["x".to_string(), "y".to_string()]).unwrap();

        assert!(load(&db).is_empty());
    }
}
