use super::*;
use crate::db::Database;
use crate::domain::models::{Agent, Cli, Trigger};
use chrono::Utc;
use ratatui::layout::Rect;
use std::sync::Arc;
use tempfile::tempdir;

fn test_db() -> Arc<Database> {
    let path = crate::test_support::temp_db_path();
    Arc::new(Database::new(&path).expect("create test db"))
}

fn cron_agent(id: &str) -> Agent {
    Agent {
        id: id.to_string(),
        prompt: "prompt".to_string(),
        trigger: Some(Trigger::Cron {
            schedule_expr: "0 9 * * *".to_string(),
        }),
        cli: Cli::new("claude"),
        model: None,
        effort: None,
        working_dir: None,
        enabled: true,
        enable_at: None,
        created_at: Utc::now(),
        log_path: "/tmp/test-sidebar-mouse.log".to_string(),
        timeout_minutes: 15,
        expires_at: None,
        last_run_at: None,
        last_run_ok: None,
        last_triggered_at: None,
        trigger_count: 0,
        action: crate::domain::models::AgentAction::Headless,
    }
}

/// Builds an App with `count` background agents and a `sidebar_click_map`
/// matching the row layout `draw_agent_list` produces (3-row cards, 1-row
/// gap): agent `i` occupies rows `[i*4, i*4+3)`.
fn app_with_agents(count: usize) -> App {
    let db = test_db();
    let data_dir = tempdir().expect("create data dir");
    let mut app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    app.agents = (0..count)
        .map(|i| AgentEntry::Agent(cron_agent(&format!("agent-{i}"))))
        .collect();
    app.sidebar_visible = true;
    app.sidebar_click_map = (0..count)
        .map(|i| (i, (i * 4) as u16, (i * 4 + 3) as u16))
        .collect();
    app.selected = 0;
    app.focus = Focus::Preview;
    app
}

#[test]
fn moved_updates_hovered_row_without_changing_selection() {
    let mut app = app_with_agents(3);
    assert_eq!(app.hovered_row, None);

    let mouse = MouseEvent {
        kind: MouseEventKind::Moved,
        column: 5,
        row: 5, // falls in agent #1's rows [4, 7)
        modifiers: KeyModifiers::NONE,
    };
    let consumed = handle_sidebar_mouse(&mut app, &mouse);

    assert!(consumed);
    assert_eq!(app.hovered_row, Some(1));
    assert_eq!(app.selected, 0, "hover must not change selection");
}

#[test]
fn left_click_selects_agent_under_cursor() {
    let mut app = app_with_agents(3);

    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 5,
        row: 9, // falls in agent #2's rows [8, 11)
        modifiers: KeyModifiers::NONE,
    };
    let consumed = handle_sidebar_mouse(&mut app, &mouse);

    assert!(consumed);
    assert_eq!(app.selected, 2);
    assert!(matches!(app.focus, Focus::Preview));
}

#[test]
fn left_click_on_already_selected_agent_enters_it() {
    let mut app = app_with_agents(3);
    app.selected = 2;

    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 5,
        row: 9, // agent #2 again
        modifiers: KeyModifiers::NONE,
    };
    handle_sidebar_mouse(&mut app, &mouse);

    assert_eq!(app.selected, 2);
    assert!(matches!(app.focus, Focus::Agent));
}

#[test]
fn scroll_down_increments_offset_within_bounds() {
    // 20 agents, 8 rows visible per the last render.
    let mut app = app_with_agents(20);
    app.sidebar_visible_capacity = 8;
    assert_eq!(app.sidebar_scroll_offset, 0);

    let mouse = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 5,
        row: 5,
        modifiers: KeyModifiers::NONE,
    };
    handle_sidebar_mouse(&mut app, &mouse);

    assert_eq!(app.sidebar_scroll_offset, 1);
}

#[test]
fn clamp_sidebar_scroll_never_exceeds_max_offset() {
    // total=20, max_visible=8 → max_offset=12.
    assert_eq!(clamp_sidebar_scroll(0, 20, 8, -1), 1);
    assert_eq!(clamp_sidebar_scroll(12, 20, 8, -1), 12);
    assert_eq!(clamp_sidebar_scroll(1, 20, 8, 1), 0);
    assert_eq!(clamp_sidebar_scroll(0, 20, 8, 1), 0);
}

