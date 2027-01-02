//! FR1/FR8 snapshot tests: the worker-mode slow tick performs no database
//! call on the calling thread, and the snapshot it swaps in carries the same
//! outputs the synchronous refresh reads.
use std::sync::Arc;

use tempfile::tempdir;

use crate::application::ports::{AgentRepository, RunRepository, StateRepository};
use crate::db::connection::guard::with_ui_tick;
use crate::db::{Database, NewSubagentRun, SubagentCardInfo};
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::graphs::{Graph, GraphSpec, GraphSpecStatus, GraphStatus};
use crate::domain::models::{Agent, AgentAction, Cli, RunLog, RunStatus, TriggerType};
use crate::tui::app::graph_live_state::{self, GraphLiveState};
use crate::tui::app::hub::HubTab;
use crate::tui::app::snapshot::{SlowSnapshot, SnapshotWorker, WorkerState};
use crate::tui::app::snapshot_build::build_snapshot;
use crate::tui::app::types::{AgentEntry, App, GraphSidebarMeta, PanelFace};
use crate::tui::ui::panel::graph_cards::draw_graph_cards;
use crate::tui::ui::theme::Theme;

fn test_db() -> Arc<Database> {
    let path = crate::test_support::temp_db_path();
    Arc::new(Database::new(&path).expect("create test db"))
}

fn test_app(db: &Arc<Database>) -> (App, tempfile::TempDir) {
    let data_dir = tempdir().expect("create data dir");
    let app =
        App::new(Arc::clone(db), data_dir.path(), &CanopyConfig::default()).expect("create app");
    (app, data_dir)
}

/// The retired sync board leaves the panel in place for the graph cards:
/// a selected workdir always has panel state.
#[test]
fn activity_panel_available_for_selected_workdir() {
    let db = test_db();
    let (mut app, _dir) = test_app(&db);
    let mut agent = make_agent("bg-panel");
    agent.working_dir = Some("/tmp/snap-panel".to_string());
    app.agents = vec![AgentEntry::Agent(agent)];
    app.selected = 0;

    app.activity_panel_state()
        .expect("panel available for selected workdir");
    assert_eq!(app.selected_activity_workdir(), Some("/tmp/snap-panel"));
    assert!(app
        .activity_panel_state_for_workdir("/tmp/snap-panel")
        .is_some());
}

fn make_agent(id: &str) -> Agent {
    Agent {
        id: id.to_string(),
        prompt: String::new(),
        trigger: None,
        cli: Cli::new("claude"),
        model: None,
        effort: None,
        working_dir: None,
        enabled: true,
        enable_at: None,
        created_at: chrono::Utc::now(),
        log_path: format!("/tmp/{id}.log"),
        timeout_minutes: 15,
        expires_at: None,
        last_run_at: None,
        last_run_ok: None,
        last_triggered_at: None,
        trigger_count: 0,
        action: AgentAction::Headless,
    }
}

fn make_run(id: &str, agent_id: &str, status: RunStatus) -> RunLog {
    RunLog {
        id: id.to_string(),
        background_agent_id: agent_id.to_string(),
        status,
        trigger_type: TriggerType::Manual,
        summary: Some("test run".to_string()),
        started_at: chrono::Utc::now(),
        finished_at: None,
        exit_code: None,
        timeout_at: None,
        executed_platform: None,
        executed_model: None,
    }
}

fn make_graph(id: &str) -> Graph {
    Graph {
        trigger_prompt: None,
        id: id.to_string(),
        name: format!("{id} name"),
        description: None,
        workdir: "/tmp/snap-test".to_string(),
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
        archived: false,
        paused_by_reconciliation: false,
        infra_node_id: None,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        require_spec_type: false,
        spec_review_mode: Default::default(),
        enabled: true,
        enable_at: None,
        expires_at: None,
    }
}

