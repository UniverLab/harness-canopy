use super::*;
use crate::db::Database;
use crate::tui::app::types::App;
use std::sync::Arc;

fn test_app() -> App {
    let path = crate::test_support::temp_db_path();
    let db = Arc::new(Database::new(&path).unwrap());
    let data_dir = tempfile::tempdir().unwrap();
    App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .unwrap()
}

fn item(file_id: &str, name: &str, from: &str, created_at: &str) -> ShelfItem {
    ShelfItem {
        file_id: file_id.to_string(),
        session_id: None,
        name: name.to_string(),
        mime: "image/png".to_string(),
        size: 1024,
        caption: None,
        from_label: from.to_string(),
        created_at: created_at.to_string(),
        seen: false,
        seen_at: None,
        comment_count: 0,
        decision: None,
        damaged: None,
    }
}

#[test]
fn shelf_added_inserts_newest_first_and_raises_the_toast() {
    let mut app = test_app();
    app.note_shelf_added(item(
        "0000000000000001",
        "old.png",
        "host",
        "2026-01-01T10:00:00Z",
    ));
    app.note_shelf_added(item(
        "0000000000000002",
        "new.png",
        "ada",
        "2026-01-01T11:00:00Z",
    ));

    let names: Vec<&str> = app
        .hub
        .shelf
        .items
        .iter()
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(names, vec!["new.png", "old.png"]);
    let toast = app.hub.shelf.toast.clone().expect("arrival toast");
    assert_eq!(toast.text, "📎 new.png — ada");
}

#[test]
fn shelf_added_ignores_a_duplicate_file_id() {
    let mut app = test_app();
    app.note_shelf_added(item(
        "0000000000000001",
        "a.png",
        "host",
        "2026-01-01T10:00:00Z",
    ));
    app.note_shelf_added(item(
        "0000000000000001",
        "a.png",
        "host",
        "2026-01-01T10:00:00Z",
    ));

    assert_eq!(
        app.hub.shelf.items.len(),
        1,
        "the duplicate must be ignored"
    );
}

#[test]
fn shelf_removed_drops_the_item_and_clamps_the_selection() {
    let mut app = test_app();
    app.note_shelf_added(item(
        "0000000000000001",
        "a.png",
        "host",
        "2026-01-01T10:00:00Z",
    ));
    app.note_shelf_added(item(
        "0000000000000002",
        "b.png",
        "host",
        "2026-01-01T11:00:00Z",
    ));
    app.hub.shelf.sel = 1;

    app.note_shelf_removed("0000000000000002");

    assert_eq!(app.hub.shelf.items.len(), 1);
    assert_eq!(app.hub.shelf.sel, 0, "the selection must stay inside");
}

#[test]
fn move_shelf_selection_wraps_and_stays_put_when_empty() {
    let mut app = test_app();
    app.move_shelf_selection(true);
    assert_eq!(app.hub.shelf.sel, 0, "no items: no movement");

    app.note_shelf_added(item(
        "0000000000000001",
        "a.png",
        "host",
        "2026-01-01T10:00:00Z",
    ));
    app.note_shelf_added(item(
        "0000000000000002",
        "b.png",
        "host",
        "2026-01-01T11:00:00Z",
    ));
    app.move_shelf_selection(false);
    assert_eq!(app.hub.shelf.sel, 1, "up from the top wraps to the last");
    app.move_shelf_selection(true);
    assert_eq!(
        app.hub.shelf.sel, 0,
        "down from the bottom wraps to the top"
    );
}

#[test]
fn delete_confirmation_removes_the_selected_item_without_a_client() {
    let mut app = test_app();
    app.note_shelf_added(item(
        "0000000000000001",
        "a.png",
        "host",
        "2026-01-01T10:00:00Z",
    ));
    app.hub.shelf.delete_confirm = true;

    app.delete_shelf_selection();

    assert!(app.hub.shelf.items.is_empty());
    assert!(!app.hub.shelf.delete_confirm, "the confirm flag clears");
}

