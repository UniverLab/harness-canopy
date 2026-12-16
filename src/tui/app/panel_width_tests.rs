//! Panel-width persistence seams: the reload guard, the save flag, and the
//! retry throttle. Every test drives the seams with a closure — no test
//! reads the real config file or contacts a daemon.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::types::App;

fn test_app() -> App {
    let db = Arc::new(
        crate::db::Database::new(&crate::test_support::temp_db_path()).expect("create test db"),
    );
    let data_dir = tempfile::tempdir().expect("create data dir");
    App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app")
}

#[test]
fn file_revision_matching_last_loaded_width_changes_nothing() {
    let mut app = test_app();
    app.activity_panel_user_width = Some(60);
    app.activity_panel_file_width = 40;
    app.activity_panel_width_unsaved = false;

    app.apply_file_activity_panel_width(40);

    assert_eq!(app.activity_panel_user_width, Some(60));
    assert_eq!(app.activity_panel_file_width, 40);
}

#[test]
fn file_revision_without_local_edit_applies() {
    let mut app = test_app();
    app.activity_panel_user_width = Some(60);
    app.activity_panel_file_width = 40;
    app.activity_panel_width_unsaved = false;

    app.apply_file_activity_panel_width(50);

    assert_eq!(app.activity_panel_user_width, Some(50));
    assert_eq!(app.activity_panel_file_width, 50);
}

#[test]
fn file_revision_zero_clears_to_automatic() {
    let mut app = test_app();
    app.activity_panel_user_width = Some(50);
    app.activity_panel_file_width = 50;
    app.activity_panel_width_unsaved = false;

    app.apply_file_activity_panel_width(0);

    assert_eq!(app.activity_panel_user_width, None);
    assert_eq!(app.activity_panel_file_width, 0);
}

#[test]
fn unsaved_drag_survives_newer_file_revision_and_retries() {
    let mut app = test_app();
    app.activity_panel_user_width = Some(60);
    app.activity_panel_file_width = 40;
    app.activity_panel_width_unsaved = true;

    app.apply_file_activity_panel_width(50);

    assert_eq!(app.activity_panel_user_width, Some(60));
    assert!(app.activity_panel_width_unsaved);
    assert_eq!(app.activity_panel_file_width, 50);

    let saved = RefCell::new(Vec::new());
    app.retry_unsaved_activity_panel_width(Instant::now(), &|w| {
        saved.borrow_mut().push(w);
        true
    });
    assert_eq!(*saved.borrow(), vec![60]);
    assert!(!app.activity_panel_width_unsaved);
    assert_eq!(app.activity_panel_file_width, 60);
}

#[test]
fn save_result_drives_unsaved_flag_and_file_width() {
    let mut app = test_app();
    app.activity_panel_user_width = Some(70);
    app.activity_panel_file_width = 40;
    app.activity_panel_width_unsaved = true;

    assert!(!app.save_activity_panel_width_with(70, &|_| false, false));
    assert!(app.activity_panel_width_unsaved);
    assert_eq!(app.activity_panel_file_width, 40);

    assert!(app.save_activity_panel_width_with(70, &|_| true, false));
    assert!(!app.activity_panel_width_unsaved);
    assert_eq!(app.activity_panel_file_width, 70);
}

#[test]
fn retry_runs_at_most_once_per_ten_seconds() {
    let mut app = test_app();
    app.activity_panel_user_width = Some(60);
    app.activity_panel_file_width = 40;
    app.activity_panel_width_unsaved = true;

    let calls = RefCell::new(0u32);
    let caller = |_: u16| {
        *calls.borrow_mut() += 1;
        false
    };
    let t = Instant::now();
    app.retry_unsaved_activity_panel_width(t, &caller);
    app.retry_unsaved_activity_panel_width(t + Duration::from_secs(5), &caller);
    app.retry_unsaved_activity_panel_width(t + Duration::from_secs(11), &caller);

    assert_eq!(*calls.borrow(), 2);
}

#[test]
fn retry_banners_at_most_once_per_sixty_seconds() {
    let mut app = test_app();
    app.activity_panel_user_width = Some(60);
    app.activity_panel_file_width = 40;
    app.activity_panel_width_unsaved = true;

    let t = Instant::now();
    app.retry_unsaved_activity_panel_width(t, &|_| false);
    assert!(app.graph_action_message.is_some());

    app.graph_action_message = None;
    app.retry_unsaved_activity_panel_width(t + Duration::from_secs(11), &|_| false);
    assert!(app.graph_action_message.is_none());

    app.retry_unsaved_activity_panel_width(t + Duration::from_secs(70), &|_| false);
    assert!(app.graph_action_message.is_some());
}
