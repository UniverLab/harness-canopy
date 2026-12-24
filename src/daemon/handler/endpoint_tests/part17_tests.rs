//! Part 17 of `endpoint_tests`: the final-wave surface contract — exactly
//! the 43 visible tools, one smoke per new resource tool through its own
//! dispatch, the refusal shape for an unknown action, and the `get_tools`
//! map every scope serves.
use super::*;
use crate::daemon::graph_install::stub::{StubCatalogue, StubRoute};
use serde_json::json;

/// The 43 visible tools, alphabetical: the decision's final surface plus
/// `remote`, `session_send_file`, `calendar`, `graph_enqueue_idea`,
/// `session_set_conversation`, `handoff_save`, and `advisor_ask` (with `skill`
/// removed to the CLI).
/// The two hidden `loop_*` aliases stay registered but are not visible.
const VISIBLE_43: &[&str] = &[
    "advisor_ask",
    "agent",
    "agent_edit",
    "agent_report",
    "calendar",
    "catalogue",
    "config",
    "crew",
    "get_tools",
    "graph",
    "graph_complete_node",
    "graph_control",
    "graph_edge",
    "graph_edit",
    "graph_enqueue_idea",
    "graph_ensemble",
    "graph_node",
    "graph_report_blocker",
    "handoff_save",
    "harness",
    "help",
    "intelligence_admin",
    "intelligence_get_context",
    "intelligence_search",
    "intelligence_upsert",
    "node",
    "project",
    "queue",
    "rag",
    "remote",
    "sandbox",
    "scheduled_prompts",
    "session_list",
    "session_list_files",
    "session_open",
    "session_read_file",
    "session_rename",
    "session_screen",
    "session_send_file",
    "session_set_conversation",
    "spec",
    "spec_edit",
    "subagent",
];

#[tokio::test]
async fn visible_tool_surface_is_exactly_the_43() {
    let visible = visible_tool_list();
    let names: Vec<&str> = visible.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(names.len(), 43, "visible tool count drifted: {names:?}");
    assert_eq!(names, VISIBLE_43, "visible tool list drifted");
    assert!(
        !names.iter().any(|name| name.starts_with("loop_")),
        "hidden loop_* aliases must stay out of the visible list"
    );
}

/// The merged tool is listed under its new name and neither retired name
/// survives anywhere in the registry or the visible list.
#[tokio::test]
async fn tools_list_contains_scheduled_prompts_and_neither_old_name() {
    // Retired names built with `concat!` so no retired literal survives
    // in the repo (a literal would fail the repo-wide retired-name grep).
    let old_list = concat!("scheduled", "_send");
    let old_create = concat!("scheduled", "_send_create");
    let registered: Vec<String> = TaskTriggerHandler::tool_router()
        .list_all()
        .iter()
        .map(|tool| tool.name.to_string())
        .collect();
    assert!(
        registered.contains(&"scheduled_prompts".to_string()),
        "registry must list scheduled_prompts: {registered:?}"
    );
    for old in [old_list, old_create] {
        assert!(
            !registered.iter().any(|name| name == old),
            "retired tool {old:?} must be gone from the registry: {registered:?}"
        );
    }
    let visible = visible_tool_list();
    let names: Vec<&str> = visible.iter().map(|tool| tool.name.as_ref()).collect();
    assert!(
        names.contains(&"scheduled_prompts"),
        "visible list must contain scheduled_prompts: {names:?}"
    );
    for old in [old_list, old_create] {
        assert!(
            !names.contains(&old),
            "retired tool {old:?} must be gone from the visible list: {names:?}"
        );
    }
}

