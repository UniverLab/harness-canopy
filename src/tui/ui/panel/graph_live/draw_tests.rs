//! Renderer, interaction, and summary tests for the one-line main-path view.

use std::collections::HashMap;

use chrono::{Duration, Utc};
use ratatui::backend::TestBackend;
use ratatui::style::{Color, Modifier};
use ratatui::Terminal;
use serde_json::json;

use super::draw::{draw_graph_body, DrawOptions};
use super::draw_arc::fit_two_halves;
use super::render::render_graph_live_view;
use super::LiveViewContext;
use crate::domain::graphs::{
    EnsembleKind, GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphNodeRun,
    GraphRunStatus, GraphSpecStatus, GraphStatus,
};
use crate::tui::app::graph_live_state::{
    build_node_summaries, EnsembleLiveInfo, EnsembleMemberLiveInfo, GraphLiveState, NodeRunInfo,
    NodeRunSummary, SpecQueueEntry,
};
use crate::tui::ui::theme::Theme;

fn blank_state() -> GraphLiveState {
    GraphLiveState {
        graph_id: "g1".into(),
        graph_name: "canopy-engine-next".into(),
        graph_status: GraphStatus::Running,
        workdir: "/tmp/canopy".into(),
        trigger_type: "manual".into(),
        schedule_expr: None,
        watch_path: None,
        autorun_at: None,
        pause_waiting_for: Vec::new(),
        pending_approval: None,
        spec_queue: Vec::new(),
        done_count: 0,
        total_count: 0,
        current_spec_id: Some("s1".into()),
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
    }
}

fn node(id: &str, name: &str, kind: GraphNodeKind, pos: i64) -> GraphNode {
    GraphNode {
        id: id.into(),
        spec_id: Some("s1".into()),
        graph_id: None,
        name: name.into(),
        kind,
        config: json!({}),
        position: pos,
        created_at: Utc::now(),
    }
}

fn edge(id: &str, from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: id.into(),
        spec_id: Some("s1".into()),
        graph_id: None,
        from_node: from.into(),
        to_node: to.into(),
        condition,
    }
}

fn render_buf(
    state: &GraphLiveState,
    width: u16,
    height: u16,
    follow: bool,
    hl: Option<&str>,
    scroll: u16,
) -> (ratatui::buffer::Buffer, super::LiveViewRenderResult) {
    let theme = Theme::classic();
    let info = NodeRunInfo::default();
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut out = None;
    terminal
        .draw(|frame| {
            let area = frame.area();
            out = Some(render_graph_live_view(
                frame,
                area,
                &LiveViewContext {
                    expanded_not_taken: &std::collections::HashSet::new(),
                    selected_not_taken: None,
                    state,
                    follow,
                    follow_anchor: hl,
                    highlighted_node_id: hl,
                    node_info: &info,
                    blocked: false,
                    now: Utc::now(),
                    theme: &theme,
                    time_format: "%H:%M",
                    selected_spec_id: None,
                    spec_scroll: 0,
                    scroll,
                    narrow: width < 80,
                    term_height: height,
                    running_node_id: state.current_node_id.as_deref(),
                    anim_tick: None,
                    hovered_key: None,
                },
            ));
        })
        .unwrap();
    (terminal.backend().buffer().clone(), out.unwrap())
}

fn buf_text(buf: &ratatui::buffer::Buffer) -> String {
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn build_node_summaries_aggregates_rounds_duration_and_latest_fields() {
    let t0 = Utc::now() - Duration::seconds(200);
    let runs = vec![
        GraphNodeRun {
            id: "r1".into(),
            graph_id: "g".into(),
            spec_id: "s".into(),
            node_id: "n1".into(),
            status: GraphRunStatus::Fail,
            input: None,
            output: None,
            started_at: t0,
            completed_at: Some(t0 + Duration::seconds(30)),
            iteration: 1,
            pid: None,
            boot_id: None,
            session_id: None,
            executed_platform: None,
            executed_model: Some("old-model".into()),
        },
        GraphNodeRun {
            id: "r2".into(),
            graph_id: "g".into(),
            spec_id: "s".into(),
            node_id: "n1".into(),
            status: GraphRunStatus::Pass,
            input: None,
            output: None,
            started_at: t0 + Duration::seconds(40),
            completed_at: Some(t0 + Duration::seconds(90)),
            iteration: 2,
            pid: None,
            boot_id: None,
            session_id: None,
            executed_platform: None,
            executed_model: Some("new-model".into()),
        },
    ];
    let map = build_node_summaries(&runs);
    let s = &map["n1"];
    assert_eq!(s.status, Some(GraphRunStatus::Pass));
    assert_eq!(s.rounds, 2);
    assert_eq!(s.duration_secs, 80);
    assert_eq!(s.executed_model.as_deref(), Some("new-model"));
    assert_eq!(s.last_seq, 1);
}

#[test]
fn finished_pending_selected_rows_and_truncation_preserve_duration() {
    let theme = Theme::classic();
    let mut state = blank_state();
    state.effective_nodes = vec![
        node(
            "a",
            "Very long implementation node name",
            GraphNodeKind::Agent,
            0,
        ),
        node("b", "Pending check", GraphNodeKind::Check, 1),
    ];
    state.effective_edges = vec![edge("e1", "a", "b", GraphEdgeCondition::Pass)];
    state.node_summaries.insert(
        "a".into(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Pass),
            rounds: 3,
            duration_secs: 65,
            started_at: None,
            executed_model: None,
            last_seq: 0,
        },
    );

    // Narrow width cuts name with `…` while keeping duration `1m05s`.
    let draw = draw_graph_body(
        &state,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: Some("a"),
            follow: false,
            running_node_id: None,
            hovered_key: None,
            anim_tick: None,
            now: Utc::now(),
            area_width: 28,
            theme: &theme,
            show_off_path: true,
        },
    );
    let row_a = draw.lines[0].to_string();
    assert!(row_a.contains('▸'), "selected row must show ▸: {row_a}");
    assert!(row_a.contains('…'), "long name must cut with …: {row_a}");
    assert!(
        row_a.contains("1m05s"),
        "duration must stay visible: {row_a}"
    );
    assert!(
        draw.lines[0]
            .spans
            .iter()
            .any(|s| s.style.add_modifier.contains(Modifier::REVERSED)),
        "selected row must be REVERSED"
    );
    assert!(
        draw.lines[0]
            .spans
            .iter()
            .any(|s| s.style.bg == Some(theme.graph_bg_agent)),
        "passed agent node must use graph_bg_agent"
    );
    assert!(
        draw.lines[2]
            .spans
            .iter()
            .any(|s| s.style.fg == Some(theme.graph_faint)),
        "pending node must use graph_faint"
    );
}

