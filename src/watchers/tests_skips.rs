//! Skip-recording tests for watch triggers: every event that matches the
//! filename filter and event kinds but does not start the graph writes one
//! `note` event; a skipped event never opens the debounce window; a missing
//! dot-file whose parent exists is a file target.
use super::*;
use crate::domain::graphs::GraphRunStatus;

fn skip_test_db() -> (tempfile::TempDir, Arc<Database>) {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::new(&dir.path().join("test.db")).unwrap());
    (dir, db)
}

fn skip_test_engine(db: &Arc<Database>) -> Arc<GraphEngine> {
    Arc::new(GraphEngine::new(
        Arc::clone(db),
        Arc::new(crate::application::notification_service::DefaultNotificationService),
    ))
}

fn skip_watch_graph(id: &str) -> Graph {
    Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        infra_node_id: None,
        id: id.to_string(),
        name: format!("{id} name"),
        description: None,
        workdir: "/tmp/watch-skip-test".to_string(),
        status: GraphStatus::Draft,
        trigger: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        require_spec_type: false,
        spec_review_mode: Default::default(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

fn skip_note_messages(db: &Database, graph_id: &str) -> Vec<String> {
    db.list_graph_events(graph_id, None, None, Some(&["note".to_string()]), 200)
        .unwrap()
        .into_iter()
        .map(|row| row.message)
        .collect()
}

/// Insert `graph`, fire once, return whether the engine accepted the launch.
fn fire_once(db: &Arc<Database>, graph: &Graph, path: &str, evt: &str) -> bool {
    let engine = skip_test_engine(db);
    db.insert_graph(graph).unwrap();
    fire_watch_graph(
        graph.id.clone(),
        db,
        engine,
        &Arc::new(AtomicBool::new(false)),
        path,
        evt,
    )
}

#[tokio::test]
async fn skip_reason_disabled() {
    let (_dir, db) = skip_test_db();
    let mut graph = skip_watch_graph("disabled-skip-graph");
    graph.enabled = false;
    assert!(!fire_once(&db, &graph, "/tmp/a.md", "modify"));
    assert_eq!(
        skip_note_messages(&db, "disabled-skip-graph"),
        vec!["watch trigger skipped: graph is disabled (modify on /tmp/a.md)".to_string()]
    );
}

#[tokio::test]
async fn skip_reason_expired() {
    let (_dir, db) = skip_test_db();
    let mut graph = skip_watch_graph("expired-skip-graph");
    graph.expires_at = Some(chrono::Utc::now() - chrono::Duration::minutes(1));
    assert!(!fire_once(&db, &graph, "/tmp/b.md", "create"));
    assert_eq!(
        skip_note_messages(&db, "expired-skip-graph"),
        vec!["watch trigger skipped: graph trigger expired (create on /tmp/b.md)".to_string()]
    );
}

#[tokio::test]
async fn skip_reason_status_not_fireable() {
    let (_dir, db) = skip_test_db();
    let engine = skip_test_engine(&db);
    for (status, reason) in [
        (GraphStatus::Running, "graph is running"),
        (GraphStatus::Pausing, "graph is pausing"),
        (GraphStatus::Paused, "graph is paused"),
    ] {
        let id = format!("status-skip-{}", reason.replace(' ', "-"));
        let mut graph = skip_watch_graph(&id);
        graph.status = status;
        db.insert_graph(&graph).unwrap();
        assert!(
            !fire_watch_graph(
                id.clone(),
                &db,
                Arc::clone(&engine),
                &Arc::new(AtomicBool::new(false)),
                "/x/.listo",
                "modify"
            ),
            "{reason} must not launch"
        );
        assert_eq!(
            skip_note_messages(&db, &id),
            vec![format!(
                "watch trigger skipped: {reason} (modify on /x/.listo)"
            )],
            "exact string for {reason}"
        );
    }
}

#[tokio::test]
async fn skip_reason_in_flight_run() {
    let (_dir, db) = skip_test_db();
    let graph = skip_watch_graph("in-flight-skip-graph");
    db.insert_graph(&graph).unwrap();
    db.insert_graph_spec(&crate::domain::graphs::GraphSpec {
        intent: None,
        id: "spec-a".to_string(),
        graph_id: Some(graph.id.clone()),
        name: "Spec A".to_string(),
        description: None,
        position: 1,
        parallelizable: false,
        status: crate::domain::graphs::GraphSpecStatus::Running,
        started_at: None,
        completed_at: None,
        spec_start_head: None,
        spec_start_dirty: None,
        spec_end_dirty: None,
        spec_end_dirty_paths: None,
        spec_committed_head: None,
        workdir: None,
        completed_via: None,
        completed_via_reason: None,
        completed_via_at: None,
        spec_type: None,
        spec_scope: None,
        spec_code: None,
        review_state: crate::domain::graphs::SpecReviewState::Approved,
        review_findings: None,
        created_by_session: None,
    })
    .unwrap();
    db.insert_graph_node(&crate::domain::graphs::GraphNode {
        id: "node-a".to_string(),
        spec_id: Some("spec-a".to_string()),
        graph_id: None,
        name: "node a".to_string(),
        kind: crate::domain::graphs::GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    db.insert_graph_run(&crate::domain::graphs::GraphNodeRun {
        id: "run-live".to_string(),
        graph_id: graph.id.clone(),
        spec_id: "spec-a".to_string(),
        node_id: "node-a".to_string(),
        status: GraphRunStatus::Running,
        input: None,
        output: None,
        started_at: chrono::Utc::now(),
        completed_at: None,
        iteration: 1,
        pid: None,
        boot_id: None,
        session_id: None,
        executed_platform: None,
        executed_model: None,
    })
    .unwrap();
    let engine = skip_test_engine(&db);
    assert!(!fire_watch_graph(
        graph.id.clone(),
        &db,
        engine,
        &Arc::new(AtomicBool::new(false)),
        "/tmp/c.md",
        "modify"
    ));
    assert_eq!(
        skip_note_messages(&db, &graph.id),
        vec!["watch trigger skipped: a run is already in flight (modify on /tmp/c.md)".to_string()]
    );
}

#[tokio::test]
async fn skip_reason_missing_graph() {
    let (_dir, db) = skip_test_db();
    let engine = skip_test_engine(&db);
    assert!(!fire_watch_graph(
        "missing-skip-graph".to_string(),
        &db,
        engine,
        &Arc::new(AtomicBool::new(false)),
        "/tmp/watched.md",
        "modify",
    ));
    assert_eq!(
        skip_note_messages(&db, "missing-skip-graph"),
        vec![
            "watch trigger skipped: graph no longer exists (modify on /tmp/watched.md)".to_string()
        ]
    );
}

/// A real database failure in `get_graph` records the lookup-failed reason
/// carrying the underlying error, and never opens the debounce window.
#[tokio::test]
async fn skip_reason_lookup_failed() {
    let (dir, db) = skip_test_db();
    // Break `get_graph` through a second connection: dropping the `graphs`
    // table makes its `prepare` fail, while `graph_events` still accepts
    // the skip record.
    {
        let conn = rusqlite::Connection::open(dir.path().join("test.db")).unwrap();
        conn.execute("DROP TABLE graphs", []).unwrap();
    }
    let engine = skip_test_engine(&db);
    assert!(!fire_watch_graph(
        "lookup-failed-graph".to_string(),
        &db,
        engine,
        &Arc::new(AtomicBool::new(false)),
        "/x/.listo",
        "modify",
    ));
    let messages = skip_note_messages(&db, "lookup-failed-graph");
    assert_eq!(messages.len(), 1);
    assert!(
        messages[0].starts_with("watch trigger skipped: graph lookup failed: "),
        "unexpected message: {}",
        messages[0]
    );
    assert!(
        messages[0].contains("graphs") && messages[0].ends_with(" (modify on /x/.listo)"),
        "unexpected message: {}",
        messages[0]
    );
}

/// The checks run in order and the first that applies gives the reason:
/// disabled beats expired, expired beats a non-fireable status.
#[tokio::test]
async fn skip_reason_check_order_first_match_wins() {
    let (_dir, db) = skip_test_db();
    let engine = skip_test_engine(&db);
    let mut disabled_expired = skip_watch_graph("order-disabled-expired");
    disabled_expired.enabled = false;
    disabled_expired.expires_at = Some(chrono::Utc::now() - chrono::Duration::minutes(1));
    db.insert_graph(&disabled_expired).unwrap();
    let mut expired_paused = skip_watch_graph("order-expired-paused");
    expired_paused.status = GraphStatus::Paused;
    expired_paused.expires_at = Some(chrono::Utc::now() - chrono::Duration::minutes(1));
    db.insert_graph(&expired_paused).unwrap();
    assert!(!fire_watch_graph(
        disabled_expired.id.clone(),
        &db,
        Arc::clone(&engine),
        &Arc::new(AtomicBool::new(false)),
        "/tmp/o.md",
        "modify"
    ));
    assert!(!fire_watch_graph(
        expired_paused.id.clone(),
        &db,
        Arc::clone(&engine),
        &Arc::new(AtomicBool::new(false)),
        "/tmp/o.md",
        "modify"
    ));
    assert_eq!(
        skip_note_messages(&db, &disabled_expired.id),
        vec!["watch trigger skipped: graph is disabled (modify on /tmp/o.md)".to_string()]
    );
    assert_eq!(
        skip_note_messages(&db, &expired_paused.id),
        vec!["watch trigger skipped: graph trigger expired (modify on /tmp/o.md)".to_string()]
    );
}

/// An event that starts the graph returns true and writes no skip event.
#[tokio::test]
async fn accepted_launch_returns_true_and_writes_no_note() {
    let (_dir, db) = skip_test_db();
    let graph = skip_watch_graph("accepted-launch-graph");
    db.insert_graph(&graph).unwrap();
    let engine = skip_test_engine(&db);
    assert!(fire_watch_graph(
        graph.id.clone(),
        &db,
        engine,
        &Arc::new(AtomicBool::new(false)),
        "/tmp/watched.md",
        "modify"
    ));
    assert!(
        skip_note_messages(&db, &graph.id).is_empty(),
        "an accepted launch must not record a skip event"
    );
}

#[test]
fn skip_message_carries_event_kind_and_path() {
    let (_dir, db) = skip_test_db();
    record_watch_skip(
        &db,
        "g2",
        "Graph Two",
        "/tmp/proj",
        "graph is paused",
        "create",
        "/x/.listo",
    );
    let rows = db
        .list_graph_events("g2", None, None, Some(&["note".to_string()]), 200)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, "note");
    assert_eq!(
        rows[0].message,
        "watch trigger skipped: graph is paused (create on /x/.listo)"
    );
}

fn debounce_test_target(db: &Arc<Database>, graph_id: &str) -> FireTarget {
    FireTarget::Graph {
        graph_id: graph_id.to_string(),
        db: Arc::clone(db),
        graph_engine: skip_test_engine(db),
        deferred_pending: Arc::new(AtomicBool::new(false)),
    }
}

fn modify_event(path: &str) -> Event {
    Event {
        kind: EventKind::Modify(notify::event::ModifyKind::Data(
            notify::event::DataChange::Any,
        )),
        paths: vec![PathBuf::from(path)],
        attrs: Default::default(),
    }
}

/// An event inside the window records the debounce reason and leaves the
/// timestamp untouched, so it never consumes the window.
#[tokio::test]
async fn debounce_window_skip_records_and_keeps_timestamp() {
    let (_dir, db) = skip_test_db();
    let graph = skip_watch_graph("debounce-skip-graph");
    db.insert_graph(&graph).unwrap();
    let t0 = Instant::now();
    let last_trigger: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(Some(t0)));
    let target = debounce_test_target(&db, &graph.id);
    let rt = tokio::runtime::Handle::current();
    handle_notify_event(
        Ok(modify_event("/tmp/watched.md")),
        &[WatchEvent::Modify],
        None,
        60,
        &last_trigger,
        &target,
        &rt,
    );
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(*last_trigger.lock().await, Some(t0));
    assert_eq!(
        skip_note_messages(&db, &graph.id),
        vec![
            "watch trigger skipped: debounce window (60 s) (modify on /tmp/watched.md)".to_string()
        ]
    );
}

/// A skipped event (here: unknown graph) must not open the window: the
/// timestamp stays `None` and the skip records its own reason.
#[tokio::test]
async fn skipped_event_does_not_open_debounce_window() {
    let (_dir, db) = skip_test_db();
    let last_trigger: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let target = debounce_test_target(&db, "missing-debounce-graph");
    let rt = tokio::runtime::Handle::current();
    handle_notify_event(
        Ok(modify_event("/tmp/watched.md")),
        &[WatchEvent::Modify],
        None,
        60,
        &last_trigger,
        &target,
        &rt,
    );
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(*last_trigger.lock().await, None);
    assert_eq!(
        skip_note_messages(&db, "missing-debounce-graph"),
        vec![
            "watch trigger skipped: graph no longer exists (modify on /tmp/watched.md)".to_string()
        ]
    );
}

#[test]
fn dotfile_missing_with_existing_parent_is_file_target() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join(".listo-para-ensamblar");
    assert!(!missing.exists());
    let target = resolve_watch_target(missing.to_str().unwrap());
    assert_eq!(target.path, dir.path().to_path_buf());
    assert_eq!(target.file_filter.as_deref(), Some(".listo-para-ensamblar"));
}

#[test]
fn dotfile_present_on_disk_is_file_target() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(".listo-para-ensamblar");
    std::fs::write(&file, "ready").unwrap();
    let target = resolve_watch_target(file.to_str().unwrap());
    assert_eq!(target.path, dir.path().to_path_buf());
    assert_eq!(target.file_filter.as_deref(), Some(".listo-para-ensamblar"));
}