/// The TTL check the refresh loop runs: a fresh toast stays, an old one
/// goes.
#[test]
fn dismiss_shelf_toast_only_after_the_ttl() {
    let mut app = test_app();
    app.shelf_toast("📎 a.png — host".to_string());
    app.dismiss_shelf_toast();
    assert!(app.hub.shelf.toast.is_some(), "a fresh toast must stay");

    app.hub.shelf.toast.as_mut().unwrap().at -= TOAST_TTL + Duration::from_secs(1);
    app.dismiss_shelf_toast();
    assert!(app.hub.shelf.toast.is_none(), "an expired toast must go");
}

fn session_item(
    file_id: &str,
    session_id: Option<&str>,
    name: &str,
    created_at: &str,
) -> ShelfItem {
    ShelfItem {
        file_id: file_id.to_string(),
        session_id: session_id.map(str::to_string),
        name: name.to_string(),
        mime: "image/png".to_string(),
        size: 1024,
        caption: None,
        from_label: session_id.unwrap_or("host").to_string(),
        created_at: created_at.to_string(),
        seen: false,
        seen_at: None,
        comment_count: 0,
        decision: None,
        damaged: None,
    }
}

#[test]
fn mark_shelf_session_marks_matching_session_including_host() {
    let mut app = test_app();
    app.note_shelf_added(session_item(
        "0000000000000001",
        None,
        "host1.png",
        "2026-01-01T10:00:00Z",
    ));
    app.note_shelf_added(session_item(
        "0000000000000002",
        Some("sess-a"),
        "a1.png",
        "2026-01-01T11:00:00Z",
    ));
    app.note_shelf_added(session_item(
        "0000000000000003",
        None,
        "host2.png",
        "2026-01-01T12:00:00Z",
    ));
    app.note_shelf_added(session_item(
        "0000000000000004",
        Some("sess-a"),
        "a2.png",
        "2026-01-01T13:00:00Z",
    ));

    // sel = 0 is a2.png (sess-a)
    app.mark_shelf_session();
    assert_eq!(app.hub.shelf.marked.len(), 2);
    assert!(app.hub.shelf.marked.contains("0000000000000002"));
    assert!(app.hub.shelf.marked.contains("0000000000000004"));

    // sel = 1 is host2.png (None); adds both host files
    app.hub.shelf.marked.clear();
    app.hub.shelf.sel = 1;
    app.mark_shelf_session();
    assert_eq!(app.hub.shelf.marked.len(), 2);
    assert!(app.hub.shelf.marked.contains("0000000000000001"));
    assert!(app.hub.shelf.marked.contains("0000000000000003"));
}

#[test]
fn multi_delete_removes_all_marked_items_and_clears_marks() {
    let mut app = test_app();
    app.note_shelf_added(session_item(
        "0000000000000001",
        Some("sess-a"),
        "a1.png",
        "2026-01-01T10:00:00Z",
    ));
    app.note_shelf_added(session_item(
        "0000000000000002",
        Some("sess-b"),
        "b1.png",
        "2026-01-01T11:00:00Z",
    ));
    app.note_shelf_added(session_item(
        "0000000000000003",
        Some("sess-a"),
        "a2.png",
        "2026-01-01T12:00:00Z",
    ));
    // Toggle a2.png (sel=0) on, then off, then on, plus a1.png (sel=2)
    app.toggle_shelf_mark();
    assert!(app.hub.shelf.marked.contains("0000000000000003"));
    app.toggle_shelf_mark();
    assert!(!app.hub.shelf.marked.contains("0000000000000003"));
    app.toggle_shelf_mark();
    app.hub.shelf.sel = 2;
    app.toggle_shelf_mark();
    app.hub.shelf.delete_confirm = true;

    app.delete_shelf_selection();

    assert!(!app.hub.shelf.delete_confirm);
    assert!(app.hub.shelf.marked.is_empty());
    let remaining: Vec<&str> = app
        .hub
        .shelf
        .items
        .iter()
        .map(|i| i.file_id.as_str())
        .collect();
    assert_eq!(remaining, vec!["0000000000000002"]);
}

#[test]
fn shelf_removed_and_replace_clear_stale_marks() {
    let mut app = test_app();
    app.note_shelf_added(item(
        "0000000000000001",
        "a.png",
        "host",
        "2026-01-01T10:00:00Z",
    ));
    app.note_shelf_added(item(
        "0000000000000002",
        "b.png",
        "host",
        "2026-01-01T11:00:00Z",
    ));
    app.hub.shelf.marked.insert("0000000000000001".to_string());
    app.hub.shelf.marked.insert("0000000000000002".to_string());

    app.note_shelf_removed("0000000000000002");
    assert!(!app.hub.shelf.marked.contains("0000000000000002"));
    assert!(app.hub.shelf.marked.contains("0000000000000001"));

    app.replace_shelf_items(vec![]);
    assert!(app.hub.shelf.marked.is_empty());
}

