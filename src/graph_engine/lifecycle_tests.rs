//! Lifecycle tests (split from `lifecycle` so that file stays under the
//! 800-line gate): panic-guard behaviour, pause races and workdir
//! persistence. Sandbox mode is removed, so there are no sandbox resume
//! tests: resumes always run against the graph's stored workdir.
use super::*;
use crate::application::notification_service::DefaultNotificationService;

fn test_db() -> (tempfile::TempDir, Database) {
    let dir = tempfile::tempdir().expect("create temp dir");
    let db = Database::new(&dir.path().join("test.db")).expect("open db");
    (dir, db)
}

#[tokio::test]
async fn run_guarded_reports_a_str_panic() {
    let error = run_guarded::<(), _>(async {
        panic!("str-panic-payload");
    })
    .await
    .expect_err("a panicked future must become an Err");
    let message = error.to_string();
    assert!(message.contains("panicked"), "message: {message}");
    assert!(message.contains("str-panic-payload"), "message: {message}");
}

#[tokio::test]
async fn run_guarded_reports_a_string_panic() {
    let payload = String::from("string-panic-payload");
    let error = run_guarded::<(), _>(async move {
        panic!("{payload}");
    })
    .await
    .expect_err("a panicked future must become an Err");
    let message = error.to_string();
    assert!(message.contains("panicked"), "message: {message}");
    assert!(
        message.contains("string-panic-payload"),
        "message: {message}"
    );
}

#[tokio::test]
async fn run_guarded_returns_ok_unchanged() {
    let value = run_guarded::<i32, _>(async { Ok(42) })
        .await
        .expect("an Ok future stays Ok");
    assert_eq!(value, 42);
}

#[tokio::test]
async fn run_guarded_returns_err_unchanged() {
    let error = run_guarded::<(), _>(async { Err(anyhow!("boom-err")) })
        .await
        .expect_err("an Err future stays Err");
    assert!(error.to_string().contains("boom-err"), "error: {error:#}");
}

