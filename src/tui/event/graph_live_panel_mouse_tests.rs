use super::*;
use crate::db::Database;
use crate::domain::graphs::{GraphSpecStatus, GraphStatus};
use crate::tui::app::graph_live_state::{GraphLiveState, SpecQueueEntry};
use crate::tui::app::{AutomationKind, GraphLiveFocus};
use ratatui::crossterm::event::KeyCode;
use std::collections::HashMap;
use std::sync::Arc;
use tempfile::tempdir;

fn test_db() -> Arc<Database> {
    let path = crate::test_support::temp_db_path();
    Arc::new(Database::new(&path).expect("create test db"))
}

fn spec_entry(id: &str, status: GraphSpecStatus) -> SpecQueueEntry {
    SpecQueueEntry {
        spec_id: id.to_string(),
        spec_name: format!("Spec {id}"),
        status,
        failure_reason: None,
        spec_code: None,
        spec_type: None,
        spec_scope: None,
    }
}

/// Builds an App on the live graph view with a 3-spec queue and a marker
/// strip click map matching what `draw_graph_live_view` would have
/// produced for chips at columns `[0,3)`, `[4,7)`, `[8,11)` on row 5.
pub(super) fn app_on_graph_live_view() -> App {
    let db = test_db();
    let data_dir = tempdir().expect("create data dir");
    let mut app = App::new(
        Arc::clone(&db),
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .expect("create app");
    app.focus = Focus::Preview;
    app.sidebar_layer = SidebarLayer::Automation;
    app.automation_kind = AutomationKind::Graph;
    app.graph_live_state = Some(GraphLiveState {
        graph_id: "lp1".to_string(),
        graph_name: "graph".to_string(),
        graph_status: GraphStatus::Running,
        workdir: "/tmp".to_string(),
        trigger_type: "manual".to_string(),
        schedule_expr: None,
        watch_path: None,
        autorun_at: None,
        pause_waiting_for: Vec::new(),
        pending_approval: None,
        spec_queue: vec![
            spec_entry("s1", GraphSpecStatus::Completed),
            spec_entry("s2", GraphSpecStatus::Running),
            spec_entry("s3", GraphSpecStatus::Failed),
        ],
        done_count: 1,
        total_count: 3,
        current_spec_id: Some("s2".to_string()),
        effective_nodes: Vec::new(),
        effective_edges: Vec::new(),
        ensembles: Vec::new(),
        router_taken_routes: HashMap::new(),
        current_node_id: None,
        current_node_status: None,
        current_node_started_at: None,
        current_node_iteration: None,
        node_summaries: HashMap::new(),
        node_runs: Vec::new(),
    });

    app.last_panel_x = 0;
    app.last_panel_y = 2;
    app.last_panel_inner = (40, 20);
    app.graph_spec_strip_click_map = vec![
        ("s1".to_string(), 5, 0, 3),
        ("s2".to_string(), 5, 4, 7),
        ("s3".to_string(), 5, 8, 11),
    ];
    app.graph_spec_strip_capacity = 3;
    app
}

#[test]
fn clicking_a_marker_selects_that_spec_and_focuses_the_strip() {
    let mut app = app_on_graph_live_view();
    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 9,
        row: 5,
        modifiers: KeyModifiers::NONE,
    };
    let consumed = handle_graph_live_panel_mouse(&mut app, &mouse);

    assert!(consumed);
    assert_eq!(app.graph_spec_strip_selected.as_deref(), Some("s3"));
    assert_eq!(app.graph_live_focus, GraphLiveFocus::SpecStrip);
}

#[test]
fn clicking_the_gap_between_chips_is_not_consumed() {
    let mut app = app_on_graph_live_view();
    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 3,
        row: 5,
        modifiers: KeyModifiers::NONE,
    };
    let consumed = handle_graph_live_panel_mouse(&mut app, &mouse);

    assert!(!consumed);
    assert!(app.graph_spec_strip_selected.is_none());
}

#[test]
fn scroll_over_the_marker_row_pages_the_strip() {
    let mut app = app_on_graph_live_view();
    app.graph_spec_strip_capacity = 1; // force scrolling to matter
    let mouse = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 5,
        row: 5,
        modifiers: KeyModifiers::NONE,
    };
    let consumed = handle_graph_live_panel_mouse(&mut app, &mouse);

    assert!(consumed);
    assert_eq!(app.graph_spec_strip_scroll, 1);
}

#[test]
fn mouse_ignored_when_not_on_the_graph_live_view() {
    let mut app = app_on_graph_live_view();
    app.automation_kind = AutomationKind::Agent;
    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 9,
        row: 5,
        modifiers: KeyModifiers::NONE,
    };
    let consumed = handle_graph_live_panel_mouse(&mut app, &mouse);

    assert!(!consumed);
    assert!(app.graph_spec_strip_selected.is_none());
}

#[test]
fn clicking_a_node_box_selects_it_and_exits_follow() {
    let mut app = app_on_graph_live_view();
    app.graph_live_follow = true;
    app.graph_box_rects = vec![(
        "n_col".to_string(),
        ratatui::layout::Rect::new(10, 12, 16, 1),
    )];
    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 15,
        row: 12,
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_graph_live_panel_mouse(&mut app, &mouse));
    assert_eq!(app.graph_live_selected_node.as_deref(), Some("n_col"));
    assert!(!app.graph_live_follow);
}

