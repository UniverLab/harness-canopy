//! Requirement-by-requirement tests (R1–R11) for the live graph view.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use ratatui::Terminal;
use serde_json::json;

use super::detail::{inline_detail_lines, right_card_width};
use super::log::{event_log_lines, recovery_line};
use super::path::{build_graph_path, not_taken_group_key};
use super::render::{body_layout, render_graph_live_view, spec_strip_layout};
use super::{LiveViewContext, LiveViewRenderResult};
use crate::db::graphs::{GraphSpecQueueState, PendingApproval};
use crate::domain::graphs::{
    EnsembleKind, GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphRunStatus,
    GraphSpecStatus, GraphStatus,
};
use crate::tui::app::graph_live_state::{
    select_current_spec_id, EnsembleLiveInfo, EnsembleMemberLiveInfo, GraphLiveState, NodeRunInfo,
    NodeRunRecord, NodeRunSummary, SpecQueueEntry,
};
use crate::tui::ui::theme::{ColorMode, Theme};

fn mk_node(id: &str, name: &str, kind: GraphNodeKind, pos: i64) -> GraphNode {
    GraphNode {
        id: id.to_string(),
        spec_id: Some("s1".to_string()),
        graph_id: None,
        name: name.to_string(),
        kind,
        config: json!({}),
        position: pos,
        created_at: Utc::now(),
    }
}

fn mk_edge(id: &str, from: &str, to: &str, condition: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: Some("s1".to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition,
    }
}

fn mk_run(
    node_id: &str,
    status: GraphRunStatus,
    iteration: i64,
    started_at: DateTime<Utc>,
    duration_secs: i64,
    model: Option<&str>,
) -> NodeRunRecord {
    NodeRunRecord {
        node_id: node_id.to_string(),
        status,
        iteration,
        started_at,
        completed_at: (duration_secs > 0).then(|| started_at + Duration::seconds(duration_secs)),
        duration_secs,
        executed_model: model.map(String::from),
        chosen_route: None,
        error_line: matches!(status, GraphRunStatus::Fail | GraphRunStatus::Error)
            .then(|| "boom".to_string()),
    }
}

fn mk_spec(id: &str, name: &str, status: GraphSpecStatus) -> SpecQueueEntry {
    SpecQueueEntry {
        spec_id: id.to_string(),
        spec_name: name.to_string(),
        status,
        failure_reason: None,
        spec_code: None,
        spec_type: None,
        spec_scope: None,
    }
}

fn base_state(status: GraphStatus) -> GraphLiveState {
    GraphLiveState {
        graph_id: "g1".to_string(),
        graph_name: "demo".to_string(),
        graph_status: status,
        workdir: "/tmp/repo".to_string(),
        trigger_type: "manual".to_string(),
        schedule_expr: None,
        watch_path: None,
        autorun_at: None,
        pause_waiting_for: Vec::new(),
        pending_approval: None,
        spec_queue: vec![mk_spec("s1", "First spec", GraphSpecStatus::Running)],
        done_count: 0,
        total_count: 1,
        current_spec_id: Some("s1".to_string()),
        effective_nodes: vec![
            mk_node("n1", "Design", GraphNodeKind::Agent, 0),
            mk_node("n2", "Build", GraphNodeKind::Agent, 1),
            mk_node("n3", "Verify", GraphNodeKind::Check, 2),
        ],
        effective_edges: vec![
            mk_edge("e1", "n1", "n2", GraphEdgeCondition::Pass),
            mk_edge("e2", "n2", "n3", GraphEdgeCondition::Pass),
            mk_edge("e3", "n3", "n2", GraphEdgeCondition::Fail),
        ],
        ensembles: Vec::new(),
        router_taken_routes: HashMap::new(),
        current_node_id: Some("n2".to_string()),
        current_node_status: Some(GraphRunStatus::Running),
        current_node_started_at: Some(Utc::now() - Duration::seconds(42)),
        current_node_iteration: Some(1),
        node_summaries: HashMap::new(),
        node_runs: Vec::new(),
    }
}

