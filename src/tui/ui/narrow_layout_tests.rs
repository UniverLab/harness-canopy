//! Narrow single-pane layout: one full-width pane under 80 columns, with the
//! sidebar while browsing and the content once an item is opened.

use super::draw;
use super::footer::draw_footer;
use super::layout::{layout_mode, narrow_pane, LayoutMode, NarrowPane};
use super::theme::Theme;
use super::SIDEBAR_WIDTH;
use crate::domain::graphs::{
    GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphRunStatus, GraphSpecStatus,
    GraphStatus,
};
use crate::tui::app::graph_live_state::{GraphLiveState, SpecQueueEntry};
use crate::tui::app::types::{App, AutomationKind, Focus, SidebarLayer};
use chrono::Utc;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use serde_json::json;

fn test_app() -> (App, tempfile::TempDir) {
    let path = crate::test_support::temp_db_path();
    let db = std::sync::Arc::new(crate::db::Database::new(&path).unwrap());
    let data_dir = tempfile::tempdir().unwrap();
    let app = App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .unwrap();
    (app, data_dir)
}

fn render(width: u16, height: u16, app: &mut App) -> Terminal<TestBackend> {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| draw(frame, app)).unwrap();
    terminal
}

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buffer = terminal.backend().buffer().clone();
    let mut text = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            text.push_str(buffer[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

fn chain_state(specs: usize, nodes: usize, current: Option<&str>) -> GraphLiveState {
    GraphLiveState {
        graph_id: "g1".to_string(),
        graph_name: "nightly".to_string(),
        graph_status: GraphStatus::Running,
        workdir: "/tmp".to_string(),
        trigger_type: "manual".to_string(),
        schedule_expr: None,
        watch_path: None,
        autorun_at: None,
        spec_queue: (0..specs)
            .map(|i| SpecQueueEntry {
                spec_id: format!("s{i}"),
                spec_name: format!("spec number {i} with a long name"),
                status: if i == 1 {
                    GraphSpecStatus::Running
                } else {
                    GraphSpecStatus::Pending
                },
                failure_reason: None,
                spec_code: None,
                spec_type: None,
                spec_scope: None,
            })
            .collect(),
        done_count: 0,
        total_count: specs,
        current_spec_id: Some("s1".to_string()),
        effective_nodes: (0..nodes)
            .map(|i| GraphNode {
                id: format!("n{i}"),
                spec_id: Some("s1".to_string()),
                graph_id: None,
                name: format!("node {i}"),
                kind: GraphNodeKind::Agent,
                config: json!({}),
                position: i as i64,
                created_at: Utc::now(),
            })
            .collect(),
        effective_edges: (0..nodes.saturating_sub(1))
            .map(|i| GraphEdge {
                id: format!("e{i}"),
                spec_id: Some("s1".to_string()),
                graph_id: None,
                from_node: format!("n{i}"),
                to_node: format!("n{}", i + 1),
                condition: GraphEdgeCondition::Pass,
            })
            .collect(),
        ensembles: Vec::new(),
        router_taken_routes: Default::default(),
        pause_waiting_for: Vec::new(),
        pending_approval: None,
        current_node_id: current.map(str::to_string),
        current_node_status: current.map(|_| GraphRunStatus::Running),
        current_node_started_at: None,
        current_node_iteration: None,
    }
}

/// A graph open in the narrow content pane: Preview background, content flag
/// set, live snapshot present.
fn open_graph_app(state: GraphLiveState) -> (App, tempfile::TempDir) {
    let (mut app, data_dir) = test_app();
    // One project so the panel draws the graph instead of the home fallback.
    app.projects = vec![crate::domain::project::Project::new(
        "/tmp/narrow-graph-proj",
    )];
    app.focus = Focus::Preview;
    app.sidebar_layer = SidebarLayer::Automation;
    app.automation_kind = AutomationKind::Graph;
    app.narrow_content_open = true;
    app.graph_live_state = Some(state);
    app.graph_live_follow = true;
    (app, data_dir)
}

fn footer_text(width: u16, app: &App) -> String {
    let theme = Theme::classic();
    let backend = TestBackend::new(width, 1);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| {
            let area = frame.area();
            draw_footer(frame, area, app, &theme);
        })
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..buffer.area.width)
        .map(|x| buffer[(x, 0)].symbol())
        .collect::<String>()
}