#[test]
fn wheel_scroll_switches_to_inspecting() {
    let mut app = app_on_graph_live_view();
    app.graph_live_follow = true;
    app.graph_live_view_total_lines = 80;
    let mouse = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 10,
        row: 15,
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_graph_live_panel_mouse(&mut app, &mouse));
    assert!(!app.graph_live_follow);
    assert_eq!(app.graph_live_view_scroll, 3);
}

#[test]
fn clicking_an_ensemble_box_selects_its_first_member() {
    let mut app = app_on_graph_live_view();
    app.graph_live_follow = true;
    app.graph_live_state.as_mut().unwrap().ensembles.push(
        crate::tui::app::graph_live_state::EnsembleLiveInfo {
            ensemble_id: "ens1".to_string(),
            name: "Auditor".to_string(),
            join_node_id: "j1".to_string(),
            kind: crate::domain::graphs::EnsembleKind::Parallel,
            crew_name: None,
            members: vec![
                crate::tui::app::graph_live_state::EnsembleMemberLiveInfo {
                    node_id: "m1".to_string(),
                    label: "model-1".to_string(),
                    status: None,
                },
                crate::tui::app::graph_live_state::EnsembleMemberLiveInfo {
                    node_id: "m2".to_string(),
                    label: "model-2".to_string(),
                    status: None,
                },
            ],
            straggler_timeout_minutes: None,
            quorum_grace_minutes: None,
        },
    );
    app.graph_box_rects = vec![("ens1".to_string(), ratatui::layout::Rect::new(4, 10, 20, 1))];
    let mouse = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 8,
        row: 10,
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_graph_live_panel_mouse(&mut app, &mouse));
    assert_eq!(app.graph_live_selected_node.as_deref(), Some("m1"));
    assert!(!app.graph_live_follow);
}

#[test]
fn clicking_not_taken_header_toggles_and_selection_move_does_not() {
    let mut app = app_on_graph_live_view();
    app.graph_live_state
        .as_mut()
        .unwrap()
        .effective_nodes
        .push(crate::domain::graphs::GraphNode {
            id: "n2".to_string(),
            spec_id: Some("s1".to_string()),
            graph_id: None,
            name: "Build".to_string(),
            kind: crate::domain::graphs::GraphNodeKind::Agent,
            config: serde_json::json!({}),
            position: 0,
            created_at: chrono::Utc::now(),
        });
    app.last_panel_x = 0;
    app.last_panel_y = 0;
    app.last_panel_inner = (100, 30);
    let key = "n2:alt1:alt".to_string();
    app.graph_not_taken_rects = vec![(key.clone(), ratatui::layout::Rect::new(10, 12, 30, 1))];
    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 14,
        row: 12,
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_graph_live_panel_mouse(&mut app, &click));
    assert!(app.graph_expanded_not_taken.contains(&key));
    assert_eq!(
        app.graph_live_selected_not_taken.as_deref(),
        Some(key.as_str())
    );
    app.graph_live_navigate_sibling(true);
    assert!(
        app.graph_expanded_not_taken.contains(&key),
        "moving selection must not toggle folded state"
    );
    assert_eq!(app.graph_live_selected_not_taken, None);
    assert!(handle_graph_live_panel_mouse(&mut app, &click));
    assert!(!app.graph_expanded_not_taken.contains(&key));
}

#[test]
fn keyboard_nav_selects_not_taken_group_and_enter_toggles_it() {
    let mut app = app_on_graph_live_view();
    app.graph_live_state
        .as_mut()
        .unwrap()
        .effective_nodes
        .push(crate::domain::graphs::GraphNode {
            id: "n2".to_string(),
            spec_id: Some("s1".to_string()),
            graph_id: None,
            name: "Build".to_string(),
            kind: crate::domain::graphs::GraphNodeKind::Agent,
            config: serde_json::json!({}),
            position: 0,
            created_at: chrono::Utc::now(),
        });
    let key = "n2:alt1:alt".to_string();
    app.graph_not_taken_rects = vec![(key.clone(), ratatui::layout::Rect::new(10, 12, 30, 1))];
    app.graph_live_follow = false;
    app.graph_live_selected_node = Some("n2".to_string());
    app.graph_live_focus = crate::tui::app::types::GraphLiveFocus::Graph;

    // Moving down onto the group row selects it without expanding it.
    app.graph_live_navigate_sibling(true);
    assert_eq!(
        app.graph_live_selected_not_taken.as_deref(),
        Some(key.as_str())
    );
    assert!(!app.graph_expanded_not_taken.contains(&key));

    // Enter toggles the selected group row open and then closed.
    super::home_preview::handle_preview_key(&mut app, KeyCode::Enter, KeyModifiers::NONE)
        .expect("enter opens not-taken group");
    assert!(app.graph_expanded_not_taken.contains(&key));
    super::home_preview::handle_preview_key(&mut app, KeyCode::Enter, KeyModifiers::NONE)
        .expect("enter closes not-taken group");
    assert!(!app.graph_expanded_not_taken.contains(&key));

    // Moving away leaves it closed and clears the group selection.
    app.graph_live_navigate_sibling(true);
    assert_eq!(app.graph_live_selected_not_taken, None);
    assert!(!app.graph_expanded_not_taken.contains(&key));
}