fn render_with(
    state: &GraphLiveState,
    (width, height): (u16, u16),
    theme: &Theme,
    follow: bool,
    highlighted: Option<&str>,
    expanded: &HashSet<String>,
    selected_not_taken: Option<&str>,
) -> (String, Buffer, LiveViewRenderResult) {
    let info = NodeRunInfo {
        status: state.current_node_status,
        started_at: state.current_node_started_at,
        iteration: state.current_node_iteration,
        chosen_route: None,
        waiting_for: Vec::new(),
    };
    let now = Utc::now();
    let running = (state.graph_status == GraphStatus::Running)
        .then_some(state.current_node_id.as_deref())
        .flatten();
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    let mut res = None;
    terminal
        .draw(|frame| {
            res = Some(render_graph_live_view(
                frame,
                Rect::new(0, 0, width, height),
                &LiveViewContext {
                    state,
                    follow,
                    follow_anchor: highlighted,
                    highlighted_node_id: highlighted,
                    node_info: &info,
                    blocked: false,
                    now,
                    theme,
                    time_format: "%H:%M",
                    selected_spec_id: None,
                    spec_scroll: 0,
                    scroll: 0,
                    narrow: width < 80,
                    term_height: height,
                    running_node_id: running,
                    anim_tick: Some(0),
                    hovered_key: None,
                    expanded_not_taken: expanded,
                    selected_not_taken,
                },
            ));
        })
        .unwrap();
    let buf = terminal.backend().buffer().clone();
    let mut text = String::new();
    for y in 0..height {
        for x in 0..width {
            text.push_str(buf[(x, y)].symbol());
        }
        text.push('\n');
    }
    (text, buf, res.unwrap())
}

fn hue_degrees((r, g, b): (u8, u8, u8)) -> f64 {
    let (rf, gf, bf) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let d = max - min;
    if d == 0.0 {
        return 0.0;
    }
    let h = if (max - rf).abs() < f64::EPSILON {
        ((gf - bf) / d).rem_euclid(6.0)
    } else if (max - gf).abs() < f64::EPSILON {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h * 60.0
}

#[test]
fn r1_width_cutoffs_agree_across_63_64_99_100_119_120() {
    let state = base_state(GraphStatus::Running);
    let theme = Theme::classic();
    let empty = HashSet::new();
    for (w, expect_card, expect_rail) in [
        (63u16, false, true),
        (64, false, false),
        (99, false, false),
        (100, true, false),
        (105, true, false),
        (117, true, false),
        (119, true, false),
        (120, true, false),
    ] {
        let (card_w, path_w, use_rail) = body_layout(w, true);
        assert_eq!(card_w.is_some(), expect_card, "card_w mismatch at w={w}");
        assert_eq!(
            right_card_width(w).is_some(),
            expect_card,
            "right_card_width mismatch at w={w}"
        );
        assert_eq!(use_rail, expect_rail, "use_rail mismatch at w={w}");
        if !expect_rail {
            assert!(path_w >= 64, "path_w < 64 at w={w}: {path_w}");
        }
        let (text, _, _) = render_with(&state, (w, 30), &theme, true, Some("n2"), &empty, None);
        let has_rail = text
            .lines()
            .any(|l| l.starts_with("│ ") || l.starts_with("┃ ") || l.starts_with("● "));
        assert_eq!(text.contains("╭─ "), expect_card, "w={w}:\n{text}");
        assert_eq!(has_rail, expect_rail, "w={w}:\n{text}");
    }
}

fn r2_states() -> (GraphLiveState, GraphLiveState, GraphLiveState) {
    let now = Utc::now();
    let mut active = base_state(GraphStatus::Running);
    active.node_summaries.insert(
        "n2".to_string(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Running),
            rounds: 1,
            duration_secs: 0,
            started_at: Some(now - Duration::seconds(20)),
            executed_model: Some("opus".to_string()),
            last_seq: 0,
        },
    );
    let mut failed = base_state(GraphStatus::Failed);
    failed.node_summaries.insert(
        "n2".to_string(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Fail),
            rounds: 1,
            duration_secs: 5,
            started_at: Some(now - Duration::seconds(10)),
            executed_model: None,
            last_seq: 0,
        },
    );
    failed.node_runs = vec![mk_run("n2", GraphRunStatus::Fail, 1, now, 5, None)];
    let mut waiting = base_state(GraphStatus::AwaitingApproval);
    waiting.effective_nodes[1].kind = GraphNodeKind::Approval;
    waiting.current_node_status = Some(GraphRunStatus::Waiting);
    waiting.pending_approval = Some(PendingApproval {
        run_id: "r1".to_string(),
        node_id: "n2".to_string(),
        node_name: "Build".to_string(),
        spec_id: "s1".to_string(),
        prompt: "Ship?".to_string(),
        artifacts: Vec::new(),
        requested_at: now - Duration::seconds(15),
    });
    (active, failed, waiting)
}