#[test]
fn layout_mode_splits_at_80_columns() {
    assert_eq!(layout_mode(0), LayoutMode::Wide);
    assert_eq!(layout_mode(1), LayoutMode::Narrow);
    assert_eq!(layout_mode(40), LayoutMode::Narrow);
    assert_eq!(layout_mode(79), LayoutMode::Narrow);
    assert_eq!(layout_mode(80), LayoutMode::Wide);
    assert_eq!(layout_mode(160), LayoutMode::Wide);
}

#[test]
fn narrow_pane_shows_sidebar_until_something_opens() {
    let (mut app, _data_dir) = test_app();
    assert_eq!(narrow_pane(&app), NarrowPane::Sidebar);

    app.focus = Focus::Agent;
    assert_eq!(narrow_pane(&app), NarrowPane::Content);

    app.focus = Focus::Preview;
    app.narrow_content_open = true;
    assert_eq!(narrow_pane(&app), NarrowPane::Content);

    app.narrow_content_open = false;
    app.playground_active = true;
    assert_eq!(narrow_pane(&app), NarrowPane::Content);
}

#[test]
fn narrow_widths_draw_the_full_width_sidebar_with_whole_tabs() {
    for width in [40u16, 60, 79] {
        let (mut app, _data_dir) = test_app();
        let terminal = render(width, 24, &mut app);
        let text = buffer_text(&terminal);
        for tab in ["Live", "Automation", "Knowledge"] {
            assert!(
                text.contains(tab),
                "{width}: tab {tab} must be whole in:\n{text}"
            );
        }
        assert!(
            !app.sidebar_tab_click_map.is_empty(),
            "{width}: sidebar tab hit map must be populated"
        );
    }
}

#[test]
fn wide_widths_keep_the_two_pane_split() {
    for width in [80u16, 160] {
        let (mut app, _data_dir) = test_app();
        app.sidebar_visible = true;
        let terminal = render(width, 40, &mut app);
        let buffer = terminal.backend().buffer().clone();
        let boundary_x = SIDEBAR_WIDTH - 1;
        assert!(
            (1..39).any(|y| {
                buffer[(boundary_x, y)].bg == app.theme.sidebar_bg
                    && buffer[(SIDEBAR_WIDTH, y)].bg == app.theme.panel_bg
            }),
            "{width}: sidebar/content boundary must stay at {SIDEBAR_WIDTH}"
        );
        assert!(
            !app.sidebar_tab_click_map.is_empty(),
            "{width}: sidebar tab hit map must be populated"
        );
        let text = buffer_text(&terminal);
        for tab in ["Live", "Automation", "Knowledge"] {
            assert!(
                text.contains(tab),
                "{width}: tab {tab} must render in the sidebar:\n{text}"
            );
        }
    }
}

#[test]
fn below_40_columns_does_not_panic() {
    for width in [20u16, 30, 39] {
        let (mut app, _data_dir) = test_app();
        let terminal = render(width, 24, &mut app);
        assert_eq!(terminal.backend().buffer().area.width, width);
    }
}

#[test]
fn narrow_content_draw_hides_the_sidebar_hit_state() {
    let (mut app, _data_dir) = open_graph_app(chain_state(2, 3, Some("n1")));
    render(60, 24, &mut app);
    assert!(app.sidebar_click_map.is_empty());
    assert!(app.sidebar_tab_click_map.is_empty());
    assert_eq!(app.sidebar_visible_capacity, 0);
    assert_eq!(app.last_sync_area, None);
    assert!(
        !app.graph_spec_strip_click_map.is_empty(),
        "the open graph must keep its own hit state"
    );
}

#[test]
fn narrow_sidebar_draw_spans_the_full_width() {
    let (mut app, _data_dir) = test_app();
    render(60, 24, &mut app);
    let end = app
        .sidebar_tab_click_map
        .iter()
        .map(|&(_, _, _, end)| end)
        .max()
        .unwrap_or(0);
    assert_eq!(end, 60, "sidebar hit areas must span the pane");
}

