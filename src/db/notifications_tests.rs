use chrono::{Duration, Utc};

use super::*;

fn test_db() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Database::new(&dir.path().join("test.db")).expect("database");
    (dir, db)
}

fn new_row(kind: &str, title: &str) -> NewNotification {
    NewNotification {
        kind: kind.to_string(),
        title: title.to_string(),
        body: "body".to_string(),
        graph_id: Some("graph-1".to_string()),
        session_id: None,
        file_id: None,
    }
}

#[test]
fn a_stored_notification_lists_newest_first_and_counts_unread() {
    let (_dir, db) = test_db();
    let first = db
        .insert_notification(&new_row("graph_completed", "a"))
        .unwrap();
    let second = db
        .insert_notification(&new_row("graph_failed", "b"))
        .unwrap();
    let page = db.list_notifications_page(None).unwrap();
    assert_eq!(page.items.len(), 2);
    assert_eq!(page.items[0].id, second.id);
    assert_eq!(page.items[1].id, first.id);
    assert!(!page.more);
    assert_eq!(db.unread_notification_count().unwrap(), 2);
}

#[test]
fn paging_returns_fifty_then_the_rest_with_more_flag() {
    let (_dir, db) = test_db();
    for i in 0..(PAGE_SIZE + 3) {
        db.insert_notification(&new_row("graph_completed", &format!("n{i}")))
            .unwrap();
    }
    let first = db.list_notifications_page(None).unwrap();
    assert_eq!(first.items.len(), PAGE_SIZE);
    assert!(first.more);
    let last_id = first.items.last().unwrap().id;
    let second = db.list_notifications_page(Some(last_id)).unwrap();
    assert_eq!(second.items.len(), 3);
    assert!(!second.more);
    assert!(second.items.iter().all(|row| row.id < last_id));
}

#[test]
fn marking_one_and_all_read_updates_the_unread_count() {
    let (_dir, db) = test_db();
    let a = db
        .insert_notification(&new_row("graph_completed", "a"))
        .unwrap();
    db.insert_notification(&new_row("graph_blocked", "b"))
        .unwrap();
    db.insert_notification(&new_row("graph_approval", "c"))
        .unwrap();
    let marked = db.mark_notification_read(a.id).unwrap().expect("row");
    assert!(marked.read_at.is_some());
    assert_eq!(db.unread_notification_count().unwrap(), 2);
    assert!(db.mark_notification_read(9999).unwrap().is_none());
    assert_eq!(db.mark_all_notifications_read().unwrap(), 2);
    assert_eq!(db.unread_notification_count().unwrap(), 0);
}

#[test]
fn prune_removes_only_rows_older_than_thirty_days() {
    let (_dir, db) = test_db();
    db.insert_notification(&new_row("graph_completed", "fresh"))
        .unwrap();
    let now = Utc::now();
    let removed = db
        .prune_notifications_older_than(30, now + Duration::days(31))
        .unwrap();
    assert_eq!(removed, 1);
    assert!(db.list_notifications_page(None).unwrap().items.is_empty());
    db.insert_notification(&new_row("graph_completed", "kept"))
        .unwrap();
    assert_eq!(db.prune_notifications_older_than(30, now).unwrap(), 0);
}

#[test]
fn a_real_v12_database_keeps_its_rows_and_gains_the_table() {
    use crate::application::ports::StateRepository;
    use crate::db::push_subscriptions::PushSubscription;
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("test.db");
    {
        // Shape a v12 database: existing data, no notifications table, stamp 12.
        let db = Database::new(&path).expect("database");
        db.upsert_push_subscription(&PushSubscription {
            device_id: "dev-1".to_string(),
            endpoint: "https://fcm.googleapis.com/x".to_string(),
            p256dh: vec![0x04; 65],
            auth: vec![0x07; 16],
        })
        .unwrap();
        db.conn
            .lock()
            .unwrap()
            .execute_batch("DROP TABLE notifications")
            .unwrap();
        db.set_state("schema_version", "12").unwrap();
    }
    let db = Database::new(&path).expect("reopened");
    assert_eq!(db.list_push_subscriptions().unwrap().len(), 1, "data kept");
    assert_eq!(
        db.get_state("schema_version").unwrap().as_deref(),
        Some("16")
    );
    let row = db
        .insert_notification(&new_row("graph_completed", "after"))
        .unwrap();
    assert_eq!(db.get_notification(row.id).unwrap(), Some(row));
}

fn stored_body(kind: &str, body: String) -> String {
    let (_dir, db) = test_db();
    let row = db
        .insert_notification(&NewNotification {
            body,
            ..new_row(kind, "t")
        })
        .unwrap();
    assert_eq!(db.get_notification(row.id).unwrap().unwrap().body, row.body);
    row.body
}

#[test]
fn a_body_longer_than_the_limit_is_stored_as_its_first_characters() {
    let long = "x".repeat(1000);
    let stored = stored_body("graph_completed", long.clone());
    assert_eq!(stored.chars().count(), BODY_LIMIT);
    assert_eq!(stored, long[..BODY_LIMIT]);
}

#[test]
fn a_body_at_the_limit_is_stored_unchanged() {
    let body = "y".repeat(BODY_LIMIT);
    assert_eq!(stored_body("graph_failed", body.clone()), body);
}

#[test]
fn a_multi_byte_body_at_the_limit_is_stored_unchanged() {
    let body = "é".repeat(BODY_LIMIT);
    assert_eq!(stored_body("graph_completed", body.clone()), body);
}

#[test]
fn a_blocked_graph_body_is_bounded_like_every_other_kind() {
    let stored = stored_body("graph_blocked", "b".repeat(1000));
    assert_eq!(stored.chars().count(), BODY_LIMIT);
}