#[test]
fn active_card_has_two_lines_no_overlap_and_travelling_amber_dot() {
    let theme = Theme::classic();
    let (l, r, pad) = fit_two_halves("● Super long active node title", "running 12m", 24);
    assert!(l.len() + r.len() + pad >= 24 || l.contains('…'));
    assert!(pad >= 1, "two halves must never overlap");

    let mut state = blank_state();
    state.effective_nodes = vec![
        node("a", "Start", GraphNodeKind::Agent, 0),
        node("m1", "Auditor [1]", GraphNodeKind::Agent, 1),
        node("m2", "Auditor [2]", GraphNodeKind::Agent, 2),
        node("j1", "Auditor (join)", GraphNodeKind::Join, 3),
    ];
    state.effective_edges = vec![
        edge("e1", "a", "m1", GraphEdgeCondition::Always),
        edge("e2", "a", "m2", GraphEdgeCondition::Always),
        edge("e3", "m1", "j1", GraphEdgeCondition::Always),
        edge("e4", "m2", "j1", GraphEdgeCondition::Always),
    ];
    state.ensembles = vec![EnsembleLiveInfo {
        ensemble_id: "ens1".into(),
        name: "Auditor".into(),
        join_node_id: "j1".into(),
        kind: EnsembleKind::Parallel,
        crew_name: None,
        members: vec![
            EnsembleMemberLiveInfo {
                node_id: "m1".into(),
                label: "gemini-helium".into(),
                status: Some(GraphRunStatus::Running),
            },
            EnsembleMemberLiveInfo {
                node_id: "m2".into(),
                label: "codex".into(),
                status: None,
            },
        ],
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
    }];
    state.current_node_id = Some("m1".into());
    state.current_node_status = Some(GraphRunStatus::Running);
    state.node_summaries.insert(
        "m1".into(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Running),
            rounds: 2,
            duration_secs: 0,
            started_at: Some(Utc::now() - Duration::seconds(185)),
            executed_model: Some("gemini-helium".into()),
            last_seq: 1,
        },
    );

    let d0 = draw_graph_body(
        &state,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: Some("m1"),
            follow: true,
            running_node_id: Some("m1"),
            hovered_key: None,
            anim_tick: Some(0),
            now: Utc::now(),
            area_width: 100,
            theme: &theme,
            show_off_path: true,
        },
    );
    let d1 = draw_graph_body(
        &state,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: Some("m1"),
            follow: true,
            running_node_id: Some("m1"),
            hovered_key: None,
            anim_tick: Some(3),
            now: Utc::now(),
            area_width: 100,
            theme: &theme,
            show_off_path: true,
        },
    );
    assert!(d0.anim_drawn);
    assert!(d0.lines[1].to_string().contains('●'));
    assert!(d1.lines[2].to_string().contains('●'));
    let card_text = format!("{}\n{}", d0.lines[4], d0.lines[5]);
    assert!(card_text.contains("Auditor"), "{card_text}");
    assert!(card_text.contains("running"), "{card_text}");
    assert!(card_text.contains("gemini-helium"), "{card_text}");
    assert!(card_text.contains("1/2"), "{card_text}");
}