#[test]
fn open_graph_draw_shows_name_state_progress_and_a_two_row_strip() {
    for width in [40u16, 60, 79, 80, 160] {
        let (mut app, _data_dir) = open_graph_app(chain_state(5, 3, Some("n1")));
        app.sidebar_visible = true;
        app.graph_spec_strip_selected = Some("s3".to_string());
        let terminal = render(width, 24, &mut app);
        let text = buffer_text(&terminal);
        assert!(
            text.contains("nightly"),
            "{width}: graph name missing:\n{text}"
        );
        assert!(
            text.contains("running"),
            "{width}: graph state missing:\n{text}"
        );
        assert!(
            text.contains("0/5 specs"),
            "{width}: progress missing:\n{text}"
        );
        assert!(
            text.contains("Graph"),
            "{width}: diagram heading missing:\n{text}"
        );
        if width < 80 {
            assert!(
                app.sidebar_click_map.is_empty() && app.sidebar_tab_click_map.is_empty(),
                "{width}: narrow open graph must hide sidebar hit state"
            );
            assert_eq!(app.last_sync_area, None, "{width}: sync panel hidden");
            assert_eq!(app.graph_spec_strip_click_map.len(), 1, "{width}: one chip");
            assert_eq!(app.graph_spec_strip_capacity, 1, "{width}: capacity 1");
            assert_eq!(
                app.graph_spec_strip_click_map[0].0, "s1",
                "{width}: current spec stays visible even when s3 is selected"
            );
            let buf = terminal.backend().buffer();
            let row_str = |y: u16| -> String { (0..width).map(|x| buf[(x, y)].symbol()).collect() };
            let header_row = (0..buf.area.height)
                .find(|&y| row_str(y).contains("nightly"))
                .expect("narrow header row with graph name");
            let heading_row = (0..buf.area.height)
                .find(|&y| row_str(y).contains("Graph"))
                .expect("diagram heading row");
            let chip_row = app.graph_spec_strip_click_map[0].1;
            assert_eq!(
                chip_row,
                header_row + 1,
                "{width}: spec strip must start right below the header"
            );
            assert!(
                heading_row > chip_row && heading_row - chip_row <= 2,
                "{width}: narrow spec strip must occupy at most 2 rows (header={header_row}, chip={chip_row}, heading={heading_row}):\n{text}"
            );
        } else {
            assert!(
                !app.sidebar_tab_click_map.is_empty(),
                "{width}: wide open graph keeps the sidebar visible"
            );
            assert!(
                !app.graph_spec_strip_click_map.is_empty(),
                "{width}: wide open graph keeps its spec strip hit state"
            );
        }
    }
}

#[test]
fn open_graph_draw_starts_on_the_running_node() {
    let (mut app, _data_dir) = open_graph_app(chain_state(2, 10, Some("n8")));
    app.graph_live_follow_anchor = None;
    app.graph_live_view_scroll = 0;
    let terminal = render(60, 24, &mut app);
    let text = buffer_text(&terminal);
    assert_eq!(app.graph_live_follow_anchor.as_deref(), Some("n8"));
    assert!(
        app.graph_live_view_scroll > 0,
        "a far running node must recentre the scroll"
    );
    assert!(
        text.contains("node 8"),
        "the running node must be visible in the initial viewport:\n{text}"
    );
}