#[test]
fn right_click_behaves_like_f2() {
    let mut via_key = app_with_agents(3);
    via_key.focus = Focus::Agent;
    let key_handled = handle_global_key(&mut via_key, KeyCode::F(2), KeyModifiers::NONE);

    let mut via_click = app_with_agents(3);
    via_click.focus = Focus::Agent;
    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Right),
        column: 5,
        row: 5,
        modifiers: KeyModifiers::NONE,
    };
    let click_handled = handle_sidebar_mouse(&mut via_click, &mouse);

    assert!(key_handled);
    assert!(click_handled);
    assert!(via_key.sidebar_layer == via_click.sidebar_layer);
    assert!(matches!(via_key.focus, Focus::Preview));
    assert!(matches!(via_click.focus, Focus::Preview));
}

#[test]
fn f2_cycles_sidebar_layer_skipping_empty_layers() {
    let mut app = app_with_agents(3);
    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Live);

    assert!(handle_global_key(
        &mut app,
        KeyCode::F(2),
        KeyModifiers::NONE
    ));
    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Automation);

    // Live and Knowledge are both empty, so a second press has nowhere
    // else to land and stays on Automation.
    assert!(handle_global_key(
        &mut app,
        KeyCode::F(2),
        KeyModifiers::NONE
    ));
    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Automation);
}

#[test]
fn f2_cycles_through_all_three_tabs_when_all_have_content() {
    // 3 background agents (Automation) from `app_with_agents`, plus an
    // interactive entry (Live) and a project (Knowledge) so every tab has
    // something to land on and the ring wraps all the way around.
    let mut app = app_with_agents(3);
    app.agents.push(AgentEntry::Interactive(0));
    app.projects
        .push(crate::domain::project::Project::new("/tmp/proj"));

    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Live);

    assert!(handle_global_key(
        &mut app,
        KeyCode::F(2),
        KeyModifiers::NONE
    ));
    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Automation);

    assert!(handle_global_key(
        &mut app,
        KeyCode::F(2),
        KeyModifiers::NONE
    ));
    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Knowledge);

    assert!(handle_global_key(
        &mut app,
        KeyCode::F(2),
        KeyModifiers::NONE
    ));
    assert_eq!(
        app.sidebar_layer,
        crate::tui::app::SidebarLayer::Live,
        "the ring wraps back to Live"
    );
}

#[test]
fn shift_arrows_step_one_sidebar_tab_each_way_and_wrap() {
    let mut app = app_with_agents(3);
    app.focus = Focus::Home;
    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Live);

    assert!(handle_global_key(
        &mut app,
        KeyCode::Right,
        KeyModifiers::SHIFT
    ));
    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Automation);

    // Knowledge is empty here — unlike F2, the arrow still lands on it.
    assert!(handle_global_key(
        &mut app,
        KeyCode::Right,
        KeyModifiers::SHIFT
    ));
    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Knowledge);
    assert!(
        matches!(app.focus, Focus::Home),
        "stepping from sidebar level must stay at sidebar level"
    );
    assert!(
        app.project_focus.is_none(),
        "arriving on Knowledge must not open its project tabs"
    );

    assert!(handle_global_key(
        &mut app,
        KeyCode::Right,
        KeyModifiers::SHIFT
    ));
    assert_eq!(
        app.sidebar_layer,
        crate::tui::app::SidebarLayer::Live,
        "stepping right off the end wraps to the first tab"
    );

    assert!(handle_global_key(
        &mut app,
        KeyCode::Left,
        KeyModifiers::SHIFT
    ));
    assert_eq!(
        app.sidebar_layer,
        crate::tui::app::SidebarLayer::Knowledge,
        "stepping left off the start wraps to the last tab"
    );
    assert!(
        matches!(app.focus, Focus::Home),
        "stepping from sidebar level must stay at sidebar level"
    );
    assert!(
        app.project_focus.is_none(),
        "arriving on Knowledge must not open its project tabs"
    );
}