#[test]
fn r2_grounds_and_warn_hue() {
    let theme = Theme::classic();
    let modern = Theme::modern();
    for (name, bg) in [("classic", theme.warn_bg), ("modern", modern.warn_bg)] {
        let Color::Rgb(r, g, b) = bg else {
            panic!("{name} warn_bg must be RGB");
        };
        let hue = hue_degrees((r, g, b));
        assert!((30.0..=50.0).contains(&hue), "{name} hue={hue}");
    }
    assert_eq!(theme.warn_bg, Color::Rgb(0x26, 0x1A, 0x01));

    let (active, _, waiting) = r2_states();
    let empty = HashSet::new();
    let (_, active_buf, _) =
        render_with(&active, (120, 30), &theme, true, Some("n2"), &empty, None);
    let active_has_bg = active_buf.content.iter().any(|c| {
        c.bg == theme.graph_bg_active && c.fg == theme.status_interrupted && c.symbol() == "●"
    });
    assert!(
        active_has_bg,
        "active card mark must be amber on graph_bg_active ground"
    );
    assert!(
        active_buf.content.iter().all(|c| c.bg != theme.error_bg),
        "active card must not use error ground"
    );

    let (_, wait_buf, _) = render_with(&waiting, (120, 30), &theme, true, Some("n2"), &empty, None);
    assert!(wait_buf.content.iter().any(|c| c.bg == theme.warn_bg));
    assert!(
        wait_buf.content.iter().all(|c| c.bg != theme.error_bg),
        "approval wait must not use error ground"
    );
}

#[test]
fn r2_ansi16_and_nocolor_marks() {
    let theme = Theme::classic();
    let (active, failed, waiting) = r2_states();
    let empty = HashSet::new();
    let ansi = theme.apply_color_mode(ColorMode::Ansi16);
    assert_eq!(ansi.warn_bg, Color::Reset);
    for (st, mark, want_fg) in [
        (&active, '●', ansi.status_interrupted),
        (&failed, '✗', ansi.graph_red),
        (&waiting, '?', ansi.warning),
    ] {
        let (t, buf, _) = render_with(st, (120, 30), &ansi, true, Some("n2"), &empty, None);
        assert!(t.contains(mark), "missing {mark} in Ansi16:\n{t}");
        assert!(
            buf.content
                .iter()
                .any(|c| c.symbol() == mark.to_string() && c.fg == want_fg),
            "mark {mark} missing expected fg in Ansi16"
        );
    }

    let nocolor = theme.apply_color_mode(ColorMode::NoColor);
    for (st, mark) in [(&active, '●'), (&failed, '✗'), (&waiting, '?')] {
        let (t, buf, _) = render_with(st, (120, 30), &nocolor, true, Some("n2"), &empty, None);
        assert!(t.contains(mark), "missing {mark} in NO_COLOR:\n{t}");
        assert!(buf
            .content
            .iter()
            .all(|c| c.fg == Color::Reset && c.bg == Color::Reset));
    }
}

#[test]
fn r3_red_only_for_taken_fail_or_error_edges() {
    let now = Utc::now();
    let theme = Theme::classic();
    let empty = HashSet::new();

    let untaken = base_state(GraphStatus::Running);
    let (_, buf, _) = render_with(&untaken, (100, 30), &theme, true, Some("n3"), &empty, None);
    assert!(
        !buf.content
            .iter()
            .any(|c| c.fg == theme.graph_red || c.fg == theme.status_fail),
        "untaken Fail exit must not be painted red"
    );

    let mut taken_fail = base_state(GraphStatus::Running);
    taken_fail.node_runs = vec![
        mk_run(
            "n3",
            GraphRunStatus::Fail,
            1,
            now - Duration::seconds(20),
            5,
            None,
        ),
        mk_run(
            "n2",
            GraphRunStatus::Running,
            2,
            now - Duration::seconds(10),
            0,
            None,
        ),
    ];
    let (_, buf_fail, _) = render_with(
        &taken_fail,
        (100, 30),
        &theme,
        false,
        Some("n3"),
        &empty,
        None,
    );
    assert!(
        buf_fail.content.iter().any(|c| c.fg == theme.graph_red),
        "taken Fail edge must be red"
    );

    let mut taken_pass_return = base_state(GraphStatus::Running);
    taken_pass_return.effective_edges[2].condition = GraphEdgeCondition::Route("loop".to_string());
    taken_pass_return.node_runs = vec![
        NodeRunRecord {
            chosen_route: Some("loop".to_string()),
            ..mk_run(
                "n3",
                GraphRunStatus::Pass,
                1,
                now - Duration::seconds(20),
                5,
                None,
            )
        },
        mk_run(
            "n2",
            GraphRunStatus::Running,
            2,
            now - Duration::seconds(10),
            0,
            None,
        ),
    ];
    let (_, buf_ret, _) = render_with(
        &taken_pass_return,
        (100, 30),
        &theme,
        false,
        Some("n3"),
        &empty,
        None,
    );
    assert!(
        buf_ret
            .content
            .iter()
            .any(|c| c.symbol() == "┆" && c.fg == theme.graph_edge_agent),
        "taken non-fail return arc must be turquoise"
    );

    let (rail_text, rail_buf, _) =
        render_with(&untaken, (60, 30), &theme, true, Some("n3"), &empty, None);
    assert!(
        rail_buf
            .content
            .iter()
            .all(|c| c.fg != theme.graph_red && c.fg != theme.status_fail),
        "untaken Fail return in the rail must not be red:\n{rail_text}"
    );
}