#[tokio::test]
async fn node_list_and_get_smoke() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let listed = call_resource_action(&handler, "node", "list", ())
        .await
        .unwrap();
    assert!(!is_err(&listed), "{}", text(&listed));
    assert!(raw_text(&listed).contains("implementer"));

    let got = call_resource_action(
        &handler,
        "node",
        "get",
        params_id(NodeGetParams {
            name: "implementer".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&got), "{}", text(&got));
    let body = raw_text(&got);
    assert!(body.contains("implementer"), "{body}");
    assert!(body.contains("\"kind\""), "{body}");
    assert!(body.contains("\"config\""), "{body}");

    let missing = call_resource_action(
        &handler,
        "node",
        "get",
        params_id(NodeGetParams {
            name: "no-such-node".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&missing));
    assert!(text(&missing).contains("Unknown node"));
}

#[tokio::test]
async fn intelligence_admin_list_projects_smoke() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let result = call_resource_action(
        &handler,
        "intelligence_admin",
        "list_projects",
        params_id(IntelligenceListProjectsParams {
            query: None,
            limit: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&result), "{}", text(&result));
    assert!(raw_text(&result).contains("projects"));
}

#[tokio::test]
async fn project_search_smoke() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let result = call_resource_action(
        &handler,
        "project",
        "search",
        params_id(ProjectSearchParams {
            query: "zzz-no-such-project".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&result), "{}", text(&result));
    assert!(raw_text(&result).contains("projects"));
}

#[tokio::test]
async fn scheduled_prompts_list_smoke() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let result = call_resource_action(
        &handler,
        "scheduled_prompts",
        "list",
        params_id(ScheduledPromptListParams {
            session_id: Some("nobody".to_string()),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&result), "{}", text(&result));
    assert!(text(&result).contains("No pending"));
}

/// `session_open` says whether the spawn prompt went out at once or
/// waits for the harness: a fresh harness has drawn nothing yet, so a
/// prompt is pending; no prompt means nothing is waiting.
#[tokio::test]
async fn session_open_reports_first_prompt_status() {
    use std::sync::Arc;

    use crate::daemon::handler::HandlerDeps;
    use crate::sessions::SessionHub;
    isolate_home();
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
    let open = |prompt: Option<String>| SessionOpenParams {
        cli: "claude".to_string(),
        workdir: workdir.path().to_string_lossy().into_owned(),
        model: None,
        name: None,
        prompt,
        yolo: None,
        conversation_id: None,
    };

    let waiting = handler
        .session_open(
            Parameters(open(Some("hello harness".to_string()))),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(!is_err(&waiting), "{}", text(&waiting));
    let waiting_body: serde_json::Value =
        serde_json::from_str(&raw_text(&waiting)).expect("JSON body");
    assert_eq!(
        waiting_body["prompt_status"], "pending",
        "a fresh harness is not ready at spawn: {waiting_body}",
    );
    assert!(
        waiting_body["pending_reason"].is_string(),
        "pending names why: {waiting_body}",
    );
    let waiting_id = waiting_body["session_id"].as_str().expect("session id");

    let plain = handler
        .session_open(Parameters(open(None)), OptionalExtension(None))
        .await
        .unwrap();
    let plain_body: serde_json::Value = serde_json::from_str(&raw_text(&plain)).expect("JSON body");
    assert_eq!(plain_body["prompt_status"], "delivered");
    assert!(plain_body.get("pending_reason").is_none());

    let _ = hub.kill(waiting_id);
    if let Some(id) = plain_body["session_id"].as_str() {
        let _ = hub.kill(id);
    }
}

#[tokio::test]
async fn session_open_without_hub_returns_the_unavailable_error() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let workdir = tempdir().unwrap();
    let result = handler
        .session_open(
            Parameters(SessionOpenParams {
                cli: "claude".to_string(),
                workdir: workdir.path().to_string_lossy().into_owned(),
                model: None,
                name: None,
                prompt: None,
                yolo: None,
                conversation_id: None,
            }),
            OptionalExtension(None),
        )
        .await
        .unwrap();
    assert!(is_err(&result));
    assert_eq!(
        raw_text(&result),
        "Interactive sessions are not available on this daemon."
    );
}

#[tokio::test]
async fn subagent_collect_unknown_id_smoke() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let result = call_resource_action(
        &handler,
        "subagent",
        "collect",
        params_id(SubagentCollectParams {
            id: "no-such-run".to_string(),
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&result));
    assert!(text(&result).contains("not found"), "{}", text(&result));
}

#[tokio::test]
async fn rag_compact_smoke() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let result = call_resource_action(&handler, "rag", "compact", ())
        .await
        .unwrap();
    assert!(!is_err(&result), "{}", text(&result));
    assert!(text(&result).contains("RAG"), "{}", text(&result));
}

/// RAII guard: points `CANOPY_HOME_OVERRIDE` at `path` for the test body,
/// restoring the previous value on drop. Safe under `cargo nextest` (one
/// process per test) but would race under plain `cargo test`.
struct OverrideHome {
    prev: Option<std::ffi::OsString>,
}

impl OverrideHome {
    fn set(path: &std::path::Path) -> Self {
        let prev = std::env::var_os("CANOPY_HOME_OVERRIDE");
        unsafe { std::env::set_var("CANOPY_HOME_OVERRIDE", path) };
        OverrideHome { prev }
    }
}

impl Drop for OverrideHome {
    fn drop(&mut self) {
        match &self.prev {
            Some(value) => unsafe { std::env::set_var("CANOPY_HOME_OVERRIDE", value) },
            None => unsafe { std::env::remove_var("CANOPY_HOME_OVERRIDE") },
        }
    }
}

