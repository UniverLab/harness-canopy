use super::render::{centre_on, live_view_scroll, render_graph_live_view};
use super::{LiveViewContext, LiveViewRenderResult};
use crate::db::mutex_store::MutexWaitDetail;
use crate::domain::graphs::{GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphStatus};
use crate::tui::app::graph_live_state::{GraphLiveState, NodeRunInfo};
use crate::tui::ui::theme::Theme;
use chrono::Utc;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use serde_json::json;

fn blank_state() -> GraphLiveState {
    GraphLiveState {
        graph_id: String::new(),
        graph_name: String::new(),
        graph_status: GraphStatus::Running,
        workdir: String::new(),
        trigger_type: "manual".to_string(),
        schedule_expr: None,
        watch_path: None,
        autorun_at: None,
        pause_waiting_for: Vec::new(),
        pending_approval: None,
        spec_queue: Vec::new(),
        done_count: 0,
        total_count: 0,
        current_spec_id: None,
        effective_nodes: Vec::new(),
        effective_edges: Vec::new(),
        ensembles: Vec::new(),
        router_taken_routes: std::collections::HashMap::new(),
        current_node_id: None,
        current_node_status: None,
        current_node_started_at: None,
        current_node_iteration: None,
        node_summaries: std::collections::HashMap::new(),
        node_runs: Vec::new(),
    }
}

fn scroll_ctx<'a>(
    state: &'a GraphLiveState,
    node_info: &'a NodeRunInfo,
    theme: &'a Theme,
    follow: bool,
    highlighted_node_id: Option<&'a str>,
    follow_anchor: Option<&'a str>,
    scroll: u16,
) -> LiveViewContext<'a> {
    static EMPTY: std::sync::LazyLock<std::collections::HashSet<String>> =
        std::sync::LazyLock::new(std::collections::HashSet::new);
    LiveViewContext {
        expanded_not_taken: &EMPTY,
        selected_not_taken: None,
        hovered_key: None,
        state,
        follow,
        follow_anchor,
        highlighted_node_id,
        node_info,
        blocked: false,
        now: Utc::now(),
        theme,
        time_format: "%H:%M",
        selected_spec_id: None,
        spec_scroll: 0,
        scroll,
        narrow: false,
        term_height: 14,
        running_node_id: None,
        anim_tick: None,
    }
}

fn agent_node(id: &str, position: i64) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: id.to_string(),
        kind: GraphNodeKind::Agent,
        config: json!({}),
        position,
        created_at: Utc::now(),
    }
}

fn buffer_row_text(buf: &ratatui::buffer::Buffer, y: u16, width: u16) -> String {
    (0..width)
        .map(|x| buf[(x, y)].symbol())
        .collect::<String>()
        .trim_end()
        .to_string()
}

#[test]
fn auto_follow_centres_block_in_panel() {
    let state = blank_state();
    let info = NodeRunInfo::default();
    let theme = Theme::classic();
    let ctx = scroll_ctx(&state, &info, &theme, true, Some("new"), Some("old"), 0);
    let (scroll, anchor) = live_view_scroll(&ctx, Some(10), 0, 0, 20, u16::MAX, Some(10));
    assert_eq!(scroll, 5);
    assert_eq!(anchor.as_deref(), Some("new"));
}

#[test]
fn centre_on_taller_than_panel_anchors_top_border() {
    assert_eq!(centre_on(5, 30, 20, u16::MAX), 4);
    assert_eq!(centre_on(0, 30, 20, u16::MAX), 0);
}

#[test]
fn auto_follow_near_end_clamps_to_max_scroll() {
    let state = blank_state();
    let info = NodeRunInfo::default();
    let theme = Theme::classic();
    let ctx = scroll_ctx(&state, &info, &theme, true, Some("last"), Some("prev"), 0);
    let (scroll, _) = live_view_scroll(&ctx, Some(35), 0, 0, 20, 20, Some(5));
    assert_eq!(scroll, 20);
}

#[test]
fn auto_follow_keeps_user_scroll_when_node_unchanged() {
    let state = blank_state();
    let info = NodeRunInfo::default();
    let theme = Theme::classic();
    let ctx = scroll_ctx(&state, &info, &theme, true, Some("m1"), Some("m1"), 12);
    let (scroll, anchor) = live_view_scroll(&ctx, Some(5), 3, 12, 20, u16::MAX, Some(4));
    assert_eq!(scroll, 12);
    assert_eq!(anchor.as_deref(), Some("m1"));
}