#[test]
fn open_graph_draw_centres_horizontally_on_the_right_branch_node() {
    let mut state = chain_state(1, 0, Some("right"));
    state.effective_nodes = vec![
        GraphNode {
            id: "root".to_string(),
            spec_id: Some("s0".to_string()),
            graph_id: None,
            name: "root".to_string(),
            kind: GraphNodeKind::Router,
            config: json!({}),
            position: 0,
            created_at: Utc::now(),
        },
        GraphNode {
            id: "left".to_string(),
            spec_id: Some("s0".to_string()),
            graph_id: None,
            name: "LEFT_BRANCH".to_string(),
            kind: GraphNodeKind::Agent,
            config: json!({}),
            position: 1,
            created_at: Utc::now(),
        },
        GraphNode {
            id: "right".to_string(),
            spec_id: Some("s0".to_string()),
            graph_id: None,
            name: "RIGHT_BRANCH".to_string(),
            kind: GraphNodeKind::Agent,
            config: json!({}),
            position: 2,
            created_at: Utc::now(),
        },
    ];
    state.effective_edges = vec![
        GraphEdge {
            id: "e1".to_string(),
            spec_id: Some("s0".to_string()),
            graph_id: None,
            from_node: "root".to_string(),
            to_node: "left".to_string(),
            condition: GraphEdgeCondition::Pass,
        },
        GraphEdge {
            id: "e2".to_string(),
            spec_id: Some("s0".to_string()),
            graph_id: None,
            from_node: "root".to_string(),
            to_node: "right".to_string(),
            condition: GraphEdgeCondition::Fail,
        },
    ];
    state.current_spec_id = Some("s0".to_string());
    let (mut app, _data_dir) = open_graph_app(state);
    app.graph_live_follow_anchor = None;
    app.graph_live_view_scroll_x = 0;

    let terminal = render(40, 24, &mut app);
    let text = buffer_text(&terminal);
    assert!(
        app.graph_live_view_scroll_x > 0,
        "right-branch running node must scroll right, got scroll_x=0 (max={}):\n{text}",
        app.graph_live_view_max_scroll_x
    );
    assert!(
        text.contains("RIGHT_BRANCH"),
        "right-branch running node must be visible:\n{text}"
    );
}

#[test]
fn open_graph_draw_keeps_a_manual_selection_visible() {
    let (mut app, _data_dir) = open_graph_app(chain_state(2, 10, Some("n1")));
    app.graph_live_follow = false;
    app.graph_live_selected_node = Some("n8".to_string());
    app.graph_live_view_scroll = 0;
    let terminal = render(60, 24, &mut app);
    let text = buffer_text(&terminal);
    assert!(
        text.contains("node 8"),
        "manual selection must scroll into view:\n{text}"
    );
}

#[test]
fn resizing_across_the_limit_keeps_selection_focus_and_scroll() {
    let (mut app, _data_dir) = open_graph_app(chain_state(2, 12, Some("n8")));
    app.selected_graph_id = Some("g1".to_string());
    app.graph_live_view_scroll = 5;
    render(160, 30, &mut app);
    let wide = (
        app.selected_graph_id.clone(),
        app.focus,
        app.graph_live_view_scroll,
        app.graph_live_follow_anchor.clone(),
    );
    render(60, 24, &mut app);
    assert!(app.narrow_content_open);
    assert_eq!(app.selected_graph_id, wide.0);
    assert_eq!(
        std::mem::discriminant(&app.focus),
        std::mem::discriminant(&wide.1)
    );
    assert_eq!(app.graph_live_view_scroll, wide.2);
    assert_eq!(app.graph_live_follow_anchor, wide.3);

    // Resize back above the limit: state stays intact and the sidebar returns.
    render(160, 30, &mut app);
    assert!(app.sidebar_visible);
    assert!(!app.sidebar_tab_click_map.is_empty());
    assert_eq!(app.selected_graph_id, wide.0);
    assert_eq!(
        std::mem::discriminant(&app.focus),
        std::mem::discriminant(&wide.1)
    );
    assert_eq!(app.graph_live_view_scroll, wide.2);
    assert_eq!(app.graph_live_follow_anchor, wide.3);
}