#[test]
fn fork_renders_columns_when_wide_and_indented_when_narrow() {
    let theme = Theme::classic();
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("plan", "Plan", GraphNodeKind::Agent, 0),
        node("lint", "Lint", GraphNodeKind::Check, 1),
        node("tests", "Tests", GraphNodeKind::Check, 2),
        node("docs", "Docs", GraphNodeKind::Agent, 3),
        node("join", "Join", GraphNodeKind::Join, 4),
    ];
    state.effective_edges = vec![
        edge("e1", "plan", "lint", GraphEdgeCondition::Pass),
        edge("e2", "plan", "tests", GraphEdgeCondition::Pass),
        edge("e3", "plan", "docs", GraphEdgeCondition::Always),
        edge("e4", "lint", "join", GraphEdgeCondition::Pass),
        edge("e5", "tests", "join", GraphEdgeCondition::Pass),
        edge("e6", "docs", "join", GraphEdgeCondition::Pass),
    ];

    let wide = draw_graph_body(
        &state,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: None,
            follow: true,
            running_node_id: None,
            hovered_key: None,
            anim_tick: None,
            now: Utc::now(),
            area_width: 100,
            theme: &theme,
            show_off_path: true,
        },
    );
    let lint_rect = wide.box_rects.iter().find(|r| r.0 == "lint").unwrap();
    let tests_rect = wide.box_rects.iter().find(|r| r.0 == "tests").unwrap();
    assert_eq!(
        lint_rect.2, tests_rect.2,
        "wide fork places columns on same row"
    );
    assert!(lint_rect.1 < tests_rect.1, "columns sit side by side");

    let narrow = draw_graph_body(
        &state,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: None,
            follow: true,
            running_node_id: None,
            hovered_key: None,
            anim_tick: None,
            now: Utc::now(),
            area_width: 36,
            theme: &theme,
            show_off_path: true,
        },
    );
    let n_lint = narrow.box_rects.iter().find(|r| r.0 == "lint").unwrap();
    let n_tests = narrow.box_rects.iter().find(|r| r.0 == "tests").unwrap();
    assert!(n_lint.2 < n_tests.2, "narrow fork stacks indented tracks");
}

#[test]
fn return_arc_is_red_dims_right_exit_and_clips_when_offscreen() {
    let mut state = blank_state();
    let mut nodes = vec![node("impl", "Implementer", GraphNodeKind::Agent, 0)];
    let mut edges = Vec::new();
    for i in 1..12 {
        let id = format!("s{i}");
        nodes.push(node(
            &id,
            &format!("Step {i}"),
            GraphNodeKind::Check,
            i as i64,
        ));
        let prev = if i == 1 {
            "impl".to_string()
        } else {
            format!("s{}", i - 1)
        };
        edges.push(edge(&format!("e{i}"), &prev, &id, GraphEdgeCondition::Pass));
    }
    edges.push(edge("ret", "s11", "impl", GraphEdgeCondition::Fail));
    state.effective_nodes = nodes;
    state.effective_edges = edges;
    let now = Utc::now();
    state.node_runs = vec![
        crate::tui::app::graph_live_state::NodeRunRecord {
            node_id: "s11".to_string(),
            status: GraphRunStatus::Fail,
            iteration: 1,
            started_at: now - chrono::Duration::seconds(20),
            completed_at: Some(now - chrono::Duration::seconds(10)),
            duration_secs: 10,
            executed_model: None,
            chosen_route: None,
            error_line: Some("boom".to_string()),
        },
        crate::tui::app::graph_live_state::NodeRunRecord {
            node_id: "impl".to_string(),
            status: GraphRunStatus::Running,
            iteration: 2,
            started_at: now - chrono::Duration::seconds(5),
            completed_at: None,
            duration_secs: 0,
            executed_model: None,
            chosen_route: None,
            error_line: None,
        },
    ];

    // Inspecting s11 while scrolled to the bottom clips `impl` above the edge.
    let theme = Theme::classic();
    let (buf, res) = render_buf(&state, 140, 14, false, Some("s11"), 100);
    let text = buf_text(&buf);
    assert!(
        text.contains("↑ Implemen…"),
        "expected clipped return target:\n{text}"
    );
    assert!(text.contains('▲'), "expected hidden-above count:\n{text}");
    assert!(res.clamped_scroll > 0);
    let mut saw_red_arc = false;
    let mut saw_dim_exit = false;
    for y in 0..buf.area.height {
        let row: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
        if let Some(col) = row.find('┆') {
            let x = row[..col].chars().count() as u16;
            if buf[(x, y)].fg == theme.graph_red {
                saw_red_arc = true;
            }
        }
        if let Some(col) = row.find("fail → Implementer") {
            let x = row[..col].chars().count() as u16;
            if buf[(x, y)].fg == theme.graph_faint {
                saw_dim_exit = true;
            }
        }
    }
    assert!(saw_red_arc, "fail return arc must be red:\n{text}");
    assert!(
        saw_dim_exit,
        "matching right exit must be dimmed while arc is shown:\n{text}"
    );
}