fn live_state_for(db: &Database, id: &str) -> GraphLiveState {
    db.insert_graph(&make_graph(id)).expect("insert graph");
    let mut spec = make_standalone_spec(&format!("spec-{id}"));
    spec.graph_id = Some(id.to_string());
    db.insert_graph_spec(&spec).expect("insert graph spec");
    let details = db
        .get_graph_details(id)
        .expect("load graph details")
        .expect("graph details exist");
    graph_live_state::assemble_graph_live_state(db, &details).expect("assemble graph live state")
}

#[test]
fn selecting_cached_graph_swaps_live_snapshot_immediately() {
    let db_a = test_db();
    let state_a = live_state_for(&db_a, "graph-a");
    let (mut app, _dir) = test_app(&db_a);
    let cached_b = live_state_for(&test_db(), "graph-b");
    app.graphs = vec![make_graph("graph-a"), make_graph("graph-b")];
    app.selected_graph_id = Some("graph-a".to_string());
    app.graph_live_state = Some(state_a);
    app.graph_live_cache.insert("graph-b".to_string(), cached_b);

    app.select_graph("graph-b");

    assert_eq!(app.selected_graph_id.as_deref(), Some("graph-b"));
    assert_eq!(
        app.graph_live_state
            .as_ref()
            .map(|state| state.graph_id.as_str()),
        Some("graph-b")
    );
}

#[test]
fn uncached_graph_selection_keeps_prior_view_and_discards_stale_snapshot() {
    let db = test_db();
    let state_a = live_state_for(&db, "graph-a");
    let (mut app, _dir) = test_app(&db);
    app.graphs = vec![make_graph("graph-a"), make_graph("graph-b")];
    app.selected_graph_id = Some("graph-a".to_string());
    let prior_queue: Vec<_> = state_a
        .spec_queue
        .iter()
        .map(|entry| entry.spec_id.clone())
        .collect();
    app.graph_live_state = Some(state_a.clone());
    app.graph_live_cache
        .insert("graph-a".to_string(), state_a.clone());

    app.select_graph("graph-b");
    assert!(!app.graph_live_cache.contains_key("graph-b"));
    assert_eq!(app.selected_graph_id.as_deref(), Some("graph-b"));
    assert_eq!(
        app.graph_live_state
            .as_ref()
            .map(|state| state.graph_id.as_str()),
        Some("graph-a")
    );

    let mut stale_state_a = state_a;
    stale_state_a.spec_queue[0].spec_id = "stale-spec-graph-a".to_string();

    app.apply_snapshot(SlowSnapshot {
        graphs: app.graphs.clone(),
        selected_graph_id: Some("graph-a".to_string()),
        graph_live_state: Some(stale_state_a),
        ..SlowSnapshot::default()
    })
    .expect("apply stale snapshot");

    assert_eq!(
        app.graph_live_cache["graph-a"].spec_queue[0].spec_id,
        "stale-spec-graph-a"
    );
    assert_eq!(app.selected_graph_id.as_deref(), Some("graph-b"));
    assert_eq!(
        app.graph_live_state
            .as_ref()
            .map(|state| state.graph_id.as_str()),
        Some("graph-a")
    );
    let active_queue: Vec<_> = app
        .graph_live_state
        .as_ref()
        .expect("active graph state remains displayed")
        .spec_queue
        .iter()
        .map(|entry| entry.spec_id.clone())
        .collect();
    assert_eq!(active_queue, prior_queue);
}

fn make_standalone_spec(id: &str) -> GraphSpec {
    GraphSpec {
        intent: None,
        id: id.to_string(),
        graph_id: None,
        name: format!("{id} name"),
        description: None,
        position: 0,
        parallelizable: false,
        status: GraphSpecStatus::Pending,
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
    }
}

fn background_agent_ids(app: &App) -> Vec<String> {
    app.agents
        .iter()
        .filter_map(|entry| match entry {
            AgentEntry::Agent(agent) => Some(agent.id.clone()),
            _ => None,
        })
        .collect()
}