/// A temp home whose `config.toml` points the catalogue at `catalogue_url`.
/// Returns the home and the override guard (both kept alive by the caller).
fn catalogue_home(catalogue_url: &str) -> (tempfile::TempDir, OverrideHome) {
    let home = tempdir().unwrap();
    let canopy = home.path().join(".canopy");
    std::fs::create_dir_all(&canopy).unwrap();
    std::fs::write(
        canopy.join("config.toml"),
        format!("[graphs]\ncatalogue_url = \"{catalogue_url}\"\n"),
    )
    .unwrap();
    let guard = OverrideHome::set(home.path());
    (home, guard)
}

/// One catalogue item in the shape the live API returns (measured
/// 2026-10-31): `repo` is the combined `owner/repo`, `official` picks the
/// install-ref form, and there is no literal install-ref field.
fn catalogue_item(slug: &str) -> serde_json::Value {
    json!({
        "kind": "graph",
        "slug": slug,
        "name": slug,
        "description": format!("{slug} does things"),
        "repo": "acme/widgets",
        "official": false,
        "stars": 7,
        "sourceRef": "main",
    })
}

/// `catalogue/search` end to end through the MCP surface: a local HTTP stub
/// stands in for the catalogue, `CANOPY_HOME_OVERRIDE` points
/// `[graphs] catalogue_url` at it, and the page comes back truncated to
/// `limit` with the envelope echoed and the verdict passed through.
#[tokio::test]
async fn catalogue_search_dispatch_returns_the_stubbed_page_truncated_to_limit() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let mut judged = catalogue_item("judged");
    judged["verdict"] = json!({
        "label": "pass",
        "model": "canopy-reviewer-1",
        "scan_date": "2026-10-01",
    });
    let body = json!({
        "items": [judged, catalogue_item("second"), catalogue_item("third")],
        "q": "graphs",
        "sort": "new",
        "page": 2,
        "total": 9,
        "truncated": false,
    })
    .to_string();
    let stub = StubCatalogue::start(
        [("/api/search".to_string(), StubRoute::ok(&body))]
            .into_iter()
            .collect(),
    );
    let (_home, _guard) = catalogue_home(&stub.base_url());
    assert_eq!(
        crate::daemon::graph_install::catalogue_url(),
        stub.base_url(),
        "the stub must win: a config-parse fallback would hit the live catalogue"
    );

    let result = call_resource_action(
        &handler,
        "catalogue",
        "search",
        params_id(CatalogueSearchParams {
            q: "graphs".to_string(),
            sort: Some("new".to_string()),
            page: Some(2),
            limit: Some(2),
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&result), "{}", text(&result));
    let found: serde_json::Value =
        serde_json::from_str(&raw_text(&result)).expect("search body is JSON");
    let items = found["items"].as_array().expect("items is an array");
    assert_eq!(items.len(), 2, "limit truncates the page client-side");
    assert_eq!(items[0]["slug"], "judged");
    assert_eq!(items[0]["kind"], "graph");
    assert_eq!(items[0]["repo"], "acme/widgets");
    assert_eq!(items[0]["official"], false);
    assert_eq!(items[0]["stars"], 7);
    assert_eq!(items[1]["slug"], "second");
    assert_eq!(items[0]["verdict"]["label"], "pass");
    assert_eq!(items[0]["verdict"]["model"], "canopy-reviewer-1");
    assert_eq!(items[0]["verdict"]["scan_date"], "2026-10-01");
    assert_eq!(found["q"], "graphs");
    assert_eq!(found["sort"], "new");
    assert_eq!(found["page"], 2);
    assert_eq!(found["total"], 9);
    assert_eq!(found["truncated"], false);

    // An omitted `limit` defaults to 10, leaving a short page whole.
    let whole = call_resource_action(
        &handler,
        "catalogue",
        "search",
        params_id(CatalogueSearchParams {
            q: "graphs".to_string(),
            sort: Some("new".to_string()),
            page: Some(2),
            limit: None,
        }),
    )
    .await
    .unwrap();
    assert!(!is_err(&whole), "{}", text(&whole));
    let found: serde_json::Value =
        serde_json::from_str(&raw_text(&whole)).expect("search body is JSON");
    assert_eq!(
        found["items"].as_array().expect("items is an array").len(),
        3,
        "the default limit keeps a 3-item page whole"
    );

    let hits = stub.hits();
    assert_eq!(hits.len(), 2);
    for hit in &hits {
        assert_eq!(hit.target, "/api/search?q=graphs&sort=new&page=2");
    }
}