#[test]
fn header_shows_nonzero_counts_only_badge_and_fits_legend() {
    let mut state = blank_state();
    state.spec_queue = vec![
        SpecQueueEntry {
            spec_id: "1".into(),
            spec_name: "a".into(),
            status: GraphSpecStatus::Completed,
            failure_reason: None,
            spec_code: None,
            spec_type: None,
            spec_scope: None,
        },
        SpecQueueEntry {
            spec_id: "2".into(),
            spec_name: "b".into(),
            status: GraphSpecStatus::Skipped,
            failure_reason: None,
            spec_code: None,
            spec_type: None,
            spec_scope: None,
        },
        SpecQueueEntry {
            spec_id: "3".into(),
            spec_name: "c".into(),
            status: GraphSpecStatus::Pending,
            failure_reason: None,
            spec_code: None,
            spec_type: None,
            spec_scope: None,
        },
    ];
    state.effective_nodes = vec![node("a", "Start", GraphNodeKind::Agent, 0)];

    let (wide, _) = render_buf(&state, 100, 20, true, None, 0);
    let wtext = buf_text(&wide);
    assert!(wtext.contains("1/3 done · 1 skipped"), "{wtext}");
    assert!(
        !wtext.contains("0 failed"),
        "zero counts must be omitted:\n{wtext}"
    );
    assert!(wtext.contains("following"), "{wtext}");
    assert!(wtext.contains("▌agent"), "{wtext}");

    let (narrow, _) = render_buf(&state, 40, 20, false, None, 0);
    let ntext = buf_text(&narrow);
    assert!(ntext.contains("inspecting"), "{ntext}");
    assert!(
        !ntext.contains("▌agent"),
        "legend must hide when it does not fit:\n{ntext}"
    );
}

#[test]
fn forty_node_graph_renders_with_edge_counts() {
    let mut state = blank_state();
    state.effective_nodes = (0..40)
        .map(|i| {
            node(
                &format!("n{i}"),
                &format!("Node {i}"),
                GraphNodeKind::Agent,
                i,
            )
        })
        .collect();
    state.effective_edges = (0..39)
        .map(|i| {
            edge(
                &format!("e{i}"),
                &format!("n{i}"),
                &format!("n{}", i + 1),
                GraphEdgeCondition::Pass,
            )
        })
        .collect();
    let (buf, res) = render_buf(&state, 100, 18, false, Some("n20"), 0);
    let text = buf_text(&buf);
    assert!(text.contains("Node 20"), "{text}");
    assert!(text.contains('▲') && text.contains('▼'), "{text}");
    assert_eq!(res.box_rects.iter().filter(|(k, _)| k == "n20").count(), 1);
}

#[test]
fn multiple_non_main_exits_and_fork_exits_render_on_the_right() {
    let theme = Theme::classic();
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("r", "Router", GraphNodeKind::Router, 0),
        node("a", "Alpha", GraphNodeKind::Agent, 1),
        node("b", "Beta", GraphNodeKind::Agent, 2),
        node("c", "Gamma", GraphNodeKind::Agent, 3),
    ];
    state.effective_edges = vec![
        edge("e1", "r", "a", GraphEdgeCondition::Route("main".into())),
        edge("e2", "r", "b", GraphEdgeCondition::Fail),
        edge("e3", "r", "c", GraphEdgeCondition::Error),
    ];
    state.router_taken_routes.insert("r".into(), "main".into());

    let draw = draw_graph_body(
        &state,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: None,
            follow: true,
            running_node_id: None,
            hovered_key: None,
            anim_tick: None,
            now: Utc::now(),
            area_width: 100,
            theme: &theme,
            show_off_path: true,
        },
    );
    let row = draw.lines[0].to_string();
    assert!(
        row.contains("fail → Beta") && row.contains("error → Gamma"),
        "all non-main exits must render on the right: {row}"
    );

    // Fork with a non-main exit on a branch node renders that exit in both wide & narrow views.
    let mut fstate = blank_state();
    fstate.effective_nodes = vec![
        node("p", "Plan", GraphNodeKind::Agent, 0),
        node("x", "Lint", GraphNodeKind::Check, 1),
        node("y", "Test", GraphNodeKind::Check, 2),
        node("j", "Join", GraphNodeKind::Join, 3),
        node("side", "Esc", GraphNodeKind::Agent, 4),
    ];
    fstate.effective_edges = vec![
        edge("f1", "p", "x", GraphEdgeCondition::Pass),
        edge("f2", "p", "y", GraphEdgeCondition::Pass),
        edge("f3", "x", "j", GraphEdgeCondition::Pass),
        edge("f4", "y", "j", GraphEdgeCondition::Pass),
        edge("f5", "x", "side", GraphEdgeCondition::Fail),
    ];
    let wide = draw_graph_body(
        &fstate,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: None,
            follow: true,
            running_node_id: None,
            hovered_key: None,
            anim_tick: None,
            now: Utc::now(),
            area_width: 100,
            theme: &theme,
            show_off_path: true,
        },
    );
    let wide_text = wide
        .lines
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        wide_text.contains("fail → Esc"),
        "wide fork column must render branch exit:\n{wide_text}"
    );

    let narrow = draw_graph_body(
        &fstate,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: None,
            follow: true,
            running_node_id: None,
            hovered_key: None,
            anim_tick: None,
            now: Utc::now(),
            area_width: 60,
            theme: &theme,
            show_off_path: true,
        },
    );
    let narrow_text = narrow
        .lines
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        narrow_text.contains("fail → Esc"),
        "indented fork track must render branch exit:\n{narrow_text}"
    );
}