/// FR1/FR8: with a worker attached, the slow tick swaps the latest snapshot
/// in without a single database call on the calling thread — the guard armed
/// by `with_ui_tick` panics if one slips through.
#[test]
fn refresh_slow_with_worker_touches_no_database() {
    let db = test_db();
    db.upsert_agent(&make_agent("bg-guard")).unwrap();
    let (mut app, _data_dir) = test_app(&db);
    // Cover the port reads too: the Crews face and the Settings tab fetch
    // through them, so they must resolve from the snapshot-fed field.
    app.panel_face = PanelFace::Crews;
    app.crews.stale = true;
    app.hub_open = true;
    app.hub.tab = HubTab::Settings;
    app.hub.settings.stale = true;

    let (worker, snap_tx) = SnapshotWorker::fake();
    app.snapshot_worker = Some(worker);
    let snapshot = SlowSnapshot {
        daemon_version: "9.9.9-test".to_string(),
        daemon_port: 7761,
        agents: vec![make_agent("bg-from-snapshot")],
        hub_counts_digest: (1, 2, 3, 4),
        ..SlowSnapshot::default()
    };
    snap_tx.send(snapshot).unwrap();

    with_ui_tick(|| app.refresh_slow().expect("worker refresh"));

    assert_eq!(app.daemon_version, "9.9.9-test");
    assert_eq!(app.daemon_port, 7761);
    assert_eq!(background_agent_ids(&app), vec!["bg-from-snapshot"]);
    assert_eq!(app.hub_counts_digest, (1, 2, 3, 4));
    assert!(app.snapshot_dirty);
}

/// Negative control for the guard above: without a worker the same tick
/// under the same guard must panic — otherwise the guard proves nothing.
#[test]
fn refresh_slow_without_worker_panics_under_the_guard() {
    let db = test_db();
    let (mut app, _data_dir) = test_app(&db);
    assert!(app.snapshot_worker.is_none());

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        with_ui_tick(|| {
            let _ = app.refresh_slow();
        });
    }));
    let err = result.expect_err("sync refresh must trip the guard");
    let message = err
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| err.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("");
    assert!(message.contains("UI thread"), "unexpected panic: {message}");
}