#[test]
fn manual_selection_brings_whole_block_into_view() {
    let state = blank_state();
    let info = NodeRunInfo::default();
    let theme = Theme::classic();
    let ctx = scroll_ctx(&state, &info, &theme, false, Some("big"), None, 0);
    let (scroll, _) = live_view_scroll(&ctx, Some(30), 3, 0, 20, u16::MAX, Some(10));
    assert_eq!(scroll, 23);
}

#[test]
fn strip_and_legend_stay_pinned_when_body_scrolls() {
    use crate::domain::graphs::GraphSpecStatus;
    use crate::tui::app::graph_live_state::SpecQueueEntry;

    let mut state = blank_state();
    state.graph_name = "demo".to_string();
    state.spec_queue = vec![SpecQueueEntry {
        spec_id: "s1".to_string(),
        spec_name: "pinned-spec".to_string(),
        spec_code: None,
        spec_type: None,
        spec_scope: None,
        status: GraphSpecStatus::Running,
        failure_reason: None,
    }];
    state.current_spec_id = Some("s1".to_string());
    state.effective_nodes = (0..20).map(|i| agent_node(&format!("n{i}"), i)).collect();
    state.effective_edges = (0..19)
        .map(|i| GraphEdge {
            id: format!("e{i}"),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: format!("n{i}"),
            to_node: format!("n{}", i + 1),
            condition: GraphEdgeCondition::Pass,
        })
        .collect();

    let info = NodeRunInfo::default();
    let theme = Theme::classic();
    let draw_at = |scroll: u16| -> (Vec<String>, LiveViewRenderResult) {
        let mut terminal = Terminal::new(TestBackend::new(80, 14)).unwrap();
        let mut res = None;
        terminal
            .draw(|frame| {
                let area = frame.area();
                res = Some(render_graph_live_view(
                    frame,
                    area,
                    &scroll_ctx(&state, &info, &theme, false, None, None, scroll),
                ));
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let rows = (0..14).map(|y| buffer_row_text(&buf, y, 80)).collect();
        (rows, res.unwrap())
    };

    let (rows0, res0) = draw_at(0);
    let (rows_scrolled, res_scrolled) = draw_at(500);
    assert_eq!(&rows0[..3], &rows_scrolled[..3]);
    assert!(rows_scrolled[2].contains("pinned-spec"));
    assert!(
        !rows_scrolled[2].contains("▌agent"),
        "legend must be omitted under 100 columns:\n{}",
        rows_scrolled[2]
    );
    assert!(res_scrolled.clamped_scroll > 0);
    assert_eq!(res0.total_lines, res_scrolled.total_lines);
}

#[test]
fn max_scroll_matches_total_minus_full_height_and_shows_footer_end() {
    let mut state = blank_state();
    state.graph_name = "demo".to_string();
    state.effective_nodes = (0..15).map(|i| agent_node(&format!("n{i}"), i)).collect();
    state.effective_edges = (0..14)
        .map(|i| GraphEdge {
            id: format!("e{i}"),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: format!("n{i}"),
            to_node: format!("n{}", i + 1),
            condition: GraphEdgeCondition::Pass,
        })
        .collect();

    let info = NodeRunInfo {
        waiting_for: vec![MutexWaitDetail {
            resource: "cpu".to_string(),
            holder_graph: None,
            holder_node: None,
            since: None,
        }],
        ..NodeRunInfo::default()
    };
    let theme = Theme::classic();
    let full_height = 14u16;
    let mut terminal = Terminal::new(TestBackend::new(60, full_height)).unwrap();
    let mut res = None;
    terminal
        .draw(|frame| {
            let area = frame.area();
            res = Some(render_graph_live_view(
                frame,
                area,
                &scroll_ctx(&state, &info, &theme, false, None, None, u16::MAX),
            ));
        })
        .unwrap();
    let res = res.unwrap();
    assert_eq!(res.clamped_scroll, res.total_lines - full_height);
    let buf = terminal.backend().buffer();
    let last_row = buffer_row_text(buf, full_height - 1, 60);
    assert!(
        last_row.contains("(no node selected)"),
        "expected footer last line at max scroll, got: {last_row:?}"
    );
}