#[test]
fn selected_active_card_shows_triangle_marker_and_reversed_border() {
    let theme = Theme::classic();
    let mut state = blank_state();
    state.effective_nodes = vec![node("a", "Build", GraphNodeKind::Agent, 0)];
    state.current_node_id = Some("a".into());
    state.current_node_status = Some(GraphRunStatus::Running);
    state.node_summaries.insert(
        "a".into(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Running),
            rounds: 1,
            duration_secs: 0,
            started_at: Some(Utc::now() - Duration::seconds(10)),
            executed_model: Some("model-x".into()),
            last_seq: 0,
        },
    );

    let selected = draw_graph_body(
        &state,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: Some("a"),
            follow: false,
            running_node_id: Some("a"),
            hovered_key: None,
            anim_tick: None,
            now: Utc::now(),
            area_width: 80,
            theme: &theme,
            show_off_path: true,
        },
    );
    let sel_text = selected.lines[3].to_string();
    assert!(
        sel_text.contains('▸'),
        "selected active card must show ▸: {sel_text}"
    );
    assert!(
        selected.lines[2]
            .spans
            .iter()
            .any(|s| s.style.add_modifier.contains(Modifier::REVERSED)),
        "selected active card must apply REVERSED"
    );

    let following = draw_graph_body(
        &state,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: Some("a"),
            follow: true,
            running_node_id: Some("a"),
            hovered_key: None,
            anim_tick: None,
            now: Utc::now(),
            area_width: 80,
            theme: &theme,
            show_off_path: true,
        },
    );
    let fol_text = following.lines[3].to_string();
    assert!(
        fol_text.contains('●') && !fol_text.contains('▸'),
        "unselected active card while following must show ●: {fol_text}"
    );
}

#[test]
fn hover_highlights_node_and_triggers_return_arc() {
    let theme = Theme::classic();
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("a", "Design", GraphNodeKind::Agent, 0),
        node("b", "Impl", GraphNodeKind::Agent, 1),
        node("c", "Review", GraphNodeKind::Check, 2),
    ];
    state.effective_edges = vec![
        edge("e1", "a", "b", GraphEdgeCondition::Pass),
        edge("e2", "b", "c", GraphEdgeCondition::Pass),
        edge("e3", "c", "b", GraphEdgeCondition::Fail),
    ];
    state.current_node_id = Some("a".into());
    state.current_node_status = Some(GraphRunStatus::Running);
    let now = Utc::now();
    state.node_runs = vec![
        crate::tui::app::graph_live_state::NodeRunRecord {
            node_id: "c".to_string(),
            status: GraphRunStatus::Fail,
            iteration: 1,
            started_at: now - Duration::seconds(20),
            completed_at: Some(now - Duration::seconds(15)),
            duration_secs: 5,
            executed_model: None,
            chosen_route: None,
            error_line: None,
        },
        crate::tui::app::graph_live_state::NodeRunRecord {
            node_id: "b".to_string(),
            status: GraphRunStatus::Pass,
            iteration: 2,
            started_at: now - Duration::seconds(14),
            completed_at: Some(now - Duration::seconds(10)),
            duration_secs: 4,
            executed_model: None,
            chosen_route: None,
            error_line: None,
        },
    ];
    state.node_summaries.insert(
        "a".into(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Running),
            rounds: 1,
            duration_secs: 0,
            started_at: Some(Utc::now() - Duration::seconds(5)),
            executed_model: None,
            last_seq: 0,
        },
    );

    // Hovering an unselected one-line node lifts it with BOLD (not REVERSED)
    // and activates its return arc even while following `a`.
    let hovered = draw_graph_body(
        &state,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: Some("a"),
            follow: true,
            running_node_id: Some("a"),
            hovered_key: Some("c"),
            anim_tick: None,
            now: Utc::now(),
            area_width: 96,
            theme: &theme,
            show_off_path: true,
        },
    );
    assert_eq!(
        hovered.active_return.as_ref().map(|r| r.from.as_str()),
        Some("c")
    );
    let c_row = hovered.node_rows["c"].0;
    assert!(
        hovered.lines[c_row]
            .spans
            .iter()
            .any(|s| s.style.add_modifier.contains(Modifier::BOLD)
                && !s.style.add_modifier.contains(Modifier::REVERSED)),
        "hovered unselected row must lift with BOLD"
    );

    // Hovering the selected node keeps REVERSED.
    let sel_hovered = draw_graph_body(
        &state,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: Some("c"),
            follow: false,
            running_node_id: Some("a"),
            hovered_key: Some("c"),
            anim_tick: None,
            now: Utc::now(),
            area_width: 96,
            theme: &theme,
            show_off_path: true,
        },
    );
    let c_row_sel = sel_hovered.node_rows["c"].0;
    assert!(
        sel_hovered.lines[c_row_sel]
            .spans
            .iter()
            .any(|s| s.style.add_modifier.contains(Modifier::REVERSED)),
        "hovering selected row must keep REVERSED"
    );
    // Hovering an unselected active card lifts its border to text_primary.
    let card_hover = draw_graph_body(
        &state,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: Some("c"),
            follow: false,
            running_node_id: Some("a"),
            hovered_key: Some("a"),
            anim_tick: None,
            now: Utc::now(),
            area_width: 96,
            theme: &theme,
            show_off_path: true,
        },
    );
    let a_row = card_hover.node_rows["a"].0;
    assert!(
        card_hover.lines[a_row]
            .spans
            .iter()
            .any(|s| s.style.fg == Some(theme.text_primary)
                && s.style.add_modifier.contains(Modifier::BOLD)),
        "hovered unselected active card must lift border to text_primary"
    );
}