/// The snapshot carries the same outputs the synchronous refresh reads: one
/// app refreshes synchronously, the other swaps in a freshly built snapshot,
/// and every slow-tick output agrees.
#[test]
fn worker_snapshot_matches_sync_refresh() {
    let db = test_db();
    db.upsert_agent(&make_agent("bg-eq")).unwrap();
    db.insert_run(&make_run("run-eq", "bg-eq", RunStatus::Pending))
        .unwrap();
    db.insert_graph(&make_graph("g-eq")).unwrap();
    db.insert_graph_spec(&make_standalone_spec("s-eq")).unwrap();
    db.set_state("version", "9.9.9-test").unwrap();
    db.set_state("port", "7761").unwrap();

    let (mut sync_app, _sync_dir) = test_app(&db);
    sync_app.refresh_slow().expect("sync refresh");

    let (mut worker_app, _worker_dir) = test_app(&db);
    let request = worker_app.build_snapshot_request();
    let snapshot = build_snapshot(&db, &mut WorkerState::default(), &request);
    worker_app.apply_snapshot(snapshot).expect("apply snapshot");

    assert_eq!(
        background_agent_ids(&worker_app),
        background_agent_ids(&sync_app)
    );
    let mut sync_active: Vec<_> = sync_app.active_runs.keys().cloned().collect();
    let mut worker_active: Vec<_> = worker_app.active_runs.keys().cloned().collect();
    sync_active.sort();
    worker_active.sort();
    assert_eq!(worker_active, sync_active);
    let sync_recent: Vec<_> = sync_app.recent_runs.iter().map(|r| &r.id).collect();
    let worker_recent: Vec<_> = worker_app.recent_runs.iter().map(|r| &r.id).collect();
    assert_eq!(worker_recent, sync_recent);
    let sync_backlog: Vec<_> = sync_app.backlog_specs.iter().map(|s| &s.id).collect();
    let worker_backlog: Vec<_> = worker_app.backlog_specs.iter().map(|s| &s.id).collect();
    assert_eq!(worker_backlog, sync_backlog);
    let sync_graphs: Vec<_> = sync_app.graphs.iter().map(|g| &g.id).collect();
    let worker_graphs: Vec<_> = worker_app.graphs.iter().map(|g| &g.id).collect();
    assert_eq!(worker_graphs, sync_graphs);
    assert_eq!(
        worker_app.archived_graph_count,
        sync_app.archived_graph_count
    );
    let mut sync_meta: Vec<_> = sync_app
        .graph_sidebar_meta
        .iter()
        .map(|(id, meta)| (id.clone(), meta.blocked))
        .collect();
    let mut worker_meta: Vec<_> = worker_app
        .graph_sidebar_meta
        .iter()
        .map(|(id, meta)| (id.clone(), meta.blocked))
        .collect();
    sync_meta.sort();
    worker_meta.sort();
    assert_eq!(worker_meta, sync_meta);
    assert_eq!(worker_app.selected_graph_id, sync_app.selected_graph_id);
    assert_eq!(
        worker_app.graph_details.as_ref().map(|d| &d.lp.id),
        sync_app.graph_details.as_ref().map(|d| &d.lp.id)
    );
    assert_eq!(
        worker_app
            .graph_live_state
            .as_ref()
            .map(|s| s.spec_queue.len()),
        sync_app
            .graph_live_state
            .as_ref()
            .map(|s| s.spec_queue.len())
    );
    assert_eq!(worker_app.daemon_version, sync_app.daemon_version);
    assert_eq!(worker_app.daemon_port, sync_app.daemon_port);
    assert_eq!(worker_app.hub_counts_digest, sync_app.hub_counts_digest);
    assert_eq!(worker_app.activity_digest, sync_app.activity_digest);
    assert_eq!(
        worker_app.overview_sessions_digest,
        sync_app.overview_sessions_digest
    );
    assert_eq!(
        worker_app.pending_sends_digest,
        sync_app.pending_sends_digest
    );
    assert_eq!(
        worker_app.rag_info.total_chunks,
        sync_app.rag_info.total_chunks
    );
    assert_eq!(
        worker_app.rag_info.indexed_files,
        sync_app.rag_info.indexed_files
    );
    let mut sync_preview: Vec<_> = sync_app.project_preview_cache.keys().cloned().collect();
    let mut worker_preview: Vec<_> = worker_app.project_preview_cache.keys().cloned().collect();
    sync_preview.sort();
    worker_preview.sort();
    assert_eq!(worker_preview, sync_preview);
    assert_eq!(worker_app.panel_face, sync_app.panel_face);
    assert_eq!(
        worker_app.panel_last_graph_running,
        sync_app.panel_last_graph_running
    );
    assert_eq!(worker_app.has_parallel_graph, sync_app.has_parallel_graph);
}