#[test]
fn unshifted_arrows_do_not_switch_sidebar_tabs() {
    // Plain ←/→ belongs to the graph expand/collapse handler; only the
    // shifted pair is ours.
    let mut app = app_with_agents(3);
    app.focus = Focus::Home;
    assert!(!handle_global_key(
        &mut app,
        KeyCode::Right,
        KeyModifiers::NONE
    ));
    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Live);
}

#[test]
fn shift_arrows_step_sidebar_tab_inside_a_focused_agent() {
    // Functional requirement 1: the sidebar tab strip must be reachable
    // from focus, not only from Home/Preview, as long as nothing else
    // already owns Shift+←/→ there. Shift+arrows are frame
    // navigation: they select the tab and land at sidebar level, like a
    // click — entering the tab's panel is Enter's job.
    let mut app = app_with_agents(3);
    app.focus = Focus::Agent;
    app.selected = 0;

    assert!(handle_global_key(
        &mut app,
        KeyCode::Right,
        KeyModifiers::SHIFT
    ));

    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Automation);
    assert!(
        matches!(app.focus, Focus::Preview),
        "stepping tabs from focus must land at sidebar level, like a click"
    );
}

#[test]
fn shift_arrows_in_agent_focus_step_sidebar_tab_strip() {
    let mut app = app_with_agents(3);
    app.focus = Focus::Agent;

    assert!(handle_global_key(
        &mut app,
        KeyCode::Right,
        KeyModifiers::SHIFT
    ));
    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Automation);
    assert!(matches!(app.focus, Focus::Preview));

    app.focus = Focus::Agent;
    assert!(handle_global_key(
        &mut app,
        KeyCode::Left,
        KeyModifiers::SHIFT
    ));
    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Live);
    assert!(matches!(app.focus, Focus::Preview));
}

#[test]
fn clicking_a_sidebar_tab_switches_it() {
    let mut app = app_with_agents(3);
    app.sidebar_tab_click_map = vec![
        (crate::tui::app::SidebarLayer::Live, 0, 0, 11),
        (crate::tui::app::SidebarLayer::Automation, 0, 11, 22),
        (crate::tui::app::SidebarLayer::Knowledge, 0, 22, 33),
    ];
    app.focus = Focus::Agent;

    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 15, // inside the Automation cell [11, 22)
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    let consumed = handle_sidebar_mouse(&mut app, &mouse);

    assert!(consumed);
    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Automation);
    assert!(
        matches!(app.focus, Focus::Preview),
        "clicking a tab must back out of a deep Focus::Agent view"
    );
}

#[test]
fn clicking_an_empty_sidebar_tab_still_switches_to_it() {
    // Knowledge has no projects — a keyboard F2 cycle would skip it, but
    // a deliberate click on its label must still land there so the
    // empty state ("No registered projects") is reachable.
    let mut app = app_with_agents(3);
    app.sidebar_tab_click_map = vec![
        (crate::tui::app::SidebarLayer::Live, 0, 0, 11),
        (crate::tui::app::SidebarLayer::Automation, 0, 11, 22),
        (crate::tui::app::SidebarLayer::Knowledge, 0, 22, 33),
    ];

    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 25,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    handle_sidebar_mouse(&mut app, &mouse);

    assert_eq!(app.sidebar_layer, crate::tui::app::SidebarLayer::Knowledge);
}