#[test]
fn content_pane_sizes_the_session_to_the_full_width() {
    let agent = crate::tui::agent::InteractiveAgent::spawn(
        crate::domain::models::Cli::new("cat"),
        env!("CARGO_MANIFEST_DIR"),
        12,
        6,
        None,
        None,
        ratatui::style::Color::Reset,
        Some("narrow-session-size"),
        None,
        &[],
        None,
        None,
        None,
        false,
    )
    .expect("spawn cat as a stand-in interactive session");
    let session_id = agent.id.clone();
    let hub_session = crate::sessions::client::test_client()
        .hub
        .get(&session_id)
        .expect("spawned session must exist in the test hub");

    let mut agent_slot = Some(agent);
    for width in [40u16, 60, 79, 80, 160] {
        let live_agent = agent_slot.take().expect("agent moved back each iteration");
        let marker = format!("OPEN_PTY_{width}");
        // Place the marker on row 2 so Theme::modern()'s 1-cell focus rail
        // at (area.x, area.y) does not overlap column 0 of the text.
        live_agent
            .vt
            .lock()
            .expect("vt lock")
            .process(format!("\x1b[2J\x1b[2;1H{marker}\r\n").as_bytes());

        let (mut app, _data_dir) = test_app();
        app.theme = Theme::modern();
        app.sidebar_visible = true;
        app.interactive_agents = vec![live_agent];
        app.agents = vec![crate::tui::app::types::AgentEntry::Interactive(0)];
        app.selected = 0;
        app.focus = Focus::Agent;

        let terminal = render(width, 24, &mut app);
        let text = buffer_text(&terminal);
        assert_eq!(
            app.home_brain_rect, None,
            "{width}: open session must not render the home fallback"
        );
        assert!(
            text.contains(&marker),
            "{width}: open session must render its VT output ({marker}) in:\n{text}"
        );

        let expected = if width < 80 {
            assert_eq!(app.last_sync_area, None, "{width}: sync panel hidden");
            assert!(
                app.sidebar_tab_click_map.is_empty(),
                "{width}: narrow open session hides sidebar hit state"
            );
            (width, 22)
        } else {
            let sync_w = app.last_sync_area.map_or(0, |r| r.width);
            assert!(
                !app.sidebar_tab_click_map.is_empty(),
                "{width}: wide open session keeps the sidebar visible"
            );
            let buffer = terminal.backend().buffer().clone();
            let boundary_x = SIDEBAR_WIDTH - 1;
            assert_eq!(
                app.last_panel_x, SIDEBAR_WIDTH,
                "{width}: wide session pane must start right after the sidebar"
            );
            assert!(
                (1..23).any(|y| {
                    buffer[(boundary_x, y)].bg == app.theme.sidebar_bg
                        && buffer[(SIDEBAR_WIDTH, y)].bg == app.theme.header_color
                        && buffer[(SIDEBAR_WIDTH + 1, y)].bg == ratatui::style::Color::Reset
                }),
                "{width}: sidebar/session boundary (with modern focus rail) must stay at {SIDEBAR_WIDTH} (row 1 bgs: left={:?}, rail={:?}, session={:?})",
                buffer[(boundary_x, 1)].bg,
                buffer[(SIDEBAR_WIDTH, 1)].bg,
                buffer[(SIDEBAR_WIDTH + 1, 1)].bg,
            );
            (width - SIDEBAR_WIDTH - sync_w, 22)
        };

        assert_eq!(
            app.last_panel_inner, expected,
            "{width}: session pane must match expected inner size"
        );

        app.resize_interactive_agents();
        let sized = &app.interactive_agents[0];
        assert_eq!(
            (sized.last_pty_cols, sized.last_pty_rows),
            expected,
            "{width}: session PTY tracking must match full pane size"
        );
        assert_eq!(
            sized.vt.lock().expect("vt lock").screen().size(),
            (expected.1, expected.0),
            "{width}: session VT screen must match full pane size"
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let item = hub_session.item();
            if (item.cols, item.rows) == expected {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{width}: timed out waiting for hub PTY size {expected:?}, got ({}, {})",
                item.cols,
                item.rows
            );
            std::thread::sleep(std::time::Duration::from_millis(15));
        }

        agent_slot = app.interactive_agents.pop();
    }

    if let Some(mut live_agent) = agent_slot {
        live_agent.kill();
    }
}

struct FixedParticles(Vec<crate::tui::atmosphere::Particle>);

impl crate::tui::atmosphere::Scene for FixedParticles {
    fn tick(
        &mut self,
        _delta_secs: f32,
        _area: ratatui::layout::Rect,
        _ctx: &mut crate::tui::atmosphere::AtmosphereCtx,
    ) {
    }

    fn particles(&self) -> Vec<crate::tui::atmosphere::Particle> {
        self.0.clone()
    }

    fn is_active(&self) -> bool {
        true
    }
}

