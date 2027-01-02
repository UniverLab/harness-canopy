//! Narrow single-pane keys: Enter/`l` opens a graph, Esc/F10 goes back,
//! and plain arrows scroll the open diagram while auto-following.

use super::*;

fn narrow_graph_app() -> App {
    let mut app = app_with_agents();
    app.focus = Focus::Preview;
    app.sidebar_layer = SidebarLayer::Automation;
    app.automation_kind = crate::tui::app::types::AutomationKind::Graph;
    app.term_width = 60;
    app.term_height = 24;
    app
}

#[test]
fn narrow_enter_opens_the_graph_in_the_content_pane() {
    let mut app = narrow_graph_app();
    assert!(!app.narrow_content_open);
    handle_preview_key(&mut app, KeyCode::Enter, KeyModifiers::NONE).unwrap();
    assert!(app.narrow_content_open);
    assert_eq!(app.graph_live_follow_anchor, None);
    assert_eq!(app.graph_live_view_scroll_x, 0);
}

#[test]
fn narrow_l_opens_the_graph_in_the_content_pane() {
    let mut app = narrow_graph_app();
    handle_preview_key(&mut app, KeyCode::Char('l'), KeyModifiers::NONE).unwrap();
    assert!(app.narrow_content_open);
}

#[test]
fn wide_enter_does_not_open_the_content_pane() {
    let mut app = narrow_graph_app();
    app.term_width = 160;
    handle_preview_key(&mut app, KeyCode::Char('l'), KeyModifiers::NONE).unwrap();
    assert!(!app.narrow_content_open);
}

#[test]
fn narrow_esc_first_unwinds_then_closes() {
    let mut app = narrow_graph_app();
    app.narrow_content_open = true;
    app.graph_live_follow = false;
    handle_preview_key(&mut app, KeyCode::Esc, KeyModifiers::NONE).unwrap();
    assert!(app.narrow_content_open, "unwind wins first");
    assert!(app.graph_live_follow);
    handle_preview_key(&mut app, KeyCode::Esc, KeyModifiers::NONE).unwrap();
    assert!(!app.narrow_content_open);
    assert!(matches!(app.focus, Focus::Preview));
}

#[test]
fn narrow_f10_closes_the_open_graph_without_going_home() {
    let mut app = narrow_graph_app();
    app.narrow_content_open = true;
    handle_preview_key(&mut app, KeyCode::F(10), KeyModifiers::NONE).unwrap();
    assert!(!app.narrow_content_open);
    assert!(matches!(app.focus, Focus::Preview));
}

#[test]
fn narrow_follow_arrows_scroll_the_diagram() {
    let mut app = narrow_graph_app();
    app.narrow_content_open = true;
    app.graph_live_follow = true;
    app.graph_live_view_total_lines = 100;
    app.last_panel_inner = (60, 20);
    app.graph_live_view_max_scroll_x = 40;

    app.graph_live_view_scroll = 10;
    handle_preview_key(&mut app, KeyCode::Up, KeyModifiers::NONE).unwrap();
    assert_eq!(app.graph_live_view_scroll, 7);
    assert!(!app.graph_live_follow);

    app.graph_live_follow = true;
    app.graph_live_view_scroll = 10;
    handle_preview_key(&mut app, KeyCode::Down, KeyModifiers::NONE).unwrap();
    assert_eq!(app.graph_live_view_scroll, 13);
    assert!(!app.graph_live_follow);

    app.graph_live_follow = true;
    app.graph_live_view_scroll_x = 10;
    handle_preview_key(&mut app, KeyCode::Left, KeyModifiers::NONE).unwrap();
    assert_eq!(app.graph_live_view_scroll_x, 6);
    assert!(!app.graph_live_follow);

    app.graph_live_follow = true;
    app.graph_live_view_scroll_x = 10;
    handle_preview_key(&mut app, KeyCode::Right, KeyModifiers::NONE).unwrap();
    assert_eq!(app.graph_live_view_scroll_x, 14);
    assert!(!app.graph_live_follow);

    app.agents = vec![
        AgentEntry::Agent(cron_agent("a1")),
        AgentEntry::Agent(cron_agent("a2")),
    ];
    app.selected = 0;
    app.graph_live_follow = true;
    app.graph_live_view_scroll = 10;
    handle_preview_key(&mut app, KeyCode::Char('j'), KeyModifiers::NONE).unwrap();
    assert_eq!(app.graph_live_view_scroll, 13);
    assert_eq!(app.selected, 0, "j must scroll diagram, not sidebar");

    app.graph_live_follow = true;
    app.graph_live_view_scroll = 10;
    handle_preview_key(&mut app, KeyCode::Char('k'), KeyModifiers::NONE).unwrap();
    assert_eq!(app.graph_live_view_scroll, 7);
    assert_eq!(app.selected, 0, "k must scroll diagram, not sidebar");
}

#[test]
fn wide_down_still_navigates_the_sidebar() {
    let mut app = narrow_graph_app();
    app.term_width = 160;
    app.narrow_content_open = false;
    app.sidebar_layer = SidebarLayer::Automation;
    app.agents = vec![
        AgentEntry::Agent(cron_agent("a1")),
        AgentEntry::Agent(cron_agent("a2")),
    ];
    app.selected = 0;
    handle_preview_key(&mut app, KeyCode::Down, KeyModifiers::NONE).unwrap();
    assert_eq!(app.selected, 1);
}

#[test]
fn f_key_returns_to_following_and_scroll_switches_to_inspecting() {
    let mut app = narrow_graph_app();
    app.narrow_content_open = true;
    app.graph_live_follow = true;
    app.graph_live_view_total_lines = 100;
    app.last_panel_inner = (60, 20);
    app.graph_live_view_scroll = 10;

    handle_preview_key(&mut app, KeyCode::Down, KeyModifiers::NONE).unwrap();
    assert!(!app.graph_live_follow, "scroll must switch to inspecting");

    handle_preview_key(&mut app, KeyCode::Char('f'), KeyModifiers::NONE).unwrap();
    assert!(app.graph_live_follow, "f must restore following");
    assert_eq!(app.graph_live_selected_node, None);
    assert_eq!(app.graph_live_follow_anchor, None);
}