#[test]
fn f6_no_longer_opens_a_panel_picker_in_preview_or_agent_focus() {
    // The F6 panel picker is retired: the pin lives in
    // F1 → Settings → TUI Appearance now. In both surfaces where F6
    // used to open the picker it must be a no-op — most visibly, the
    // global handler no longer claims the key.
    let mut preview = app_with_agents(1);
    assert!(matches!(preview.focus, Focus::Preview));
    assert!(
        !handle_global_key(&mut preview, KeyCode::F(6), KeyModifiers::NONE),
        "F6 must not be claimed by the global handler anymore"
    );
    handle_key(&mut preview, KeyCode::F(6), KeyModifiers::NONE).unwrap();
    assert!(!preview.hub_open, "F6 must not open the hub in Preview");
    assert!(
        matches!(preview.focus, Focus::Preview),
        "F6 must leave Preview untouched"
    );

    let mut agent = app_with_agents(1);
    agent.focus = Focus::Agent;
    assert!(
        !handle_global_key(&mut agent, KeyCode::F(6), KeyModifiers::NONE),
        "F6 must not be claimed by the global handler anymore"
    );
    handle_key(&mut agent, KeyCode::F(6), KeyModifiers::NONE).unwrap();
    assert!(!agent.hub_open, "F6 must not open the hub in Agent focus");
    assert!(
        matches!(agent.focus, Focus::Agent),
        "F6 must leave the focused session untouched"
    );
}

#[test]
fn f3_is_not_handled_and_reaches_focused_session() {
    let mut app = app_with_agents(1);
    let term = spawn_live_session("f3-forward");
    app.terminal_agents.push(term);
    app.reindex_sessions();
    app.selected = app
        .agents
        .iter()
        .position(|e| matches!(e, AgentEntry::Terminal(_)))
        .expect("terminal entry");
    app.focus = Focus::Agent;

    assert!(
        !handle_global_key(&mut app, KeyCode::F(3), KeyModifiers::NONE),
        "F3 must not be claimed by the global handler"
    );
    handle_key(&mut app, KeyCode::F(3), KeyModifiers::NONE).unwrap();
    assert!(matches!(app.focus, Focus::Agent));
    app.terminal_agents[0].kill();
}

// ── Per-section wheel scrolling (interactive / terminal / groups) ──

fn spawn_live_session(name: &str) -> crate::tui::agent::InteractiveAgent {
    crate::tui::agent::InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        80,
        24,
        Some(name),
        &[],
        ratatui::style::Color::White,
    )
    .expect("spawn test session")
}

/// Builds an App with `count` live interactive sessions, mirroring the
/// order `refresh_agents` produces (background rows first, then sessions).
fn app_with_live_sessions(count: usize) -> App {
    let db = test_db();
    let data_dir = tempdir().expect("create data dir");
    let mut app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    for i in 0..count {
        app.interactive_agents
            .push(spawn_live_session(&format!("live-{i}")));
        app.agents.push(AgentEntry::Interactive(i));
    }
    app.sidebar_visible = true;
    app.selected = 0;
    app.focus = Focus::Preview;
    app
}

fn kill_all_sessions(app: &mut App) {
    for agent in app.interactive_agents.iter_mut() {
        agent.kill();
    }
    for agent in app.terminal_agents.iter_mut() {
        agent.kill();
    }
}

fn wheel_at(column: u16, row: u16, down: bool, shift: bool) -> MouseEvent {
    MouseEvent {
        kind: if down {
            MouseEventKind::ScrollDown
        } else {
            MouseEventKind::ScrollUp
        },
        column,
        row,
        modifiers: if shift {
            KeyModifiers::SHIFT
        } else {
            KeyModifiers::NONE
        },
    }
}

#[test]
fn wheel_over_interactive_scrolls_to_end_and_stops() {
    let mut app = app_with_live_sessions(12);
    // Inner height 19 shows 5 cards: ((19 - 3) / 4) + 1.
    app.interactive_rect = Some(Rect::new(0, 1, 30, 19));
    let selected = app.selected;

    for _ in 0..30 {
        assert!(handle_sidebar_mouse(&mut app, &wheel_at(5, 5, true, false)));
    }
    assert_eq!(
        app.interactive_off,
        12 - 5,
        "wheel down stops at len - visible"
    );
    assert_eq!(
        app.selected, selected,
        "the wheel moves the view, never the cursor"
    );
    assert_eq!(app.terminal_off, 0);

    for _ in 0..30 {
        handle_sidebar_mouse(&mut app, &wheel_at(5, 5, false, false));
    }
    assert_eq!(app.interactive_off, 0);

    kill_all_sessions(&mut app);
}