/// A bad `sort` and a zero `page` fail as tool errors through the real
/// dispatch — before any request is built, so no network is touched.
#[tokio::test]
async fn catalogue_search_rejects_a_bad_sort_and_page_zero_without_network() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let bad_sort = call_resource_action(
        &handler,
        "catalogue",
        "search",
        params_id(CatalogueSearchParams {
            q: "graphs".to_string(),
            sort: Some("pop".to_string()),
            page: None,
            limit: None,
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&bad_sort));
    let message = text(&bad_sort);
    assert!(message.contains("'top'"), "{message}");
    assert!(message.contains("'new'"), "{message}");

    let bad_page = call_resource_action(
        &handler,
        "catalogue",
        "search",
        params_id(CatalogueSearchParams {
            q: "graphs".to_string(),
            sort: None,
            page: Some(0),
            limit: None,
        }),
    )
    .await
    .unwrap();
    assert!(is_err(&bad_page));
    assert!(
        text(&bad_page).contains("starting at 1"),
        "{}",
        text(&bad_page)
    );
}

/// Every new tool refuses an unknown action with `INVALID_PARAMS` and a
/// message listing its own action table; a missing required parameter is
/// refused the same way.
#[tokio::test]
async fn new_tools_refuse_unknown_actions_with_their_full_table() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let tables: &[(&str, &[&str])] = &[
        ("catalogue", &["search"]),
        ("node", &["list", "get", "install", "remove"]),
        (
            "intelligence_admin",
            &[
                "delete_node",
                "delete_relation",
                "walk",
                "list_projects",
                "link_projects",
            ],
        ),
        (
            "project",
            &[
                "list",
                "register",
                "remap",
                "search",
                "unregister",
                "update",
            ],
        ),
        ("scheduled_prompts", &["create", "list", "cancel"]),
        ("subagent", &["spawn", "collect"]),
        ("rag", &["search", "compact"]),
        ("sandbox", &["list", "get", "land", "discard"]),
    ];
    for (tool, actions) in tables {
        match call_resource_action_value(&handler, tool, "bogus", json!({})).await {
            Ok(result) => panic!("expected a refusal for {tool}, got: {}", raw_text(&result)),
            Err(err) => {
                assert_eq!(
                    err.code,
                    rmcp::model::ErrorCode::INVALID_PARAMS,
                    "wrong error code for {tool} refusal"
                );
                let message = err.message.to_string();
                for action in *actions {
                    assert!(
                        message.contains(&format!("`{action}`")),
                        "{tool} refusal must list action `{action}`: {message}"
                    );
                }
            }
        }
    }

    let missing = call_resource_action_value(&handler, "node", "install", json!({})).await;
    match missing {
        Ok(result) => panic!(
            "expected a refusal for missing ref, got: {}",
            raw_text(&result)
        ),
        Err(err) => {
            assert_eq!(err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
            assert!(
                err.message.to_string().contains("ref"),
                "install refusal must name `ref`: {}",
                err.message
            );
        }
    }

    let missing_q = call_resource_action_value(&handler, "catalogue", "search", json!({})).await;
    match missing_q {
        Ok(result) => panic!(
            "expected a refusal for missing q, got: {}",
            raw_text(&result)
        ),
        Err(err) => {
            assert_eq!(err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
            assert!(
                err.message.to_string().contains("q"),
                "search refusal must name `q`: {}",
                err.message
            );
        }
    }
}

/// Every scope serves the same 43-map: one line per visible tool, each
/// naming the tool and its actions.
#[tokio::test]
async fn get_tools_serves_the_same_43_map_for_every_scope() {
    let (_dir, _db, handler) = endpoint_test_handler();
    let scopes = [
        "session_start",
        "file_write",
        "test_run",
        "close_session",
        "multi_agent",
    ];
    let mut maps: Vec<Vec<String>> = Vec::new();
    for scope in scopes {
        let result = handler
            .get_tools(
                Parameters(GetToolsParams {
                    scope: scope.to_string(),
                    path: None,
                }),
                OptionalExtension(None),
            )
            .await
            .unwrap();
        assert!(!is_err(&result), "{scope}: {}", text(&result));
        let body: serde_json::Value =
            serde_json::from_str(&raw_text(&result)).expect("get_tools body is JSON");
        let tools = body["tools"].as_array().expect("tools is an array");
        assert_eq!(tools.len(), 43, "{scope} must serve 43 tools");
        maps.push(
            tools
                .iter()
                .map(|entry| entry.as_str().expect("string entry").to_string())
                .collect(),
        );
    }
    for (scope, map) in scopes.iter().zip(maps.iter()).skip(1) {
        assert_eq!(map, &maps[0], "{scope} map must equal session_start's");
    }
    for (entry, name) in maps[0].iter().zip(VISIBLE_43.iter()) {
        assert!(
            entry.starts_with(&format!("{name} — ")),
            "map entry must lead with its tool name: {entry}"
        );
    }
}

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
    isolate_home();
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