#[test]
fn frame_render_leaves_text_intact_under_atmosphere_particle() {
    use ratatui::style::{Color, Modifier};

    for width in [40u16, 60, 79, 80, 160] {
        let (mut app, _data_dir) = open_graph_app(chain_state(3, 3, Some("n1")));
        app.sidebar_visible = true;
        app.atmosphere_hidden = false;
        app.tui_settings.atmosphere = true;
        app.tui_settings.animations = crate::domain::canopy_config::AnimationsMode::Off;

        let probe = render(width, 24, &mut app);
        let buf = probe.backend().buffer();
        let panel_bg = app.theme.panel_bg;

        // Locate a real rendered text cell (the "n" in "nightly") and an
        // empty ground cell (space on panel_bg/Reset) in the same frame.
        let mut text_cell = None;
        let mut empty_cell = None;
        for y in 0..buf.area.height {
            let row_text: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
            if text_cell.is_none() {
                if let Some(byte_idx) = row_text.find("nightly") {
                    let x = row_text[..byte_idx].chars().count() as u16;
                    text_cell = Some((x, y, buf[(x, y)].symbol().to_string()));
                }
            }
            if empty_cell.is_none() {
                for x in 0..buf.area.width {
                    let cell = &buf[(x, y)];
                    let empty = cell.symbol() == " " || cell.symbol().is_empty();
                    let marked = cell.modifier.contains(Modifier::REVERSED);
                    let ground = cell.bg == Color::Reset || cell.bg == panel_bg;
                    if empty && !marked && ground {
                        empty_cell = Some((x, y));
                        break;
                    }
                }
            }
        }
        let (tx, ty, expected_sym) =
            text_cell.unwrap_or_else(|| panic!("{width}: expected graph name text in frame"));
        let (ex, ey) =
            empty_cell.unwrap_or_else(|| panic!("{width}: expected an empty ground cell in frame"));

        app.atmosphere =
            crate::tui::atmosphere::SceneManager::with_test_scene(Box::new(FixedParticles(vec![
                crate::tui::atmosphere::Particle {
                    col: tx,
                    row: ty,
                    symbol: "✦",
                    color: Color::White,
                    bg: None,
                },
                crate::tui::atmosphere::Particle {
                    col: ex,
                    row: ey,
                    symbol: "✦",
                    color: Color::White,
                    bg: None,
                },
            ])));

        let rendered = render(width, 24, &mut app);
        let after = rendered.backend().buffer();
        assert_eq!(
            after[(tx, ty)].symbol(),
            expected_sym,
            "{width}: particle must not overwrite text cell ({tx}, {ty})"
        );
        assert_eq!(
            after[(ex, ey)].symbol(),
            "✦",
            "{width}: atmosphere overlay must still paint empty ground cell ({ex}, {ey})"
        );
    }
}

#[test]
fn footer_narrow_sidebar_leads_with_enter_open() {
    let (mut app, _data_dir) = test_app();
    app.focus = Focus::Preview;
    let text = footer_text(40, &app);
    assert!(text.contains("Enter"), "must name the open key: {text:?}");
    assert!(text.contains("open"), "must name the open action: {text:?}");
}

#[test]
fn footer_narrow_graph_hints_are_deduplicated_and_match_active_keys() {
    let (mut app, _data_dir) = open_graph_app(chain_state(2, 3, Some("n1")));
    app.narrow_content_open = false;
    let sidebar = footer_text(60, &app);
    assert_eq!(
        sidebar.matches("Enter").count(),
        1,
        "narrow sidebar must not duplicate Enter hints: {sidebar:?}"
    );
    assert!(sidebar.contains("Enter open"), "got {sidebar:?}");

    app.narrow_content_open = true;
    app.graph_live_follow = true;
    let open = footer_text(60, &app);
    assert!(open.contains("Esc back"), "got {open:?}");
    assert!(open.contains("↑↓←→ scroll"), "got {open:?}");
    assert!(
        !open.contains("Shift+←→"),
        "tabs are inactive in content pane: {open:?}"
    );
    assert_eq!(
        open.matches("Esc").count(),
        1,
        "narrow open graph must not duplicate Esc hints: {open:?}"
    );

    // Playground search mode exits via F10 (not Esc).
    let (mut pg_app, _pg_dir) = test_app();
    pg_app.focus = Focus::Agent;
    pg_app.sidebar_layer = SidebarLayer::Live;
    pg_app.playground_active = true;
    pg_app.playground_detail_mode = false;
    let pg = footer_text(40, &pg_app);
    assert!(pg.contains("F10 back"), "got {pg:?}");
    assert!(!pg.contains("Esc back"), "got {pg:?}");

    // Whole hints only: at a tight width no hint is cut mid-word.
    let tight = footer_text(18, &app);
    assert!(tight.contains("Esc back"), "got {tight:?}");
    assert!(
        !tight.contains("↑↓←→") || tight.contains("↑↓←→ scroll"),
        "partial hint rendered: {tight:?}"
    );
}