#[test]
fn missing_path_with_extension_keeps_file_target() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("output.txt");
    assert!(!missing.exists());
    let target = resolve_watch_target(missing.to_str().unwrap());
    assert_eq!(target.path, dir.path().to_path_buf());
    assert_eq!(target.file_filter.as_deref(), Some("output.txt"));
}

#[test]
fn missing_path_without_leading_dot_keeps_directory_target() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("inbox");
    assert!(!missing.exists());
    let target = resolve_watch_target(missing.to_str().unwrap());
    assert_eq!(target.path, missing);
    assert!(target.file_filter.is_none());
}

#[test]
fn dotfile_with_missing_parent_keeps_directory_target() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("gone").join(".listo");
    assert!(!missing.parent().unwrap().exists());
    let target = resolve_watch_target(missing.to_str().unwrap());
    assert_eq!(target.path, missing);
    assert!(target.file_filter.is_none());
}

/// A watcher that cannot start records a `note` event and returns `Err`.
#[tokio::test]
async fn could_not_start_records_note_event() {
    let (_dir, db) = skip_test_db();
    let notif: Arc<dyn crate::application::notification_service::NotificationService> =
        Arc::new(crate::application::notification_service::DefaultNotificationService);
    let engine = WatcherEngine::new(
        Arc::clone(&db),
        Arc::new(crate::executor::Executor::new(
            Arc::clone(&db),
            Arc::clone(&notif),
        )),
        Arc::new(crate::graph_engine::GraphEngine::new(
            Arc::clone(&db),
            notif,
        )),
    );
    let mut graph = skip_watch_graph("cannot-start-graph");
    graph.trigger = Some(Trigger::Watch {
        path: "/definitely-missing-dir-xyz-123/sub".to_string(),
        events: vec![WatchEvent::Modify],
        debounce_seconds: 2,
        recursive: false,
    });
    db.insert_graph(&graph).unwrap();
    let result = engine.start_graph_watcher(&graph).await;
    assert!(result.is_err(), "watching a missing directory must fail");
    let messages = skip_note_messages(&db, &graph.id);
    assert_eq!(messages.len(), 1);
    assert!(
        messages[0].starts_with("watch trigger could not start: "),
        "unexpected message: {}",
        messages[0]
    );
}