#[test]
fn r4_recovery_node_with_fail_entry_and_comma_list() {
    let mut state = base_state(GraphStatus::Running);
    state.effective_nodes.extend([
        mk_node("rec_b", "RecoverB", GraphNodeKind::Agent, 20),
        mk_node("rec_a", "RecoverA", GraphNodeKind::Agent, 10),
    ]);
    state.effective_edges.extend([
        mk_edge("r1", "n1", "rec_a", GraphEdgeCondition::Error),
        mk_edge("r2", "n2", "rec_a", GraphEdgeCondition::Error),
        mk_edge("r3", "n1", "rec_a", GraphEdgeCondition::Fail),
        mk_edge("r4", "n2", "rec_b", GraphEdgeCondition::Error),
        mk_edge("r5", "n3", "rec_b", GraphEdgeCondition::Error),
    ]);
    let path = build_graph_path(&state);
    assert_eq!(path.recovery_nodes, vec!["rec_a", "rec_b"]);
    assert!(
        path.exits.get("n1").is_some_and(|es| es
            .iter()
            .any(|e| e.to == "rec_a" && matches!(e.condition, GraphEdgeCondition::Fail))),
        "Fail exit to recovery node must stay beside n1"
    );
    assert!(
        !path.exits.get("n1").is_some_and(|es| es
            .iter()
            .any(|e| e.to == "rec_a" && matches!(e.condition, GraphEdgeCondition::Error))),
        "Error exit to recovery node must be omitted beside n1"
    );

    let theme = Theme::classic();
    let line_dim = recovery_line(&path, &state, 80, &theme).unwrap();
    let text: String = line_dim.spans.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(text, "on error → RecoverA, RecoverB");
    assert_eq!(line_dim.spans[0].style.fg, Some(theme.graph_faint));

    let now = Utc::now();
    state.node_runs = vec![
        mk_run(
            "n2",
            GraphRunStatus::Error,
            1,
            now - Duration::seconds(10),
            2,
            None,
        ),
        mk_run("rec_a", GraphRunStatus::Running, 1, now, 0, None),
    ];
    let path_taken = build_graph_path(&state);
    let line_red = recovery_line(&path_taken, &state, 80, &theme).unwrap();
    assert_eq!(line_red.spans[0].style.fg, Some(theme.graph_red));

    // Compact rail inline detail must not repeat Error exits to recovery nodes,
    // while keeping non-Error exits to the same recovery node. Put n1's
    // recovery exits first so its single exit line actually exercises both.
    let mut recovery_exits = Vec::new();
    let mut other_edges = Vec::new();
    for edge in state.effective_edges.drain(..) {
        if edge.from_node == "n1"
            && matches!(
                edge.condition,
                GraphEdgeCondition::Error | GraphEdgeCondition::Fail
            )
        {
            recovery_exits.push(edge);
        } else {
            other_edges.push(edge);
        }
    }
    state.effective_edges = recovery_exits.into_iter().chain(other_edges).collect();
    let info = NodeRunInfo::default();
    let inline_with_fail = inline_detail_lines(&state, "n1", &info, 50, "%H:%M", &theme);
    let inline_fail_text: Vec<String> = inline_with_fail
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert!(
        inline_fail_text
            .iter()
            .any(|l| l.contains("fail") && l.contains("RecoverA")),
        "Fail exit to a recovery node must stay beside the node: {inline_fail_text:?}"
    );
    state
        .effective_edges
        .retain(|e| !(e.from_node == "n1" && matches!(e.condition, GraphEdgeCondition::Fail)));
    let inline = inline_detail_lines(&state, "n1", &info, 50, "%H:%M", &theme);
    let inline_text: Vec<String> = inline
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert!(
        inline_text.iter().all(|l| !l.contains("RecoverA")),
        "rail inline detail must suppress Error exit to recovery node: {inline_text:?}"
    );
}

