//! Part 33 of `endpoint_tests`: the calendar smoke and the session-open
//! refusal and yolo-resume guards. Split out of part 17 to keep each file
//! under the 800-code-line cap.
use super::*;
use serde_json::json;

#[tokio::test]
async fn calendar_all_eight_actions_smoke() {
    let (_dir, _db, handler) = endpoint_test_handler();

    let created_ev = call_resource_action_value(
        &handler,
        "calendar",
        "create_event",
        json!({
            "title": "Design review",
            "at": "2026-11-27T14:00:00Z",
            "recurrence": "weekly",
            "lead_minutes": 15
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&created_ev), "{}", text(&created_ev));
    let ev_json: serde_json::Value = serde_json::from_str(&raw_text(&created_ev)).unwrap();
    let ev_id = ev_json["id"].as_str().unwrap().to_string();

    let listed_ev = call_resource_action_value(
        &handler,
        "calendar",
        "list_events",
        json!({ "include_dismissed": false }),
    )
    .await
    .unwrap();
    assert!(!is_err(&listed_ev), "{}", text(&listed_ev));
    assert!(raw_text(&listed_ev).contains(&ev_id));

    let updated_ev = call_resource_action_value(
        &handler,
        "calendar",
        "update_event",
        json!({
            "id": ev_id,
            "title": "Arch review",
            "dismissed_at": "2026-11-27T14:05:00Z"
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&updated_ev), "{}", text(&updated_ev));
    assert!(raw_text(&updated_ev).contains("Arch review"));

    let deleted_ev =
        call_resource_action_value(&handler, "calendar", "delete_event", json!({ "id": ev_id }))
            .await
            .unwrap();
    assert!(!is_err(&deleted_ev), "{}", text(&deleted_ev));

    let created_ms = call_resource_action_value(
        &handler,
        "calendar",
        "create_milestone",
        json!({
            "project_path": "/tmp/proj",
            "title": "Beta",
            "due_at": "2026-12-10T00:00:00Z",
            "status": "active"
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&created_ms), "{}", text(&created_ms));
    let ms_json: serde_json::Value = serde_json::from_str(&raw_text(&created_ms)).unwrap();
    let ms_id = ms_json["id"].as_str().unwrap().to_string();

    let listed_ms = call_resource_action_value(
        &handler,
        "calendar",
        "list_milestones",
        json!({ "project_path": "/tmp/proj" }),
    )
    .await
    .unwrap();
    assert!(!is_err(&listed_ms), "{}", text(&listed_ms));
    assert!(raw_text(&listed_ms).contains(&ms_id));

    let updated_ms = call_resource_action_value(
        &handler,
        "calendar",
        "update_milestone",
        json!({
            "id": ms_id,
            "status": "done"
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&updated_ms), "{}", text(&updated_ms));
    assert!(raw_text(&updated_ms).contains("\"done\""));

    let deleted_ms = call_resource_action_value(
        &handler,
        "calendar",
        "delete_milestone",
        json!({ "id": ms_id }),
    )
    .await
    .unwrap();
    assert!(!is_err(&deleted_ms), "{}", text(&deleted_ms));
}

/// `session_open` with `yolo: true` from inside a graph node run is refused
/// before anything opens; without `yolo` the same caller passes the node
/// check (and reaches the next gate, here the missing hub).
#[tokio::test]
async fn session_open_refuses_yolo_from_a_graph_node_run() {
    use crate::shared::sync_identity::{
        CANOPY_GRAPH_ID_ENV, CANOPY_NODE_ID_ENV, CANOPY_NODE_RUN_ID_ENV,
    };

    struct NodeEnv {
        prev: [(String, Option<std::ffi::OsString>); 3],
    }

    impl NodeEnv {
        fn set() -> Self {
            let prev = [
                (
                    CANOPY_GRAPH_ID_ENV.to_string(),
                    std::env::var_os(CANOPY_GRAPH_ID_ENV),
                ),
                (
                    CANOPY_NODE_ID_ENV.to_string(),
                    std::env::var_os(CANOPY_NODE_ID_ENV),
                ),
                (
                    CANOPY_NODE_RUN_ID_ENV.to_string(),
                    std::env::var_os(CANOPY_NODE_RUN_ID_ENV),
                ),
            ];
            unsafe {
                std::env::set_var(CANOPY_GRAPH_ID_ENV, "graph-1");
                std::env::set_var(CANOPY_NODE_ID_ENV, "node-1");
                std::env::set_var(CANOPY_NODE_RUN_ID_ENV, "run-1");
            }
            NodeEnv { prev }
        }
    }

    impl Drop for NodeEnv {
        fn drop(&mut self) {
            for (name, prev) in &self.prev {
                match prev {
                    Some(value) => unsafe { std::env::set_var(name, value) },
                    None => unsafe { std::env::remove_var(name) },
                }
            }
        }
    }

    let (_dir, _db, handler) = endpoint_test_handler();
    let _node = NodeEnv::set();
    let workdir = tempdir().unwrap();
    let open = |yolo: Option<bool>| SessionOpenParams {
        cli: "whatever-harness".to_string(),
        workdir: workdir.path().to_string_lossy().into_owned(),
        model: None,
        name: None,
        prompt: None,
        yolo,
        conversation_id: None,
    };

    let refused = handler
        .session_open(Parameters(open(Some(true))), OptionalExtension(None))
        .await
        .unwrap();
    assert!(is_err(&refused), "{}", text(&refused));
    assert!(
        raw_text(&refused).contains("graph node"),
        "the refusal must name the graph node run: {}",
        raw_text(&refused)
    );

    let plain = handler
        .session_open(Parameters(open(None)), OptionalExtension(None))
        .await
        .unwrap();
    assert!(is_err(&plain), "{}", text(&plain));
    assert_eq!(
        raw_text(&plain),
        "Interactive sessions are not available on this daemon."
    );
}

/// `session_open` with `yolo` and `conversation_id` opens the harness's
/// resume line (registry interactive args plus resume command and id, yolo
/// flag exactly once), records the conversation on the stored session,
/// reports both in its answer, and refuses a second open of the same
/// conversation while the first session is live.
#[tokio::test]
async fn session_open_yolo_resume_reports_and_guards_the_live_session() {
    use std::sync::Arc;

    use crate::daemon::handler::HandlerDeps;
    use crate::sessions::SessionHub;
    use crate::shared::sync_identity::{
        CANOPY_GRAPH_ID_ENV, CANOPY_NODE_ID_ENV, CANOPY_NODE_RUN_ID_ENV,
    };

    // The gate itself runs inside a graph node run, so this process carries
    // the node identity env vars: clear them to simulate the non-node
    // caller this path serves, restoring them on drop.
    struct ClearNodeEnv {
        prev: [(String, Option<std::ffi::OsString>); 3],
    }

    impl ClearNodeEnv {
        fn clear() -> Self {
            let prev = [
                (
                    CANOPY_GRAPH_ID_ENV.to_string(),
                    std::env::var_os(CANOPY_GRAPH_ID_ENV),
                ),
                (
                    CANOPY_NODE_ID_ENV.to_string(),
                    std::env::var_os(CANOPY_NODE_ID_ENV),
                ),
                (
                    CANOPY_NODE_RUN_ID_ENV.to_string(),
                    std::env::var_os(CANOPY_NODE_RUN_ID_ENV),
                ),
            ];
            unsafe {
                std::env::remove_var(CANOPY_GRAPH_ID_ENV);
                std::env::remove_var(CANOPY_NODE_ID_ENV);
                std::env::remove_var(CANOPY_NODE_RUN_ID_ENV);
            }
            ClearNodeEnv { prev }
        }
    }

    impl Drop for ClearNodeEnv {
        fn drop(&mut self) {
            for (name, prev) in &self.prev {
                match prev {
                    Some(value) => unsafe { std::env::set_var(name, value) },
                    None => unsafe { std::env::remove_var(name) },
                }
            }
        }
    }

    let _non_node = ClearNodeEnv::clear();
    isolate_process_home();
    let home = dirs::home_dir().expect("home directory");
    std::fs::create_dir_all(home.join(".canopy")).expect("canopy dir");
    std::fs::write(
        home.join(".canopy").join("config.toml"),
        "[[clis]]\nname = \"stubharness\"\nbinary = \"true\"\ninteractive_args = \"--tui\"\nresume_args = \"--resume --last\"\nsession_resume_cmd = \"--resume\"\nyolo_flag = \"--yolo\"\n",
    )
    .expect("fixture registry");
    let dir = tempdir().unwrap();
    let db = Arc::new(Database::new(&dir.path().join("test.db")).unwrap());
    let hub = Arc::new(SessionHub::with_broadcast_capacity(
        Arc::clone(&db),
        "test-host".to_string(),
        256,
    ));
    let stub = dir.path().join("stub-harness");
    std::fs::write(&stub, "#!/bin/sh\nexec sleep 30\n").expect("write stub");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755))
            .expect("chmod stub");
    }
    hub.set_command_override(&stub.to_string_lossy());
    let notif: Arc<dyn NotificationService> = Arc::new(DefaultNotificationService);
    let executor = Arc::new(Executor::new(Arc::clone(&db), Arc::clone(&notif)));
    let graph_engine = Arc::new(GraphEngine::new(Arc::clone(&db), Arc::clone(&notif)));
    let watcher_engine = Arc::new(WatcherEngine::new(
        Arc::clone(&db),
        Arc::clone(&executor),
        Arc::clone(&graph_engine),
    ));
    let ingestion = Arc::new(IngestionManager::new(
        Arc::clone(&db),
        dir.path().to_path_buf(),
    ));
    let dynamic_skills = Arc::new(crate::dynamic_skills::SkillStore::new(
        dir.path().join("skills"),
        Vec::new(),
        15,
    ));
    let handler = TaskTriggerHandler::with_deps(HandlerDeps {
        db: Arc::clone(&db),
        executor,
        watcher_engine,
        scheduler_notify: Arc::new(Notify::new()),
        scheduled_prompt_notify: Arc::new(Notify::new()),
        graph_engine,
        notification_service: notif,
        ingestion,
        dynamic_skills,
        shelf: crate::sessions::shelf::ShelfStore::for_test(&db),
        hub: Some(Arc::clone(&hub)),
        held_sends: None,
        start_time: std::time::Instant::now(),
        port: 0,
    });
    let workdir = tempdir().unwrap();
    let open = |yolo: Option<bool>, conversation_id: Option<&str>| SessionOpenParams {
        cli: "stubharness".to_string(),
        workdir: workdir.path().to_string_lossy().into_owned(),
        model: None,
        name: None,
        prompt: None,
        yolo,
        conversation_id: conversation_id.map(str::to_string),
    };

    let opened = handler
        .session_open(
            Parameters(open(Some(true), Some("conv-test-1"))),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&opened), "{}", text(&opened));
    let body: serde_json::Value = serde_json::from_str(&raw_text(&opened)).expect("JSON body");
    assert_eq!(body["yolo"], true);
    assert_eq!(body["resumed_conversation_id"], "conv-test-1");
    let session_id = body["session_id"].as_str().expect("session id");
    let session_name = body["name"].as_str().expect("session name");
    assert_eq!(
        db.get_session_harness_conversation_id(session_id)
            .expect("read id")
            .as_deref(),
        Some("conv-test-1"),
        "the stored session must record the resumed conversation"
    );
    let row = db
        .get_interactive_session(session_id)
        .expect("read row")
        .expect("row exists");
    assert_eq!(
        row.args.as_deref(),
        Some("--tui --resume conv-test-1 --yolo"),
        "the launch composes the resume line with the yolo flag exactly once"
    );

    let again = handler
        .session_open(
            Parameters(open(None, Some("conv-test-1"))),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(is_err(&again), "{}", text(&again));
    assert!(
        raw_text(&again).contains("conv-test-1") && raw_text(&again).contains(session_name),
        "the refusal must name the conversation and the live session: {}",
        raw_text(&again)
    );
    assert_eq!(hub.list().len(), 1, "the refused open spawns nothing");

    let _ = hub.kill(session_id);
}