fn test_summary(status: GraphRunStatus, dur: i64, seq: usize) -> NodeRunSummary {
    NodeRunSummary {
        status: Some(status),
        rounds: 1,
        duration_secs: dur,
        started_at: (status == GraphRunStatus::Running).then(|| Utc::now() - Duration::seconds(5)),
        executed_model: None,
        last_seq: seq,
    }
}

#[test]
fn graph_colors_come_from_custom_theme_tokens() {
    let theme = Theme {
        status_ok: Color::Rgb(1, 2, 3),
        status_fail: Color::Rgb(4, 5, 6),
        status_interrupted: Color::Rgb(7, 8, 9),
        status_disabled: Color::Rgb(10, 11, 12),
        kind_router: Color::Rgb(13, 14, 15),
        success: Color::Rgb(16, 17, 18),
        warning: Color::Rgb(19, 20, 21),
        dim_text: Color::Rgb(22, 23, 24),
        ok_bg: Color::Rgb(25, 26, 27),
        error_bg: Color::Rgb(28, 29, 30),
        warn_bg: Color::Rgb(31, 32, 33),
        graph_faint: Color::Rgb(40, 41, 42),
        graph_line: Color::Rgb(43, 44, 45),
        graph_pending_edge: Color::Rgb(46, 47, 48),
        graph_red: Color::Rgb(49, 50, 51),
        graph_edge_check: Color::Rgb(52, 53, 54),
        graph_edge_agent: Color::Rgb(55, 56, 57),
        graph_edge_router: Color::Rgb(58, 59, 60),
        graph_edge_approval: Color::Rgb(61, 62, 63),
        graph_bg_check: Color::Rgb(64, 65, 66),
        graph_bg_agent: Color::Rgb(67, 68, 69),
        graph_bg_router: Color::Rgb(70, 71, 72),
        graph_bg_approval: Color::Rgb(73, 74, 75),
        graph_bg_pending: Color::Rgb(76, 77, 78),
        graph_bg_active: Color::Rgb(79, 80, 81),
        ..Theme::classic()
    };
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("ag", "AgentStep", GraphNodeKind::Agent, 0),
        node("rt", "RouteStep", GraphNodeKind::Router, 1),
        node("ap", "ApproveStep", GraphNodeKind::Approval, 2),
        node("ck", "CheckStep", GraphNodeKind::Check, 3),
        node("rn", "RunStep", GraphNodeKind::Agent, 4),
    ];
    state.effective_edges = vec![
        edge("e1", "ag", "rt", GraphEdgeCondition::Pass),
        edge("e2", "rt", "ap", GraphEdgeCondition::Route("go".into())),
        edge("e3", "rt", "ag", GraphEdgeCondition::Route("alt".into())),
        edge("e4", "ap", "ck", GraphEdgeCondition::Pass),
        edge("e5", "ck", "rn", GraphEdgeCondition::Pass),
        edge("e6", "ck", "ag", GraphEdgeCondition::Fail),
    ];
    state
        .node_summaries
        .insert("ag".into(), test_summary(GraphRunStatus::Pass, 5, 0));
    state
        .node_summaries
        .insert("rt".into(), test_summary(GraphRunStatus::Pass, 2, 1));
    state
        .node_summaries
        .insert("ap".into(), test_summary(GraphRunStatus::Pass, 3, 2));
    state
        .node_summaries
        .insert("ck".into(), test_summary(GraphRunStatus::Fail, 4, 3));
    state
        .node_summaries
        .insert("rn".into(), test_summary(GraphRunStatus::Running, 0, 4));
    state.current_node_id = Some("rn".into());
    state.current_node_status = Some(GraphRunStatus::Running);
    let now = Utc::now();
    state.node_runs = vec![
        crate::tui::app::graph_live_state::NodeRunRecord {
            node_id: "ck".to_string(),
            status: GraphRunStatus::Fail,
            iteration: 1,
            started_at: now - chrono::Duration::seconds(20),
            completed_at: Some(now - chrono::Duration::seconds(10)),
            duration_secs: 10,
            executed_model: None,
            chosen_route: None,
            error_line: Some("boom".to_string()),
        },
        crate::tui::app::graph_live_state::NodeRunRecord {
            node_id: "ag".to_string(),
            status: GraphRunStatus::Running,
            iteration: 2,
            started_at: now - chrono::Duration::seconds(5),
            completed_at: None,
            duration_secs: 0,
            executed_model: None,
            chosen_route: None,
            error_line: None,
        },
    ];

    let info = NodeRunInfo::default();
    let mut terminal = Terminal::new(TestBackend::new(100, 24)).unwrap();
    terminal
        .draw(|frame| {
            render_graph_live_view(
                frame,
                frame.area(),
                &LiveViewContext {
                    expanded_not_taken: &std::collections::HashSet::new(),
                    selected_not_taken: None,
                    state: &state,
                    follow: false,
                    follow_anchor: Some("ck"),
                    highlighted_node_id: Some("ck"),
                    node_info: &info,
                    blocked: false,
                    now: Utc::now(),
                    theme: &theme,
                    time_format: "%H:%M",
                    selected_spec_id: None,
                    spec_scroll: 0,
                    scroll: 0,
                    narrow: false,
                    term_height: 24,
                    running_node_id: Some("rn"),
                    anim_tick: None,
                    hovered_key: None,
                },
            );
        })
        .unwrap();
    let buf = terminal.backend().buffer();
    let has_fg = |c| (0..buf.area.height).any(|y| (0..buf.area.width).any(|x| buf[(x, y)].fg == c));
    let has_bg = |c| (0..buf.area.height).any(|y| (0..buf.area.width).any(|x| buf[(x, y)].bg == c));
    for (name, c) in [
        ("status_ok", theme.status_ok),
        ("graph_red", theme.graph_red),
        ("status_interrupted", theme.status_interrupted),
        ("graph_faint", theme.graph_faint),
        ("graph_edge_router", theme.graph_edge_router),
        ("graph_edge_agent", theme.graph_edge_agent),
        ("graph_edge_check", theme.graph_edge_check),
        ("graph_edge_approval", theme.graph_edge_approval),
        ("graph_line", theme.graph_line),
        ("dim_text", theme.dim_text),
    ] {
        assert!(has_fg(c), "rendered buffer must use theme.{name}");
    }
    for (name, c) in [
        ("graph_bg_agent", theme.graph_bg_agent),
        ("graph_bg_check", theme.graph_bg_check),
        ("graph_bg_router", theme.graph_bg_router),
        ("graph_bg_approval", theme.graph_bg_approval),
        ("graph_bg_active", theme.graph_bg_active),
    ] {
        assert!(has_bg(c), "rendered buffer must use theme.{name}");
    }
    let mut waiting_state = state.clone();
    waiting_state.graph_status = GraphStatus::AwaitingApproval;
    waiting_state.current_node_id = Some("ap".into());
    waiting_state.current_node_status = Some(GraphRunStatus::Waiting);
    let mut wait_term = Terminal::new(TestBackend::new(100, 24)).unwrap();
    wait_term
        .draw(|frame| {
            render_graph_live_view(
                frame,
                frame.area(),
                &LiveViewContext {
                    expanded_not_taken: &std::collections::HashSet::new(),
                    selected_not_taken: None,
                    state: &waiting_state,
                    follow: true,
                    follow_anchor: Some("ap"),
                    highlighted_node_id: Some("ap"),
                    node_info: &info,
                    blocked: false,
                    now: Utc::now(),
                    theme: &theme,
                    time_format: "%H:%M",
                    selected_spec_id: None,
                    spec_scroll: 0,
                    scroll: 0,
                    narrow: false,
                    term_height: 24,
                    running_node_id: None,
                    anim_tick: None,
                    hovered_key: None,
                },
            );
        })
        .unwrap();
    let wbuf = wait_term.backend().buffer();
    assert!(
        (0..wbuf.area.height)
            .any(|y| (0..wbuf.area.width).any(|x| wbuf[(x, y)].bg == theme.warn_bg)),
        "approval card must use theme.warn_bg"
    );
}