fn r5_failed_state(now: DateTime<Utc>) -> GraphLiveState {
    let mut state = base_state(GraphStatus::Failed);
    state.spec_queue = vec![
        mk_spec("s1", "Fail old", GraphSpecStatus::Failed),
        mk_spec("s2", "Fail new", GraphSpecStatus::Failed),
        mk_spec("s3", "Pending next", GraphSpecStatus::Pending),
    ];
    state.current_spec_id = Some("s2".to_string());
    state.current_node_id = Some("n3".to_string());
    state.current_node_status = Some(GraphRunStatus::Fail);
    state.current_node_started_at = Some(now - Duration::seconds(10));
    state.node_summaries.insert(
        "n3".to_string(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Fail),
            rounds: 1,
            duration_secs: 5,
            started_at: Some(now - Duration::seconds(10)),
            executed_model: None,
            last_seq: 0,
        },
    );
    state.node_runs = vec![mk_run(
        "n3",
        GraphRunStatus::Fail,
        1,
        now - Duration::seconds(10),
        5,
        None,
    )];
    state
}

#[test]
fn r5_failed_graph_picks_latest_failed_spec_and_ties_go_later() {
    let mk_q = |id: &str, status: GraphSpecStatus, ts: Option<i64>| GraphSpecQueueState {
        spec_id: id.to_string(),
        spec_name: id.to_string(),
        status,
        latest_run_status: None,
        latest_run_started_at: None,
        latest_failed_at: ts,
        spec_code: None,
        spec_type: None,
        spec_scope: None,
        completed_via_reason: None,
    };
    let q1 = vec![
        mk_q("s1", GraphSpecStatus::Failed, Some(100)),
        mk_q("s2", GraphSpecStatus::Failed, Some(200)),
        mk_q("s3", GraphSpecStatus::Pending, None),
    ];
    assert_eq!(
        select_current_spec_id(GraphStatus::Failed, &q1).as_deref(),
        Some("s2")
    );
    let q_tie = vec![
        mk_q("s1", GraphSpecStatus::Failed, Some(100)),
        mk_q("s2", GraphSpecStatus::Failed, Some(100)),
        mk_q("s3", GraphSpecStatus::Pending, None),
    ];
    assert_eq!(
        select_current_spec_id(GraphStatus::Failed, &q_tie).as_deref(),
        Some("s2")
    );
    let q_none = vec![
        mk_q("s1", GraphSpecStatus::Failed, None),
        mk_q("s2", GraphSpecStatus::Failed, None),
    ];
    assert_eq!(
        select_current_spec_id(GraphStatus::Failed, &q_none).as_deref(),
        Some("s2")
    );

    let state = r5_failed_state(Utc::now());
    let strip = spec_strip_layout(&state, None, 0, 80, 24, &Theme::classic(), false);
    let chip_text: String = strip.lines[0]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(
        !chip_text.contains('▶'),
        "pending must never show ▶: {chip_text}"
    );
    assert_eq!(chip_text.matches('✗').count(), 2, "{chip_text}");
    assert!(
        strip.lines[0].spans.iter().any(|s| s.content.contains('✗')
            && s.style.add_modifier.contains(Modifier::BOLD)
            && s.style.fg == Some(Theme::classic().status_interrupted)),
        "shown failed spec must be bold amber without brackets: {:?}",
        strip.lines[0]
    );
}

#[test]
fn r5_failed_graph_following_shows_latest_failed_node_and_spec() {
    let state = r5_failed_state(Utc::now());
    let (text, _, _) = render_with(
        &state,
        (120, 30),
        &Theme::classic(),
        true,
        Some("n3"),
        &HashSet::new(),
        None,
    );
    assert!(
        text.contains("✗ Verify"),
        "following a failed graph must show its failed node:\n{text}"
    );
    assert!(
        text.contains("Fail new"),
        "following a failed graph must show the latest failed spec:\n{text}"
    );
    assert!(
        !text.contains('▶'),
        "pending next spec must never show ▶:\n{text}"
    );
}

fn r6_rail_state() -> GraphLiveState {
    let now = Utc::now();
    let mut state = base_state(GraphStatus::Running);
    state
        .effective_edges
        .push(mk_edge("e_ret", "n2", "n1", GraphEdgeCondition::Fail));
    state.node_summaries.insert(
        "n2".to_string(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Running),
            rounds: 3,
            duration_secs: 45,
            started_at: Some(now - Duration::seconds(45)),
            executed_model: Some("sonnet".to_string()),
            last_seq: 1,
        },
    );
    state.effective_nodes.extend((3..20).map(|i| {
        mk_node(
            &format!("x{i}"),
            &format!("Extra step {i} with long label"),
            GraphNodeKind::Agent,
            i,
        )
    }));
    state
}