#[test]
fn filter_cycle_and_matching_subsets() {
    let mut app = test_app();
    let mut unseen = item("0000000000000001", "u.png", "host", "2026-01-01T12:00:00Z");
    unseen.seen = false;
    let mut changes = item("0000000000000002", "c.png", "host", "2026-01-01T11:00:00Z");
    changes.seen = true;
    changes.decision = Some("changes_requested".to_string());
    let mut approved = item("0000000000000003", "a.png", "host", "2026-01-01T10:00:00Z");
    approved.seen = true;
    approved.decision = Some("approved".to_string());
    app.hub.shelf.items = vec![unseen, changes, approved];

    assert_eq!(app.filtered_shelf_items().len(), 3);
    app.cycle_shelf_filter();
    assert_eq!(app.hub.shelf.filter, ShelfFilter::Unseen);
    let names: Vec<&str> = app
        .filtered_shelf_items()
        .into_iter()
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(names, vec!["u.png"]);

    app.cycle_shelf_filter();
    assert_eq!(app.hub.shelf.filter, ShelfFilter::Changes);
    let names: Vec<&str> = app
        .filtered_shelf_items()
        .into_iter()
        .map(|i| i.name.as_str())
        .collect();
    assert_eq!(names, vec!["c.png"]);

    app.cycle_shelf_filter();
    assert_eq!(app.hub.shelf.filter, ShelfFilter::All);
    assert_eq!(app.filtered_shelf_items().len(), 3);
}

#[test]
fn approve_confirm_and_repress_clear_decision() {
    let mut app = test_app();
    app.hub.shelf.items = vec![item(
        "0000000000000001",
        "a.png",
        "host",
        "2026-01-01T10:00:00Z",
    )];

    app.press_shelf_approve();
    assert!(app.hub.shelf.approve_confirm);
    assert_eq!(app.hub.shelf.items[0].decision, None);

    app.confirm_shelf_approve();
    assert!(!app.hub.shelf.approve_confirm);
    assert_eq!(app.hub.shelf.items[0].decision.as_deref(), Some("approved"));

    app.press_shelf_approve();
    assert!(!app.hub.shelf.approve_confirm);
    assert_eq!(app.hub.shelf.items[0].decision, None);
}

#[test]
fn request_changes_saves_comment_and_decision_and_validates_timestamp() {
    let mut app = test_app();
    let mut video = item(
        "0000000000000001",
        "clip.mp4",
        "host",
        "2026-01-01T10:00:00Z",
    );
    video.mime = "video/mp4".to_string();
    app.hub.shelf.items = vec![video];

    app.press_shelf_changes();
    assert!(app.hub.shelf.comment_box.as_ref().unwrap().decide_on_send);

    // Empty body is rejected.
    app.submit_shelf_comment();
    assert!(app.hub.shelf.comment_box.as_ref().unwrap().err.is_some());

    // Bad timestamp is rejected with short message.
    let cbox = app.hub.shelf.comment_box.as_mut().unwrap();
    cbox.buf = "Trim intro\nplease".to_string();
    cbox.media_time = "1:99".to_string();
    app.submit_shelf_comment();
    assert_eq!(
        app.hub.shelf.comment_box.as_ref().unwrap().err.as_deref(),
        Some("Use ss, m:ss, or h:mm:ss")
    );
    assert_eq!(app.hub.shelf.items[0].decision, None);

    // Valid timestamp saves both comment and decision.
    app.hub.shelf.comment_box.as_mut().unwrap().media_time = "1:05".to_string();
    app.submit_shelf_comment();
    assert!(app.hub.shelf.comment_box.is_none());
    assert_eq!(
        app.hub.shelf.items[0].decision.as_deref(),
        Some("changes_requested")
    );
    assert_eq!(app.hub.shelf.items[0].comment_count, 1);
    let comments = app.selected_shelf_comments();
    assert_eq!(comments.len(), 1);
    assert_eq!(comments[0].media_sec, Some(65));
    assert_eq!(comments[0].body, "Trim intro\nplease");

    // Re-pressing `r` clears the decision without opening the box.
    app.press_shelf_changes();
    assert!(app.hub.shelf.comment_box.is_none());
    assert_eq!(app.hub.shelf.items[0].decision, None);
}