#[test]
fn footer_drops_the_version_before_the_hints() {
    let (mut app, _data_dir) = test_app();
    app.focus = Focus::Preview;
    app.daemon_version = "9.9.9".to_string();
    let narrow = footer_text(40, &app);
    assert!(
        !narrow.contains("9.9.9"),
        "version must drop first: {narrow:?}"
    );
    assert!(
        narrow.contains("Enter"),
        "hints survive the version: {narrow:?}"
    );

    let wide = footer_text(200, &app);
    assert!(
        wide.contains("v9.9.9"),
        "roomy footer keeps the version: {wide:?}"
    );
}

#[test]
fn footer_narrow_content_names_the_back_key() {
    let (mut app, _data_dir) = test_app();
    app.focus = Focus::Agent;
    let text = footer_text(40, &app);
    assert!(
        text.contains("Esc"),
        "content footer must name the back key: {text:?}"
    );
    assert!(
        text.contains("back"),
        "content footer must name going back: {text:?}"
    );
}

#[test]
fn footer_narrow_pty_content_leads_with_f10_back() {
    let agent = crate::tui::agent::InteractiveAgent::spawn(
        crate::domain::models::Cli::new("cat"),
        env!("CARGO_MANIFEST_DIR"),
        80,
        24,
        None,
        None,
        ratatui::style::Color::Reset,
        Some("narrow-pty-footer"),
        None,
        &[],
        None,
        None,
        None,
        false,
    )
    .expect("spawn cat as a stand-in interactive child");
    let (mut app, _data_dir) = test_app();
    app.interactive_agents = vec![agent];
    app.agents = vec![crate::tui::app::types::AgentEntry::Interactive(0)];
    app.selected = 0;
    app.focus = Focus::Agent;
    let text = footer_text(40, &app);
    assert!(text.contains("F10"), "pty footer must name F10: {text:?}");
    assert!(
        text.contains("back"),
        "pty footer must name going back: {text:?}"
    );
    app.interactive_agents[0].kill();
}

#[test]
fn open_graph_narrow_scrolls_horizontally_and_vertically() {
    // A wide node name + deep chain ensures both horizontal and vertical
    // overflow inside a 40×14 narrow pane.
    let mut state = chain_state(2, 12, Some("n0"));
    state.effective_nodes[0].name =
        "very long horizontal node label that exceeds forty columns".to_string();
    let (mut app, _data_dir) = open_graph_app(state);
    app.graph_live_follow = true;
    app.graph_live_follow_anchor = Some("n0".to_string());
    app.graph_live_view_scroll = 0;
    app.graph_live_view_scroll_x = 0;

    let origin = render(40, 14, &mut app);
    let origin_text = buffer_text(&origin);
    assert!(
        app.graph_live_view_max_scroll_x > 0,
        "wide narrow diagram must expose horizontal scroll range, got max_scroll_x=0:\n{origin_text}"
    );
    assert!(
        origin_text.contains("very long"),
        "scroll_x=0 must show the left edge of the box:\n{origin_text}"
    );

    let col_of = |text: &str, needle: &str| -> usize {
        text.lines()
            .find_map(|line| line.find(needle).map(|b| line[..b].chars().count()))
            .unwrap_or_else(|| panic!("{needle:?} not found in:\n{text}"))
    };
    let origin_col = col_of(&origin_text, "very long");

    let shift_x = 12.min(app.graph_live_view_max_scroll_x);
    assert!(shift_x > 0, "expected a non-zero horizontal shift");
    app.graph_live_view_scroll_x = shift_x;
    let scrolled_x = render(40, 14, &mut app);
    let scrolled_x_text = buffer_text(&scrolled_x);
    assert_eq!(app.graph_live_view_scroll_x, shift_x);
    if origin_col > shift_x as usize {
        let shifted_col = col_of(&scrolled_x_text, "very long");
        assert_eq!(
            origin_col - shifted_col,
            shift_x as usize,
            "scrolling right by {shift_x} must shift diagram text left by {shift_x} columns:\norigin:\n{origin_text}\nscrolled:\n{scrolled_x_text}"
        );
    } else {
        assert!(
            !scrolled_x_text.contains("very long"),
            "scrolling right by {shift_x} must shift the left edge out of view:\n{scrolled_x_text}"
        );
    }

    // Full right scroll reveals the right edge of the wide box (the `[agent]` tag).
    app.graph_live_view_scroll_x = app.graph_live_view_max_scroll_x;
    let scrolled_max_x = render(40, 14, &mut app);
    let scrolled_max_x_text = buffer_text(&scrolled_max_x);
    assert!(
        scrolled_max_x_text.contains("[agent]"),
        "max horizontal scroll must reveal the right end of the box:\n{scrolled_max_x_text}"
    );

    app.graph_live_view_scroll_x = 0;
    app.graph_live_view_scroll = 6;
    let scrolled_y = render(40, 14, &mut app);
    let scrolled_y_text = buffer_text(&scrolled_y);
    assert!(
        app.graph_live_view_scroll > 0,
        "vertical scroll must advance past the top"
    );
    assert_ne!(
        scrolled_y_text, origin_text,
        "scrolling down must change the rendered diagram rows"
    );
}