#[test]
fn active_node_in_fork_renders_card_and_travelling_dot() {
    let theme = Theme::classic();
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("s", "Split", GraphNodeKind::Agent, 0),
        node("b1", "LeftWork", GraphNodeKind::Agent, 1),
        node("b2", "RightWork", GraphNodeKind::Agent, 2),
        node("m", "Merge", GraphNodeKind::Join, 3),
    ];
    state.effective_edges = vec![
        edge("e1", "s", "b1", GraphEdgeCondition::Pass),
        edge("e2", "s", "b2", GraphEdgeCondition::Pass),
        edge("e3", "b1", "m", GraphEdgeCondition::Pass),
        edge("e4", "b2", "m", GraphEdgeCondition::Pass),
    ];
    state.current_node_id = Some("b1".into());
    state.current_node_status = Some(GraphRunStatus::Running);
    state.node_summaries.insert(
        "b1".into(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Running),
            rounds: 2,
            duration_secs: 0,
            started_at: Some(Utc::now() - Duration::seconds(12)),
            executed_model: Some("fork-model".into()),
            last_seq: 1,
        },
    );

    // Side-by-side columns (w=96), tight columns (w=40), and indented tracks (w=28).
    for width in [96u16, 40, 28] {
        let res = draw_graph_body(
            &state,
            &DrawOptions {
                expanded_not_taken: &std::collections::HashSet::new(),
                selected_not_taken: None,
                highlighted_node_id: Some("b1"),
                follow: true,
                running_node_id: Some("b1"),
                hovered_key: None,
                anim_tick: Some(0),
                now: Utc::now(),
                area_width: width,
                theme: &theme,
                show_off_path: true,
            },
        );
        let text: String = res
            .lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(res.anim_drawn, "w={width}: fork active dot must animate");
        let model_needle = if width == 40 { "fork…" } else { "fork-model" };
        assert!(
            text.contains(model_needle) && text.contains("round 2"),
            "w={width}: fork active node must render 2-line card:\n{text}"
        );
        let b1_rect = res
            .box_rects
            .iter()
            .find(|r| r.0 == "b1")
            .expect("b1 box rect");
        assert_eq!(b1_rect.4, 4, "w={width}: active card box height must be 4");
        assert!(
            res.lines[b1_rect.2 - 2].to_string().contains('●'),
            "w={width}: connector row above active fork card must show ●"
        );
    }
}