#[test]
fn empty_shelf_review_actions_are_no_ops() {
    let mut app = test_app();
    app.cycle_shelf_filter();
    assert_eq!(app.hub.shelf.filter, ShelfFilter::Unseen);
    app.open_shelf_comment_box(false);
    assert!(app.hub.shelf.comment_box.is_none());
    app.press_shelf_approve();
    assert!(!app.hub.shelf.approve_confirm);
    app.press_shelf_changes();
    assert!(app.hub.shelf.comment_box.is_none());
    app.mark_selected_shelf_seen();
    assert_eq!(app.unseen_shelf_count(), 0);
}

#[test]
fn note_shelf_removed_clears_active_modals_for_removed_selection() {
    let mut app = test_app();
    app.hub.shelf.items = vec![
        item("0000000000000001", "a.png", "host", "2026-01-01T11:00:00Z"),
        item("0000000000000002", "b.png", "host", "2026-01-01T10:00:00Z"),
    ];
    app.hub.shelf.approve_confirm = true;
    app.hub.shelf.delete_confirm = true;
    app.open_shelf_comment_box(true);

    // Removing a different item keeps the modal targeting the selected item.
    app.note_shelf_removed("0000000000000002");
    assert!(app.hub.shelf.approve_confirm);
    assert!(app.hub.shelf.delete_confirm);
    assert!(app.hub.shelf.comment_box.is_some());

    // Removing the selected item disarms modals so confirmation cannot hit another file.
    app.note_shelf_removed("0000000000000001");
    assert!(!app.hub.shelf.approve_confirm);
    assert!(!app.hub.shelf.delete_confirm);
    assert!(app.hub.shelf.comment_box.is_none());
}

#[test]
fn note_shelf_removed_disarms_delete_confirm_when_only_marked_item_disappears() {
    let mut app = test_app();
    app.hub.shelf.items = vec![
        item("0000000000000001", "a.png", "host", "2026-01-01T11:00:00Z"),
        item("0000000000000002", "b.png", "host", "2026-01-01T10:00:00Z"),
    ];
    app.hub.shelf.marked.insert("0000000000000002".to_string());
    app.hub.shelf.delete_confirm = true;

    app.note_shelf_removed("0000000000000002");
    assert!(app.hub.shelf.marked.is_empty());
    assert!(!app.hub.shelf.delete_confirm);
}

#[test]
fn replace_shelf_items_prunes_removed_and_changed_comment_caches() {
    let mut app = test_app();
    let mut keep = item(
        "0000000000000001",
        "keep.png",
        "host",
        "2026-01-01T11:00:00Z",
    );
    keep.comment_count = 1;
    let mut changed = item(
        "0000000000000002",
        "changed.png",
        "host",
        "2026-01-01T10:00:00Z",
    );
    changed.comment_count = 2;
    let comment = |id: i64, fid: &str| ShelfComment {
        id,
        file_id: fid.to_string(),
        body: "note".to_string(),
        media_sec: None,
        created_at: "2026-01-01T12:00:00Z".to_string(),
        origin: "hub".to_string(),
    };
    app.hub.shelf.comments_by_file.insert(
        "0000000000000001".to_string(),
        vec![comment(1, "0000000000000001")],
    );
    app.hub.shelf.comments_by_file.insert(
        "0000000000000002".to_string(),
        vec![comment(2, "0000000000000002")],
    );
    app.hub.shelf.comments_by_file.insert(
        "0000000000000003".to_string(),
        vec![comment(3, "0000000000000003")],
    );

    app.replace_shelf_items(vec![keep, changed]);
    assert!(app
        .hub
        .shelf
        .comments_by_file
        .contains_key("0000000000000001"));
    assert!(!app
        .hub
        .shelf
        .comments_by_file
        .contains_key("0000000000000002"));
    assert!(!app
        .hub
        .shelf
        .comments_by_file
        .contains_key("0000000000000003"));
}