#[test]
fn shift_wheel_over_interactive_scrolls_three_rows_per_notch() {
    let mut app = app_with_live_sessions(12);
    app.interactive_rect = Some(Rect::new(0, 1, 30, 19));

    handle_sidebar_mouse(&mut app, &wheel_at(5, 5, true, true));
    assert_eq!(app.interactive_off, 3);

    handle_sidebar_mouse(&mut app, &wheel_at(5, 5, false, true));
    assert_eq!(app.interactive_off, 0);

    kill_all_sessions(&mut app);
}

#[test]
fn wheel_over_terminal_scrolls_only_terminal_sessions() {
    let mut app = app_with_live_sessions(2);
    for i in 0..4 {
        app.terminal_agents
            .push(spawn_live_session(&format!("term-{i}")));
        app.agents.push(AgentEntry::Terminal(i));
    }
    app.interactive_rect = Some(Rect::new(0, 1, 30, 19));
    // Inner height 7 shows 2 cards: ((7 - 3) / 4) + 1.
    app.terminal_rect = Some(Rect::new(0, 30, 30, 7));

    for _ in 0..10 {
        assert!(handle_sidebar_mouse(
            &mut app,
            &wheel_at(5, 31, true, false)
        ));
    }
    assert_eq!(app.terminal_off, 4 - 2);
    assert_eq!(app.interactive_off, 0, "other sections stay put");

    kill_all_sessions(&mut app);
}

#[test]
fn keyboard_past_visible_window_bumps_interactive_offset() {
    let mut app = app_with_live_sessions(12);
    // Inner height 19 shows 5 cards.
    app.interactive_rect = Some(Rect::new(0, 1, 30, 19));

    for _ in 0..6 {
        app.select_next();
    }
    assert_eq!(app.selected, 6);
    assert_eq!(
        app.interactive_off, 2,
        "row 5 slides the window to 1, row 6 to 2"
    );

    kill_all_sessions(&mut app);
}

#[test]
fn closing_last_row_clamps_interactive_offset() {
    let mut app = app_with_live_sessions(12);
    app.interactive_rect = Some(Rect::new(0, 1, 30, 19));
    app.interactive_off = 7;
    app.selected = 11;

    app.terminate_focused_session();

    assert_eq!(app.interactive_agents.len(), 11);
    assert_eq!(app.interactive_off, 11 - 5);

    kill_all_sessions(&mut app);
}

#[test]
fn wheel_outside_section_rects_keeps_legacy_behavior() {
    let mut app = app_with_agents(20);
    app.sidebar_visible_capacity = 8;
    app.interactive_rect = Some(Rect::new(0, 1, 30, 3));

    let consumed = handle_sidebar_mouse(&mut app, &wheel_at(5, 50, true, false));

    assert!(consumed);
    assert_eq!(app.sidebar_scroll_offset, 1);
    assert_eq!(app.interactive_off, 0);
    assert_eq!(app.terminal_off, 0);
}

// ── Automation Graphs wheel scrolling & click alignment ────────────────────