#[test]
fn non_running_content_avoids_amber_and_interrupted_is_tinted() {
    let theme = Theme {
        status_interrupted: Color::Rgb(255, 179, 0),
        status_fail: Color::Rgb(200, 10, 10),
        error_bg: Color::Rgb(40, 10, 10),
        dim_text: Color::Rgb(120, 120, 120),
        ..Theme::classic()
    };
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("a", "DoneMulti", GraphNodeKind::Agent, 0),
        node("b", "Stopped", GraphNodeKind::Agent, 1),
    ];
    state.effective_edges = vec![edge("e1", "a", "b", GraphEdgeCondition::Pass)];
    state.node_summaries.insert(
        "a".into(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Pass),
            rounds: 3,
            duration_secs: 15,
            started_at: None,
            executed_model: None,
            last_seq: 0,
        },
    );
    state
        .node_summaries
        .insert("b".into(), test_summary(GraphRunStatus::Interrupted, 7, 1));

    let res = draw_graph_body(
        &state,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: None,
            follow: false,
            running_node_id: None,
            hovered_key: None,
            anim_tick: None,
            now: Utc::now(),
            area_width: 80,
            theme: &theme,
            show_off_path: true,
        },
    );
    let a_row = res.node_rows["a"].0;
    let rounds_span = res.lines[a_row]
        .spans
        .iter()
        .find(|s| s.content.contains("×3"))
        .expect("×3 span");
    assert_eq!(
        rounds_span.style.fg,
        Some(theme.status_interrupted),
        "finished node ×3 must use amber"
    );
    let b_row = res.node_rows["b"].0;
    let mark_span = res.lines[b_row]
        .spans
        .iter()
        .find(|s| s.content.contains('‖'))
        .expect("‖ span");
    assert_eq!(
        mark_span.style.fg,
        Some(theme.status_interrupted),
        "interrupted mark must be amber"
    );
    assert_eq!(
        mark_span.style.bg,
        Some(theme.graph_bg_agent),
        "ran agent node must have graph_bg_agent tint"
    );
    let err_span = super::chrome::run_status_span(Some(GraphRunStatus::Error), &theme);
    assert_eq!(
        err_span.style.fg,
        Some(theme.graph_red),
        "chrome error status span must be red, not amber"
    );
}

#[test]
fn fork_column_row_counts_every_hidden_node() {
    let theme = Theme::classic();
    let mut state = blank_state();
    state.effective_nodes = vec![
        node("s", "Split", GraphNodeKind::Agent, 0),
        node("b1", "Left", GraphNodeKind::Agent, 1),
        node("b2", "Right", GraphNodeKind::Agent, 2),
        node("m", "Merge", GraphNodeKind::Join, 3),
    ];
    state.effective_edges = vec![
        edge("e1", "s", "b1", GraphEdgeCondition::Pass),
        edge("e2", "s", "b2", GraphEdgeCondition::Pass),
        edge("e3", "b1", "m", GraphEdgeCondition::Pass),
        edge("e4", "b2", "m", GraphEdgeCondition::Pass),
    ];
    let res = draw_graph_body(
        &state,
        &DrawOptions {
            expanded_not_taken: &std::collections::HashSet::new(),
            selected_not_taken: None,
            highlighted_node_id: None,
            follow: false,
            running_node_id: None,
            hovered_key: None,
            anim_tick: None,
            now: Utc::now(),
            area_width: 96,
            theme: &theme,
            show_off_path: true,
        },
    );
    let b1_y = res.node_rows["b1"].0;
    let b2_y = res.node_rows["b2"].0;
    assert_eq!(b1_y, b2_y, "columns share a row");
    assert_eq!(
        res.node_line_indices.iter().filter(|&&y| y == b1_y).count(),
        2,
        "both column nodes must be counted on their shared row"
    );
}