/// FR1-FR3: with a worker attached, the slow tick, the header's spec-review
/// feed, and the draws that used to query per frame (the prompt dialog's
/// pending sends, the hub legend's counts) touch no database on the
/// interface thread — the `with_ui_tick` guard panics naming the call site
/// if one slips through. The prompt draw still shows the pending send and
/// the header records the spec-review row exactly once.
#[test]
fn worker_tick_and_dialog_draws_touch_no_database() {
    use crate::db::scheduled_prompts::ScheduledPromptProvenance;
    use crate::tui::app::dialog::SimplePromptDialog;
    use crate::tui::ui::dialogs::{draw_hub, draw_simple_prompt_dialog};

    let db = test_db();
    let (mut app, _dir) = test_app(&db);

    // One live interactive session, selected in the sidebar.
    let agent = crate::tui::agent::InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        80,
        24,
        Some("sess-guard"),
        &[],
        ratatui::style::Color::White,
    )
    .expect("spawn stand-in session");
    let session_id = agent.id.clone();
    app.interactive_agents.push(agent);
    app.agents = vec![AgentEntry::Interactive(0)];
    app.selected = 0;

    // One pending send for the selected session, plus one spec-review feed row.
    let fire_at = chrono::Utc::now() + chrono::Duration::hours(1);
    db.insert_scheduled_prompt(
        "send-1",
        "run the build",
        &session_id,
        None,
        fire_at,
        None,
        None,
    )
    .unwrap();
    db.insert_scheduled_prompt(
        "review-1",
        "spec review finished\nall green",
        "other-session",
        None,
        fire_at,
        None,
        Some(&ScheduledPromptProvenance::spec_review()),
    )
    .unwrap();

    let (worker, snap_tx) = SnapshotWorker::fake();
    app.snapshot_worker = Some(worker);
    app.simple_prompt_dialog = Some(SimplePromptDialog::new());
    app.hub_open = true;
    app.hub.tab = HubTab::Missions;

    let request = app.build_snapshot_request();
    let snapshot = build_snapshot(&db, &mut WorkerState::default(), &request);
    assert_eq!(
        snapshot.pending_sends.len(),
        1,
        "snapshot carries the prompt send"
    );
    assert_eq!(
        snapshot.spec_review_sends.len(),
        1,
        "snapshot carries the spec-review feed row"
    );
    snap_tx.send(snapshot).unwrap();

    let theme = Theme::classic();
    let mut prompt_text = String::new();
    let mut hub_text = String::new();
    with_ui_tick(|| {
        app.refresh_slow().expect("worker refresh");
        // The header's fast-tick feed also stays off the database now.
        app.update_whimsg_context();
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                draw_simple_prompt_dialog(frame, &app, &theme);
            })
            .unwrap();
        prompt_text = text_of(terminal.backend().buffer());
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                draw_hub(frame, &mut app, &theme);
            })
            .unwrap();
        hub_text = text_of(terminal.backend().buffer());
        // A second slow tick with no new snapshot must not re-record the feed.
        app.refresh_slow().expect("second worker refresh");
    });

    assert_eq!(app.pending_sends_cache.len(), 1, "prompt rows swapped in");
    assert!(
        prompt_text.contains("run the build"),
        "prompt dialog still shows the pending send:\n{prompt_text}"
    );
    for label in ["Interactive", "Terminal", "BG", "Runs"] {
        assert!(
            hub_text.contains(label),
            "hub legend still shows {label}:\n{hub_text}"
        );
    }
    let feed: Vec<_> = app
        .recent_activity_events
        .iter()
        .filter(|event| event.summary.contains("spec review finished"))
        .collect();
    assert_eq!(feed.len(), 1, "spec-review feed recorded exactly once");

    for agent in &mut app.interactive_agents {
        agent.kill();
    }
}