#[test]
fn r6_r7_compact_rail_at_26_rows_is_a_bordered_two_row_card() {
    let state = r6_rail_state();
    let empty = HashSet::new();
    let theme = Theme::classic();
    for width in [60u16, 40u16] {
        let (t26, buf26, _) =
            render_with(&state, (width, 26), &theme, true, Some("n2"), &empty, None);
        let lines26: Vec<&str> = t26.lines().collect();
        let top_idx = lines26
            .iter()
            .position(|l| l.contains('╭'))
            .unwrap_or_else(|| panic!("expected bordered card at {width}x26:\n{t26}"));
        assert!(
            lines26[top_idx].contains('●'),
            "expected travelling dot entering card at {width}x26:\n{t26}"
        );
        let row1 = lines26[top_idx + 1];
        let row2 = lines26[top_idx + 2];
        assert!(
            row1.contains("Build"),
            "row 1 should contain active node name at {width}x26: {row1:?}"
        );
        let x3_pos = row1
            .find("×3")
            .unwrap_or_else(|| panic!("expected ×3 on card row 1 at {width}x26: {row1:?}"));
        let dur_pos = row1.find("45s").unwrap_or_else(|| {
            panic!("expected running time on card row 1 at {width}x26: {row1:?}")
        });
        assert!(
            x3_pos < dur_pos,
            "×3 must appear before duration on row 1 at {width}x26: {row1:?}"
        );
        assert!(
            row2.contains("sonnet"),
            "expected model on card row 2 at {width}x26: {row2:?}"
        );
        assert!(
            row2.contains('↩'),
            "expected return hint on card row 2 at {width}x26: {row2:?}"
        );
        let last_col_has_mark = (0..26u16).any(|y| {
            let s = buf26[(width - 1, y)].symbol();
            s == "▲" || s == "▼"
        });
        assert!(
            last_col_has_mark,
            "scroll mark missing in last col at {width}x26"
        );
    }
}

#[test]
fn r6_r7_compact_rail_below_24_rows_is_a_borderless_single_row() {
    let state = r6_rail_state();
    let empty = HashSet::new();
    let theme = Theme::classic();
    for width in [60u16, 40u16] {
        let (t20, buf20, _) =
            render_with(&state, (width, 20), &theme, true, Some("n2"), &empty, None);
        assert!(
            !t20.contains("╭"),
            "no bordered card below 24 rows at {width}x20:\n{t20}"
        );
        let single = t20
            .lines()
            .find(|l| l.contains("×3"))
            .unwrap_or_else(|| panic!("expected ×3 row at {width}x20:\n{t20}"));
        assert!(
            single.contains("Build"),
            "expected name on single row at {width}x20: {single:?}"
        );
        assert!(
            single.contains('↩'),
            "expected return hint on single row at {width}x20: {single:?}"
        );
        let s_x3 = single.find("×3").unwrap();
        let s_dur = single.find("45s").unwrap_or_else(|| {
            panic!("expected running time on single row at {width}x20: {single:?}")
        });
        assert!(
            s_x3 < s_dur,
            "×3 must appear before duration on single row at {width}x20: {single:?}"
        );
        let row_y = t20
            .lines()
            .position(|l| l.contains("×3"))
            .expect("×3 row line index") as u16;
        assert_eq!(
            buf20[(width - 1, row_y)].symbol(),
            " ",
            "last column must stay reserved for scroll marks at {width}x20"
        );
    }
}

#[test]
fn r8_narrow_spec_strip_centers_and_odd_slot_goes_right() {
    let mut state = base_state(GraphStatus::Running);
    state.spec_queue = (0..10)
        .map(|i| {
            mk_spec(
                &format!("s{i}"),
                &format!("Spec {i}"),
                GraphSpecStatus::Completed,
            )
        })
        .collect();
    state.spec_queue[5].status = GraphSpecStatus::Failed;
    state.current_spec_id = Some("s5".to_string());
    let theme = Theme::classic();

    let mid = spec_strip_layout(&state, None, 0, 10, 24, &theme, true);
    let mid_row: String = mid.lines[0]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(
        mid_row.starts_with('…') && mid_row.ends_with('…'),
        "{mid_row}"
    );
    let left_of_x = mid_row.split('✗').next().unwrap().matches('✓').count();
    let right_of_x = mid_row.split('✗').nth(1).unwrap().matches('✓').count();
    assert_eq!(
        (left_of_x, right_of_x),
        (1, 2),
        "odd slot goes right: {mid_row}"
    );

    state.current_spec_id = Some("s0".to_string());
    state.spec_queue[0].status = GraphSpecStatus::Failed;
    let start = spec_strip_layout(&state, None, 0, 10, 24, &theme, true);
    let start_row: String = start.lines[0]
        .spans
        .iter()
        .map(|s| s.content.as_ref())
        .collect();
    assert!(
        !start_row.starts_with('…') && start_row.ends_with('…'),
        "{start_row}"
    );
}