fn make_graph(id: &str, created_at: chrono::DateTime<chrono::Utc>) -> crate::domain::graphs::Graph {
    crate::domain::graphs::Graph {
        trigger_prompt: None,
        archived: false,
        paused_by_reconciliation: false,
        allow_dirty_start: false,
        approval_mode: crate::domain::graphs::ApprovalMode::Gate,
        infra_node_id: None,
        id: id.to_string(),
        name: format!("Graph {id}"),
        description: None,
        workdir: "/tmp".to_string(),
        status: crate::domain::graphs::GraphStatus::Running,
        trigger: None,
        created_at,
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

/// Builds an App with `count` graphs ordered newest-first (`g-0` .. `g-{count-1}`).
fn app_with_automation_graphs(count: usize) -> App {
    let db = test_db();
    let base = chrono::Utc::now();
    for i in 0..count {
        let g = make_graph(
            &format!("g-{i}"),
            base - chrono::Duration::minutes(i as i64),
        );
        db.insert_graph(&g).expect("insert graph");
    }
    let data_dir = tempdir().expect("create data dir");
    let mut app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    app.sidebar_visible = true;
    app.sidebar_layer = crate::tui::app::SidebarLayer::Automation;
    app.automation_kind = crate::tui::app::AutomationKind::Graph;
    app.selected_graph_id = (count > 0).then(|| "g-0".to_string());
    app.focus = Focus::Preview;
    app
}

#[test]
fn sidebar_scroll_automation_wheel_steps_1_and_3() {
    let mut app = app_with_automation_graphs(10);
    // Inner height 7 shows 2 cards: ((7 - 3) / 4) + 1.
    app.automation_graphs_rect = Some(Rect::new(0, 10, 30, 7));
    let selected_id = app.selected_graph_id.clone();
    let selected_idx = app.selected;

    assert!(handle_sidebar_mouse(
        &mut app,
        &wheel_at(5, 11, true, false)
    ));
    assert_eq!(app.automation_graphs_off, 1);

    assert!(handle_sidebar_mouse(&mut app, &wheel_at(5, 11, true, true)));
    assert_eq!(app.automation_graphs_off, 4);

    // Wheel down clamps at len - visible = 10 - 2 = 8.
    for _ in 0..10 {
        assert!(handle_sidebar_mouse(
            &mut app,
            &wheel_at(5, 11, true, false)
        ));
    }
    assert_eq!(app.automation_graphs_off, 8);

    assert!(handle_sidebar_mouse(
        &mut app,
        &wheel_at(5, 11, false, false)
    ));
    assert_eq!(app.automation_graphs_off, 7);

    // Wheel up clamps at 0.
    for _ in 0..10 {
        assert!(handle_sidebar_mouse(
            &mut app,
            &wheel_at(5, 11, false, true)
        ));
    }
    assert_eq!(app.automation_graphs_off, 0);

    assert_eq!(
        app.selected_graph_id, selected_id,
        "wheel must not move graph cursor"
    );
    assert_eq!(
        app.selected, selected_idx,
        "wheel must not move agent cursor"
    );
    assert_eq!(app.sidebar_scroll_offset, 0);
}

#[test]
fn sidebar_scroll_live_sections_unaffected() {
    let mut app = app_with_live_sessions(12);
    let base = chrono::Utc::now();
    for i in 0..6 {
        let g = make_graph(
            &format!("g-{i}"),
            base - chrono::Duration::minutes(i as i64),
        );
        app.db.insert_graph(&g).expect("insert graph");
    }
    app.refresh_graphs().expect("refresh graphs");
    app.sidebar_layer = crate::tui::app::SidebarLayer::Live;
    app.interactive_rect = Some(Rect::new(0, 1, 30, 19));
    app.terminal_rect = Some(Rect::new(0, 22, 30, 7));
    // Overlapping rect on Automation must not intercept Live tab wheel events.
    app.automation_graphs_rect = Some(Rect::new(0, 1, 30, 19));

    assert!(handle_sidebar_mouse(&mut app, &wheel_at(5, 5, true, false)));
    assert_eq!(app.interactive_off, 1);
    assert_eq!(app.automation_graphs_off, 0);

    assert!(handle_sidebar_mouse(&mut app, &wheel_at(5, 5, true, true)));
    assert_eq!(app.interactive_off, 4);
    assert_eq!(app.automation_graphs_off, 0);

    kill_all_sessions(&mut app);
}

#[test]
fn sidebar_mouse_automation_click_after_scroll_selects_exact_graph() {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    let mut app = app_with_automation_graphs(12);
    app.automation_graphs_off = 3;

    let backend = TestBackend::new(120, 30);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| crate::tui::ui::draw(frame, &mut app))
        .expect("draw");

    let rect = app
        .automation_graphs_rect
        .expect("draw must record automation_graphs_rect");
    assert_eq!(
        app.automation_graphs_off, 3,
        "test viewport must fit off=3 without clamping"
    );

    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: rect.x + 1,
        row: rect.y,
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_sidebar_mouse(&mut app, &click));
    assert_eq!(
        app.selected_graph_id.as_deref(),
        Some("g-3"),
        "clicking row 0 while scrolled to offset 3 must select g-3"
    );
}