fn text_of(buffer: &ratatui::buffer::Buffer) -> String {
    let mut out = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            out.push_str(buffer[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

/// FR2: the prompt dialog follows the selected session in worker mode — a
/// rebuilt snapshot for the new selection carries that session's sends, and
/// the draw (off the database via the `with_ui_tick` guard) shows them.
#[test]
fn worker_prompt_sends_follow_selection() {
    use crate::tui::app::dialog::SimplePromptDialog;
    use crate::tui::ui::dialogs::draw_simple_prompt_dialog;

    let db = test_db();
    let (mut app, _dir) = test_app(&db);
    let mut ids = Vec::new();
    for name in ["sess-alpha", "sess-beta"] {
        let agent = crate::tui::agent::InteractiveAgent::spawn_terminal(
            "cat",
            "/tmp",
            80,
            24,
            Some(name),
            &[],
            ratatui::style::Color::White,
        )
        .expect("spawn stand-in session");
        ids.push(agent.id.clone());
        app.interactive_agents.push(agent);
    }
    app.agents = vec![AgentEntry::Interactive(0), AgentEntry::Interactive(1)];

    let fire_at = chrono::Utc::now() + chrono::Duration::hours(1);
    db.insert_scheduled_prompt("send-a", "alpha task", &ids[0], None, fire_at, None, None)
        .unwrap();
    db.insert_scheduled_prompt("send-b", "beta task", &ids[1], None, fire_at, None, None)
        .unwrap();

    let (worker, snap_tx) = SnapshotWorker::fake();
    app.snapshot_worker = Some(worker);
    app.simple_prompt_dialog = Some(SimplePromptDialog::new());
    let theme = Theme::classic();

    let draw_prompt = |app: &App| -> String {
        let backend = ratatui::backend::TestBackend::new(100, 30);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                draw_simple_prompt_dialog(frame, app, &theme);
            })
            .unwrap();
        text_of(terminal.backend().buffer())
    };

    app.selected = 0;
    let request = app.build_snapshot_request();
    assert_eq!(request.pending_sends_session, Some(ids[0].clone()));
    snap_tx
        .send(build_snapshot(&db, &mut WorkerState::default(), &request))
        .unwrap();
    let mut first_text = String::new();
    with_ui_tick(|| {
        app.refresh_slow().expect("worker refresh");
        first_text = draw_prompt(&app);
    });
    assert!(
        first_text.contains("alpha task"),
        "first selection:\n{first_text}"
    );
    assert!(
        !first_text.contains("beta task"),
        "other session hidden:\n{first_text}"
    );

    app.selected = 1;
    let request = app.build_snapshot_request();
    assert_eq!(request.pending_sends_session, Some(ids[1].clone()));
    snap_tx
        .send(build_snapshot(&db, &mut WorkerState::default(), &request))
        .unwrap();
    let mut second_text = String::new();
    with_ui_tick(|| {
        app.refresh_slow().expect("worker refresh");
        second_text = draw_prompt(&app);
    });
    assert!(
        second_text.contains("beta task"),
        "second selection:\n{second_text}"
    );
    assert!(
        !second_text.contains("alpha task"),
        "old session hidden:\n{second_text}"
    );

    for agent in &mut app.interactive_agents {
        agent.kill();
    }
}

/// A dead worker retires itself and the tick falls back to synchronous reads.
#[test]
fn dead_worker_falls_back_to_sync() {
    let db = test_db();
    db.upsert_agent(&make_agent("bg-fallback")).unwrap();
    let (mut app, _data_dir) = test_app(&db);
    let (worker, snap_tx) = SnapshotWorker::fake();
    app.snapshot_worker = Some(worker);
    drop(snap_tx);

    app.refresh_slow().expect("fallback refresh");

    assert!(app.snapshot_worker.is_none());
    assert_eq!(background_agent_ids(&app), vec!["bg-fallback"]);
}

/// A swapped-in snapshot redraws: the fast tick reports dirty once, then the
/// flag is consumed.
#[test]
fn fast_tick_reports_a_fresh_snapshot() {
    let db = test_db();
    let (mut app, _data_dir) = test_app(&db);
    let (worker, snap_tx) = SnapshotWorker::fake();
    app.snapshot_worker = Some(worker);
    snap_tx.send(SlowSnapshot::default()).unwrap();

    app.refresh_slow().expect("worker refresh");
    assert!(app.snapshot_dirty);
    assert!(app.refresh_fast());
    assert!(!app.snapshot_dirty);
}

fn render_graph_face(app: &mut App, width: u16, height: u16) -> String {
    let theme = Theme::classic();
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| {
            let area = frame.area();
            draw_graph_cards(frame, area, app, &theme);
        })
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            out.push_str(buffer[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn running_subagent(id: &str, status: &str) -> SubagentCardInfo {
    SubagentCardInfo {
        id: id.to_string(),
        platform: "opencode".to_string(),
        model: Some("opus".to_string()),
        prompt_head: "reason about caching".to_string(),
        workdir: "/tmp/proj/alpha".to_string(),
        status: status.to_string(),
        started_at: chrono::Utc::now().to_rfc3339(),
        finished_at: None,
    }
}

/// A running subagent card renders after the graph cards, in the same
/// style, without joining the click map.
#[test]
fn graph_face_shows_running_subagent_card_with_graphs() {
    let db = test_db();
    let (mut app, _dir) = test_app(&db);
    let mut graph = make_graph("g1");
    graph.name = "Alpha".to_string();
    graph.status = GraphStatus::Running;
    app.graphs = vec![graph];
    app.graph_sidebar_meta.insert(
        "g1".into(),
        GraphSidebarMeta {
            last_activity: chrono::Utc::now(),
            ..Default::default()
        },
    );
    app.subagent_cards = vec![running_subagent("sub-1", "running")];

    let text = render_graph_face(&mut app, 40, 18);
    assert!(text.contains("▶ Alpha"), "missing graph card:\n{text}");
    assert!(
        text.contains("subagent opencode/opus"),
        "missing subagent header:\n{text}"
    );
    assert!(text.contains("proj/alpha"), "missing workdir tail:\n{text}");
    assert!(
        text.contains("reason about caching"),
        "missing prompt head:\n{text}"
    );
    assert_eq!(
        app.graph_card_click_map.len(),
        1,
        "subagent cards are not clickable:\n{text}"
    );
    assert_eq!(app.graph_face_total_lines, 12);
}

/// With no graphs the subagent card still renders and the "no graphs
/// yet" placeholder stays hidden; a finished run shows its total
/// duration as the compact label.
#[test]
fn graph_face_shows_subagent_card_without_graphs() {
    let db = test_db();
    let (mut app, _dir) = test_app(&db);
    app.graphs = Vec::new();
    app.subagent_cards = vec![SubagentCardInfo {
        status: "finished".to_string(),
        finished_at: Some("2026-01-01T00:05:00+00:00".to_string()),
        started_at: "2026-01-01T00:00:00+00:00".to_string(),
        model: None,
        ..running_subagent("sub-9", "finished")
    }];

    let text = render_graph_face(&mut app, 40, 12);
    assert!(
        !text.contains("no graphs yet"),
        "placeholder must hide when subagent cards exist:\n{text}"
    );
    assert!(
        text.contains("✓") && text.contains("subagent opencode"),
        "missing finished subagent card:\n{text}"
    );
    assert!(text.contains("5m"), "missing total duration:\n{text}");
    assert!(
        app.graph_card_click_map.is_empty(),
        "subagent cards are not clickable"
    );
    assert_eq!(app.graph_face_total_lines, 6);
}

/// The placeholder appears only when there are neither graph cards nor
/// subagent cards.
#[test]
fn graph_face_placeholder_only_when_no_graphs_and_no_subagents() {
    let db = test_db();
    let (mut app, _dir) = test_app(&db);
    app.graphs = Vec::new();
    app.subagent_cards = Vec::new();

    let text = render_graph_face(&mut app, 40, 12);
    assert!(
        text.contains("no graphs yet"),
        "missing placeholder:\n{text}"
    );
    assert_eq!(app.graph_face_total_lines, 0);
}

/// Both data paths carry the cards: the worker snapshot and the
/// synchronous refresh the snapshot apply path mirrors.
#[test]
fn snapshot_and_sync_refresh_carry_subagent_cards() {
    let db = test_db();
    let now = chrono::Utc::now();
    db.insert_subagent_run(NewSubagentRun {
        id: "sub-1",
        platform: "opencode",
        model: None,
        prompt: "do things\nmore detail",
        workdir: "/tmp/snap-test",
        started_at: &now.to_rfc3339(),
        expires_at: &(now + chrono::Duration::hours(1)).to_rfc3339(),
    })
    .unwrap();

    let (mut app, _dir) = test_app(&db);
    assert_eq!(
        app.subagent_cards.len(),
        1,
        "sync refresh fills subagent cards"
    );
    assert_eq!(app.subagent_cards[0].prompt_head, "do things");

    let request = app.build_snapshot_request();
    let snapshot = build_snapshot(&db, &mut WorkerState::default(), &request);
    assert_eq!(
        snapshot.subagent_runs.len(),
        1,
        "worker snapshot fills subagent runs"
    );
    app.apply_snapshot(snapshot).expect("apply snapshot");
    assert_eq!(
        app.subagent_cards.len(),
        1,
        "applied snapshot fills subagent cards"
    );
}