fn r9_ensemble_fixture() -> GraphLiveState {
    let mut state = base_state(GraphStatus::Running);
    state.effective_nodes = vec![
        mk_node("m1", "Reviewer [1]", GraphNodeKind::Agent, 0),
        mk_node("m2", "Reviewer [2]", GraphNodeKind::Agent, 1),
        mk_node("j1", "Reviewer (quorum)", GraphNodeKind::Join, 2),
        mk_node("n_end", "Done", GraphNodeKind::Deliver, 3),
    ];
    state.effective_edges = vec![
        mk_edge("em1", "m1", "j1", GraphEdgeCondition::Pass),
        mk_edge("em2", "m2", "j1", GraphEdgeCondition::Pass),
        mk_edge("ej1", "j1", "n_end", GraphEdgeCondition::Pass),
    ];
    state.ensembles = vec![EnsembleLiveInfo {
        ensemble_id: "ens1".to_string(),
        name: "Reviewer".to_string(),
        join_node_id: "j1".to_string(),
        kind: EnsembleKind::Parallel,
        crew_name: None,
        members: vec![
            EnsembleMemberLiveInfo {
                node_id: "m1".to_string(),
                label: "Claude".to_string(),
                status: Some(GraphRunStatus::Pass),
            },
            EnsembleMemberLiveInfo {
                node_id: "m2".to_string(),
                label: "Gemini".to_string(),
                status: Some(GraphRunStatus::Pass),
            },
        ],
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
    }];
    state
}

#[test]
fn r9_ensemble_names_and_quorum_log_dedupe() {
    let now = Utc::now();
    let mut state = r9_ensemble_fixture();
    state.node_runs = vec![
        mk_run(
            "m1",
            GraphRunStatus::Pass,
            1,
            now - Duration::seconds(30),
            5,
            Some("sonnet"),
        ),
        mk_run(
            "m2",
            GraphRunStatus::Pass,
            1,
            now - Duration::seconds(20),
            5,
            Some("gemini-pro"),
        ),
        mk_run(
            "j1",
            GraphRunStatus::Pass,
            1,
            now - Duration::seconds(10),
            1,
            None,
        ),
    ];
    let theme = Theme::classic();
    let lines_same = event_log_lines(&state, 5, 80, "%H:%M", &theme);
    let txt_same: Vec<String> = lines_same
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert!(
        txt_same.iter().all(|l| !l.contains("decision")),
        "{txt_same:?}"
    );
    assert!(txt_same
        .iter()
        .any(|l| l.contains("Reviewer") && l.contains("sonnet")));

    state.node_runs[2].status = GraphRunStatus::Fail;
    let lines_diff = event_log_lines(&state, 5, 80, "%H:%M", &theme);
    let txt_diff: Vec<String> = lines_diff
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert!(
        txt_diff
            .iter()
            .any(|l| l.contains("Reviewer") && l.contains("fail") && l.contains("decision")),
        "expected quorum decision row: {txt_diff:?}"
    );
    assert!(txt_diff
        .iter()
        .all(|l| !l.contains("[1]") && !l.contains("(quorum)")));
}