async fn wait_for_status(db: &Database, graph_id: &str, want: GraphStatus) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let lp = db.get_graph(graph_id).unwrap().unwrap();
        if lp.status == want {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "graph '{graph_id}' never reached {want:?} (status {:?})",
            lp.status
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// Insert a second graph on the same DB/workdir that completes on its own:
/// one passing check node bound to one pending spec.
fn insert_passing_graph(
    db: &Database,
    template_graph: &Graph,
    template_spec: &GraphSpec,
    workdir: &str,
) -> String {
    let graph_id = format!("second-{}", uuid::Uuid::new_v4());
    let mut graph = template_graph.clone();
    graph.id = graph_id.clone();
    graph.name = "Second".to_string();
    graph.workdir = workdir.to_string();
    graph.status = GraphStatus::Draft;
    graph.started_at = None;
    graph.completed_at = None;
    graph.active_run_queue_id = None;
    graph.hooks.clear();
    db.insert_graph(&graph).unwrap();

    let spec_id = format!("second-spec-{}", uuid::Uuid::new_v4());
    let mut spec = template_spec.clone();
    spec.id = spec_id.clone();
    spec.graph_id = Some(graph_id.clone());
    spec.name = "Second spec".to_string();
    spec.status = GraphSpecStatus::Pending;
    spec.started_at = None;
    spec.completed_at = None;
    db.insert_graph_spec(&spec).unwrap();

    db.insert_graph_node(&GraphNode {
        id: format!("second-check-{}", uuid::Uuid::new_v4()),
        spec_id: Some(spec_id),
        graph_id: None,
        name: "check".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({"command": "true", "success_condition": "exit_code_0"}),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    graph_id
}

/// Insert a second, already-completed spec on the same graph so the test
/// can prove a panic leaves spec statuses alone (FR4).
fn insert_completed_spec(db: &Database, template_spec_id: &str) -> String {
    let mut spec = db.get_graph_spec(template_spec_id).unwrap().unwrap();
    let done_id = format!("done-spec-{}", uuid::Uuid::new_v4());
    spec.id = done_id.clone();
    spec.name = "Done spec".to_string();
    spec.position = 0;
    spec.status = GraphSpecStatus::Completed;
    spec.completed_at = Some(chrono::Utc::now());
    db.insert_graph_spec(&spec).unwrap();
    done_id
}

/// A panic inside `run_graph_dispatch` must reach the existing `Err` arm:
/// the graph ends `Failed` with the panic text as its failure reason, the
/// `on_failed` hook fires once, the hook-launched flag is cleared, no spec
/// is marked completed, and the engine can start another graph afterwards.
#[tokio::test]
async fn a_panicking_dispatch_fails_the_graph_and_leaves_the_engine_usable() {
    let (dir, db, engine, graph_id, spec_id) = crate::graph_engine::tests::graph_fixture().unwrap();
    let workdir = dir.path().to_string_lossy().to_string();
    let done_spec_id = insert_completed_spec(&db, &spec_id);
    db.mark_graph_as_hook_launched(&graph_id).unwrap();
    let marker = dir.path().join("on-failed-fired");
    let mut hooks = std::collections::BTreeMap::new();
    hooks.insert(
        GraphHookEvent::OnFailed,
        vec![GraphCompletionHook {
            platform: None,
            model: None,
            effort: None,
            prompt: None,
            command: Some(format!("touch {}", marker.display())),
            target_session_id: None,
            target_session_name: None,
            timeout_minutes: Some(1),
            target_graph_id: None,
            queue_id: None,
            workdir_override: None,
            idea: None,
            crew: None,
            spec_ids: None,
            raw: None,
        }],
    );
    db.update_graph_hooks(&graph_id, &hooks).unwrap();

    let mut engine = engine;
    engine.panic_at_dispatch = Some(|| panic!("boom-x"));
    Arc::new(engine).start_background_with_trigger(graph_id.clone(), None);
    wait_for_status(&db, &graph_id, GraphStatus::Failed).await;

    let events = db
        .list_graph_events(&graph_id, None, None, None, 200)
        .unwrap();
    let failed = events
        .iter()
        .find(|event| event.kind == "graph_failed")
        .unwrap_or_else(|| panic!("the panic must record a graph_failed event: {events:?}"));
    assert!(
        failed.message.contains("panicked"),
        "failure reason must name the panic: {}",
        failed.message
    );
    assert!(
        failed.message.contains("boom-x"),
        "failure reason must carry the panic payload: {}",
        failed.message
    );

    // `fail_graph` sets the status before it fires the hooks, so wait for
    // the command hook's own effect instead of racing it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !marker.exists() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(marker.exists(), "the on_failed command hook must have run");
    let hook_runs = db.list_graph_completion_hook_runs(&graph_id).unwrap();
    let failed_hooks = hook_runs
        .iter()
        .filter(|run| run.event == GraphHookEvent::OnFailed)
        .count();
    assert_eq!(failed_hooks, 1, "on_failed must fire exactly once");
    assert!(
        !db.is_graph_hook_launched(&graph_id).unwrap(),
        "the panic path must still clear the hook-launched flag"
    );
    // FR4: the panic must never mark a spec completed nor rewrite a
    // completed spec — the in-flight spec stays resumable via retry.
    let spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    assert_eq!(
        spec.status,
        GraphSpecStatus::Pending,
        "the panic must leave the in-flight spec pending, not completed"
    );
    let done = db.get_graph_spec(&done_spec_id).unwrap().unwrap();
    assert_eq!(
        done.status,
        GraphSpecStatus::Completed,
        "the panic must not touch the already-completed spec"
    );

    let template_graph = db.get_graph(&graph_id).unwrap().unwrap();
    let template_spec = db.get_graph_spec(&spec_id).unwrap().unwrap();
    let second_id = insert_passing_graph(&db, &template_graph, &template_spec, &workdir);
    let second_engine = GraphEngine::new(Arc::clone(&db), Arc::new(DefaultNotificationService));
    second_engine
        .run_graph_mode(second_id.clone(), None, None, None, DispatchMode::fresh())
        .await
        .expect("a second graph must run after the panic");
    let second = db.get_graph(&second_id).unwrap().unwrap();
    assert_eq!(second.status, GraphStatus::Completed);
}

#[test]
fn lost_pause_race_accepts_pausing_and_paused_only() {
    use GraphStatus::*;
    for status in [Pausing, Paused] {
        assert!(
            lost_pause_race_accepted(Some(status)),
            "{status:?} left behind by the race winner still accepts the pause"
        );
    }
    for status in [
        None,
        Some(Draft),
        Some(Running),
        Some(Completed),
        Some(Failed),
    ] {
        assert!(
            !lost_pause_race_accepted(status),
            "{status:?} after a lost pause race refuses the pause"
        );
    }
}

/// Dispatch injects the protocol into the harness global file and leaves
/// the repo untouched: with a fake home carrying a registry baseline and
/// an existing global instruction file, `ensure_dispatch_global_protocol`
/// amends the global file once (a second call is byte-identical) while a
/// marker file in the graph workdir stays byte-identical too. HOME
/// credentials and MCP auth material are never touched because missing
/// files are never created (see `instruction_file` unit tests).
#[test]
fn dispatch_injects_global_protocol_and_leaves_repo_untouched() {
    let home = tempfile::tempdir().expect("fake home");
    let platform = crate::setup_module::models::Platform {
        name: "opencode".to_string(),
        config_path: ".config/opencode/opencode.json".to_string(),
        config_format: None,
        toml_array_format: false,
        command_format: "separate".to_string(),
        mcp_servers_key: vec![],
        deprecated_keys: vec![],
        unsupported_keys: vec![],
        fields_mapping: std::collections::HashMap::new(),
        required_fields: std::collections::HashMap::new(),
        required_field_defaults: Default::default(),
        server_extras: std::collections::HashMap::new(),
        skills_dir: None,
        instruction_file: None,
        instruction_precedence: vec![],
        user_instruction_file: Some(".config/opencode/AGENTS.md".to_string()),
        provider: None,
        tool_name: None,
        project_paths: vec![],
        docs_url: None,
        free_tier: None,
        free_tier_checked_at: None,
        free_tier_source: None,
        install_paths: vec![],
        install_commands: vec![],
        login_command: None,
        login_check_command: None,
        login_checked_at: None,
        cli: None,
    };
    crate::domain::registry_baseline::RegistryBaseline {
        clis: vec![],
        platforms: vec![platform],
    }
    .save(&home.path().join(".canopy"))
    .expect("save baseline");
    let global = home.path().join(".config/opencode/AGENTS.md");
    std::fs::create_dir_all(global.parent().unwrap()).unwrap();
    std::fs::write(&global, "# Rules\n").unwrap();

    let repo = tempfile::tempdir().expect("repo workdir");
    std::fs::write(repo.path().join("marker.txt"), "do not touch\n").unwrap();

    let (_dir, db) = test_db();
    let graph_id = uuid::Uuid::new_v4().to_string();
    db.insert_graph(&crate::domain::graphs::Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        infra_node_id: None,
        id: graph_id.clone(),
        name: "Protocol Graph".to_string(),
        description: None,
        workdir: repo.path().to_string_lossy().to_string(),
        status: crate::domain::graphs::GraphStatus::Draft,
        trigger: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        autorun_at: None,
        auto_continue_at: None,
        auto_continue_action: None,
        active_run_queue_id: None,
        hooks: std::collections::BTreeMap::new(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    })
    .unwrap();

    // `ensure_dispatch_global_protocol` reads the home from
    // `CANOPY_HOME_OVERRIDE` (else the real home): point it at the fake
    // home for the synchronous call, then restore. A concurrent
    // dispatch interleaving here would only redirect its own
    // best-effort, idempotent injection at the same temp file.
    let prev = std::env::var_os("CANOPY_HOME_OVERRIDE");
    std::env::set_var("CANOPY_HOME_OVERRIDE", home.path());
    GraphEngine::ensure_dispatch_global_protocol(&db, &graph_id);
    match prev {
        Some(value) => std::env::set_var("CANOPY_HOME_OVERRIDE", value),
        None => std::env::remove_var("CANOPY_HOME_OVERRIDE"),
    }

    let first = std::fs::read(&global).expect("global file still exists");
    let text = String::from_utf8(first.clone()).expect("utf8");
    assert!(
        text.contains(crate::domain::instruction_file::PROTOCOL_BEGIN),
        "global file must carry the protocol block: {text}"
    );

    let prev = std::env::var_os("CANOPY_HOME_OVERRIDE");
    std::env::set_var("CANOPY_HOME_OVERRIDE", home.path());
    GraphEngine::ensure_dispatch_global_protocol(&db, &graph_id);
    match prev {
        Some(value) => std::env::set_var("CANOPY_HOME_OVERRIDE", value),
        None => std::env::remove_var("CANOPY_HOME_OVERRIDE"),
    }
    let second = std::fs::read(&global).expect("global file still exists");
    assert_eq!(first, second, "second injection must be byte-identical");

    assert_eq!(
        std::fs::read(repo.path().join("marker.txt")).unwrap(),
        b"do not touch\n",
        "repo worktree files must stay byte-identical"
    );
}

/// A cron tick refused before any node runs leaves a trace: the durable
/// event log records the refusal naming the cron trigger and the reason,
/// the graph's status stays untouched, and its `on_failed` hooks fire
/// with the refusal reason as the blocker.
#[tokio::test]
async fn refused_cron_launch_is_narrated_and_fires_on_failed() {
    let (dir, db) = test_db();
    let db = std::sync::Arc::new(db);
    let workdir = dir.path().to_string_lossy().to_string();
    let graph_id = "cron-refused".to_string();
    db.insert_graph(&Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        infra_node_id: None,
        id: graph_id.clone(),
        name: "Daily publisher".to_string(),
        description: None,
        workdir: workdir.clone(),
        status: GraphStatus::Completed,
        trigger: Some(crate::domain::models::Trigger::Cron {
            schedule_expr: "* * * * *".to_string(),
        }),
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
    })
    .unwrap();
    // A top-level node like a real publisher graph carries: the refusal
    // still happens before any node runs.
    db.insert_graph_node(&GraphNode {
        id: "node-check".to_string(),
        spec_id: None,
        graph_id: Some(graph_id.clone()),
        name: "check".to_string(),
        kind: GraphNodeKind::Check,
        config: serde_json::json!({
            "command": "true",
            "success_condition": "exit_code_0",
        }),
        position: 1,
        created_at: chrono::Utc::now(),
    })
    .unwrap();
    let hook = GraphCompletionHook {
        platform: None,
        model: None,
        effort: None,
        prompt: None,
        command: Some("echo cron-refused".to_string()),
        target_session_id: None,
        target_session_name: None,
        timeout_minutes: Some(1),
        target_graph_id: None,
        queue_id: None,
        workdir_override: None,
        idea: None,
        crew: None,
        spec_ids: None,
        raw: None,
    };
    let mut hooks = std::collections::BTreeMap::new();
    hooks.insert(GraphHookEvent::OnFailed, vec![hook]);
    db.update_graph_hooks(&graph_id, &hooks).unwrap();

    let engine = std::sync::Arc::new(GraphEngine::new(
        std::sync::Arc::clone(&db),
        std::sync::Arc::new(DefaultNotificationService),
    ));
    engine.spawn_dispatch(
        graph_id.clone(),
        None,
        None,
        None,
        DispatchMode::fresh().with_daemon_trigger(GraphRunTrigger::Cron),
    );

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let refused = db
            .list_graph_events(&graph_id, None, None, None, 20)
            .unwrap()
            .into_iter()
            .find(|event| {
                event.kind == "graph_failed" && event.message.contains("Cron launch refused")
            });
        let hook_fired = db
            .list_graph_completion_hook_runs(&graph_id)
            .unwrap()
            .iter()
            .any(|run| run.event == GraphHookEvent::OnFailed);
        if refused.is_some() && hook_fired {
            let event = refused.unwrap();
            assert!(
                event
                    .message
                    .starts_with("Cron launch refused (trigger cron): "),
                "the refusal names the trigger: {}",
                event.message
            );
            assert!(
                event.message.contains("has no specs to run"),
                "the refusal carries the reason: {}",
                event.message
            );
            let lp = db.get_graph(&graph_id).unwrap().unwrap();
            assert_eq!(
                lp.status,
                GraphStatus::Completed,
                "a refusal never marks the graph failed"
            );
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the refused cron launch was never narrated"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}