fn make_graph(id: &str) -> crate::domain::graphs::Graph {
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
        status: GraphStatus::Running,
        trigger: None,
        created_at: Utc::now(),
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

#[test]
fn mouse_follows_visible_pane_in_narrow_mode() {
    use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

    let (mut app, _data_dir) = test_app();
    app.sidebar_visible = true;
    app.sidebar_layer = SidebarLayer::Automation;
    app.automation_kind = AutomationKind::Graph;
    app.focus = Focus::Preview;
    app.narrow_content_open = false;

    for id in ["g-1", "g-2"] {
        app.db.insert_graph(&make_graph(id)).expect("insert graph");
    }
    app.refresh_graphs().expect("refresh graphs");
    app.selected_graph_id = Some("g-1".to_string());

    // Render at 60 cols so automation_graphs_rect and term_width come from
    // the real narrow single-pane draw path.
    render(60, 24, &mut app);
    let rect = app
        .automation_graphs_rect
        .expect("narrow draw must record automation_graphs_rect");
    assert!(
        rect.width == 58 && rect.x == 1 && rect.right() == 59,
        "narrow graph list must span the full 60-col sidebar inner width, got {rect:?}"
    );

    // Column 50 is past wide SIDEBAR_WIDTH (30) but inside the 60-col narrow sidebar.
    let click_g1 = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 50,
        row: rect.y,
        modifiers: KeyModifiers::NONE,
    };
    app.graph_live_follow_anchor = Some("n1".to_string());
    app.graph_live_view_scroll_x = 12;
    assert!(
        crate::tui::event::handle_sidebar_mouse(&mut app, &click_g1),
        "narrow sidebar must receive clicks across the full terminal width"
    );
    assert!(
        app.narrow_content_open,
        "clicking the already-selected graph in narrow mode must open it"
    );
    assert_eq!(app.graph_live_follow_anchor, None);
    assert_eq!(app.graph_live_view_scroll_x, 0);

    // Once the content pane is open in narrow mode, even column 5 must fall
    // through to the content pane instead of hitting the hidden sidebar.
    let click_left = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 5,
        row: rect.y,
        modifiers: KeyModifiers::NONE,
    };
    assert!(
        !crate::tui::event::handle_sidebar_mouse(&mut app, &click_left),
        "narrow open content pane must route clicks past the hidden sidebar"
    );

    // In wide mode, column 50 is outside SIDEBAR_WIDTH and must not hit sidebar.
    render(160, 24, &mut app);
    app.narrow_content_open = false;
    assert!(
        !crate::tui::event::handle_sidebar_mouse(&mut app, &click_g1),
        "wide mode must keep sidebar hits within SIDEBAR_WIDTH"
    );
}