#[test]
fn r9_exits_and_card_name_ensemble_once_per_condition() {
    let theme = Theme::classic();
    let mut exit_state = r9_ensemble_fixture();
    exit_state
        .effective_nodes
        .push(mk_node("n_src", "Start", GraphNodeKind::Agent, -1));
    exit_state.effective_edges.extend([
        mk_edge("n_src_main", "n_src", "n_end", GraphEdgeCondition::Pass),
        mk_edge("dup1", "n_src", "m1", GraphEdgeCondition::Fail),
        mk_edge("dup2", "n_src", "m2", GraphEdgeCondition::Fail),
    ]);
    let exit_path = build_graph_path(&exit_state);
    let src_exits = exit_path.exits.get("n_src").expect("exits for n_src");
    assert_eq!(
        src_exits
            .iter()
            .filter(|e| matches!(e.condition, GraphEdgeCondition::Fail) && e.to == "ens1")
            .count(),
        1,
        "duplicate Fail exits to the same ensemble must be deduped: {src_exits:?}"
    );
    let empty = HashSet::new();
    let (card_text, _, _) = render_with(
        &exit_state,
        (120, 30),
        &theme,
        false,
        Some("n_src"),
        &empty,
        None,
    );
    assert_eq!(
        card_text.matches("if fail   Reviewer").count(),
        1,
        "detail card exits must name ensemble once per condition: {card_text}"
    );
    assert!(
        !card_text.contains("Reviewer [1]") && !card_text.contains("Reviewer (quorum)"),
        "detail card must not leak member/quorum suffixes: {card_text}"
    );
}

#[test]
fn r9_quorum_dedupes_against_member_that_finished_last() {
    let now = Utc::now();
    let mut state = r9_ensemble_fixture();
    // m1 starts first but finishes last (completed now-1s); m2 starts later
    // and finishes earlier (completed now-10s).
    state.node_runs = vec![
        mk_run(
            "m1",
            GraphRunStatus::Pass,
            1,
            now - Duration::seconds(60),
            59,
            Some("sonnet"),
        ),
        mk_run(
            "m2",
            GraphRunStatus::Fail,
            1,
            now - Duration::seconds(40),
            30,
            Some("gemini"),
        ),
        mk_run(
            "j1",
            GraphRunStatus::Pass,
            1,
            now - Duration::seconds(2),
            1,
            None,
        ),
    ];
    let theme = Theme::classic();
    let lines: Vec<String> = event_log_lines(&state, 5, 80, "%H:%M", &theme)
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert!(
        lines.iter().all(|l| !l.contains("decision")),
        "quorum must hide when it matches the member that finished last: {lines:?}"
    );
    assert!(lines
        .iter()
        .any(|l| l.contains("Reviewer") && l.contains("sonnet")));
    assert!(lines
        .iter()
        .any(|l| l.contains("Reviewer") && l.contains("gemini")));

    state.node_runs[2].status = GraphRunStatus::Fail;
    let diff: Vec<String> = event_log_lines(&state, 5, 80, "%H:%M", &theme)
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
        .collect();
    assert!(
        diff.iter()
            .any(|l| l.contains("Reviewer") && l.contains("fail") && l.contains("decision")),
        "quorum event must show when it differs from the last finisher: {diff:?}"
    );
}

#[test]
fn r10_not_taken_starts_folded_and_expands_only_when_in_set() {
    let mut state = base_state(GraphStatus::Running);
    state
        .effective_nodes
        .push(mk_node("alt1", "HiddenBranch", GraphNodeKind::Agent, 10));
    state.effective_edges.push(mk_edge(
        "ea",
        "n2",
        "alt1",
        GraphEdgeCondition::Route("alt".to_string()),
    ));
    let path = build_graph_path(&state);
    assert_eq!(path.not_taken.len(), 1);
    let group_key = not_taken_group_key(&path.not_taken[0]);
    let theme = Theme::classic();

    let empty = HashSet::new();
    let (folded, _, res_folded) =
        render_with(&state, (100, 30), &theme, false, Some("n2"), &empty, None);
    assert!(folded.contains("▸ alt → HiddenBranch (1)"), "{folded}");
    assert!(!folded.contains("· HiddenBranch"), "{folded}");
    assert_eq!(res_folded.not_taken_rects.len(), 1);
    assert_eq!(res_folded.not_taken_rects[0].0, group_key);

    for width in [120u16, 60] {
        let (text, _, res) =
            render_with(&state, (width, 30), &theme, false, Some("n2"), &empty, None);
        assert!(
            text.contains("▸ alt → HiddenBranch (1)"),
            "Not taken must start folded at {width}:\n{text}"
        );
        assert!(
            !text.contains("· HiddenBranch"),
            "folded Not taken must hide its nodes at {width}:\n{text}"
        );
        assert_eq!(res.not_taken_rects.len(), 1, "group rect at {width}");
    }

    let mut expanded = HashSet::new();
    expanded.insert(group_key.clone());
    let (open, _, _) = render_with(
        &state,
        (100, 30),
        &theme,
        false,
        Some("n2"),
        &expanded,
        Some(&group_key),
    );
    assert!(open.contains("▾ alt → HiddenBranch (1)"), "{open}");
    assert!(open.contains("· HiddenBranch"), "{open}");
}
