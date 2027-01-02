//! Color-mode (`Ansi16`, `NoColor`, light contrast) and error-line extraction
//! tests split from `state_layout_tests.rs` to keep test files compact.

use ratatui::style::{Color, Modifier};
use serde_json::json;

use super::state_layout_tests::{base_state, render_to_text_and_buf, state_for_matrix};
use crate::domain::graphs::GraphStatus;
use crate::tui::app::graph_live_state::{extract_error_first_line, NodeRunInfo};
use crate::tui::ui::theme::{ColorMode, Theme};

#[test]
fn ansi16_render_drops_tinted_backgrounds_and_keeps_marks() {
    let ansi = Theme::classic().apply_color_mode(ColorMode::Ansi16);
    for (status, expected_mark) in [
        (GraphStatus::Failed, '✗'),
        (GraphStatus::AwaitingApproval, '?'),
        (GraphStatus::Paused, '‖'),
        (GraphStatus::Draft, '▸'),
    ] {
        let (state, hl, info) = state_for_matrix(status);
        let (text, buf) = render_to_text_and_buf(&state, 105, 30, true, hl, &info, &ansi);
        assert!(
            text.contains(expected_mark),
            "Ansi16 render for {status:?} missing mark {expected_mark}:\n{text}"
        );
        let has_rgb_bg = buf
            .content
            .iter()
            .any(|cell| matches!(cell.bg, Color::Rgb(_, _, _)));
        assert!(
            !has_rgb_bg,
            "Ansi16 render for {status:?} must drop tinted RGB backgrounds"
        );
    }
}

fn ansi_rgb(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Black => (0, 0, 0),
        Color::Red => (128, 0, 0),
        Color::Green => (0, 128, 0),
        Color::Yellow => (128, 128, 0),
        Color::Blue => (0, 0, 128),
        Color::Magenta => (128, 0, 128),
        Color::Cyan => (0, 128, 128),
        Color::Gray => (192, 192, 192),
        Color::DarkGray => (85, 85, 85),
        Color::White => (255, 255, 255),
        other => panic!("unexpected color for contrast check: {other:?}"),
    }
}

fn rel_lum(c: Color) -> f64 {
    let (r, g, b) = ansi_rgb(c);
    let lin = |ch: u8| {
        let v = ch as f64 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

fn wcag_contrast(fg: Color, bg: Color) -> f64 {
    let l1 = rel_lum(fg);
    let l2 = rel_lum(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

#[test]
fn color_mode_detection_ansi16_nocolor_and_light_contrast() {
    assert_eq!(
        ColorMode::from_env(true, Some("truecolor"), Some("xterm-256color")),
        ColorMode::NoColor
    );
    assert_eq!(
        ColorMode::from_env(false, None, Some("dumb")),
        ColorMode::NoColor
    );
    assert_eq!(
        ColorMode::from_env(false, Some("truecolor"), None),
        ColorMode::TrueColor
    );
    assert_eq!(
        ColorMode::from_env(false, None, Some("xterm-256color")),
        ColorMode::TrueColor
    );
    assert_eq!(
        ColorMode::from_env(false, None, Some("xterm")),
        ColorMode::Ansi16
    );

    let ansi = Theme::classic().apply_color_mode(ColorMode::Ansi16);
    assert_eq!(ansi.info_bg, Color::Reset);
    assert_eq!(ansi.ok_bg, Color::Reset);
    assert_eq!(ansi.warn_bg, Color::Reset);
    assert_eq!(ansi.error_bg, Color::Reset);

    let nocolor = Theme::classic().apply_color_mode(ColorMode::NoColor);
    assert_eq!(nocolor.text_primary, Color::Reset);
    assert_eq!(nocolor.status_fail, Color::Reset);
    assert_eq!(nocolor.info_bg, Color::Reset);

    let mut light = Theme::classic();
    light.panel_bg = Color::Rgb(248, 248, 248);
    assert!(light.is_light());
    let light_ansi = light.apply_color_mode(ColorMode::Ansi16);
    for (role, fg) in [
        ("text_primary", light_ansi.text_primary),
        ("dim_text", light_ansi.dim_text),
        ("muted_text", light_ansi.muted_text),
        ("header_color", light_ansi.header_color),
        ("warning", light_ansi.warning),
        ("error", light_ansi.error),
        ("success", light_ansi.success),
        ("status_running", light_ansi.status_running),
        ("status_ok", light_ansi.status_ok),
        ("status_fail", light_ansi.status_fail),
        ("status_interrupted", light_ansi.status_interrupted),
        ("kind_router", light_ansi.kind_router),
    ] {
        assert!(
            !matches!(fg, Color::Yellow | Color::Cyan | Color::Green),
            "light ANSI16 role {role} must avoid low-contrast {fg:?}"
        );
        let ratio = wcag_contrast(fg, light.panel_bg);
        assert!(
            ratio >= 4.5,
            "light ANSI16 role {role} ({fg:?}) contrast {ratio:.2} < 4.5"
        );
    }

    let state = base_state(GraphStatus::Draft);
    let (txt, buf) = render_to_text_and_buf(
        &state,
        60,
        26,
        false,
        Some("n1"),
        &NodeRunInfo::default(),
        &nocolor,
    );
    assert!(txt.contains("▸"), "NO_COLOR selection must keep ▸:\n{txt}");
    let has_reversed = buf
        .content
        .iter()
        .any(|cell| cell.modifier.contains(Modifier::REVERSED));
    assert!(has_reversed, "NO_COLOR selection must apply REVERSED");
}

#[test]
fn extract_error_first_line_checks_error_reason_and_message() {
    assert_eq!(
        extract_error_first_line(&Some(json!({"error": "  boom  \nsecond line"}))).as_deref(),
        Some("boom")
    );
    assert_eq!(
        extract_error_first_line(&Some(json!({"reason": "quota hit\nmore"}))).as_deref(),
        Some("quota hit")
    );
    assert_eq!(
        extract_error_first_line(&Some(json!({"message": "timed out"}))).as_deref(),
        Some("timed out")
    );
    assert_eq!(extract_error_first_line(&None), None);
}

#[test]
fn width_105_with_rail_and_right_card_renders_not_taken_once() {
    use crate::domain::graphs::{GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind};
    use chrono::Utc;

    let mut state = base_state(GraphStatus::Running);
    state.effective_nodes.push(GraphNode {
        id: "off".to_string(),
        spec_id: Some("s1".to_string()),
        graph_id: None,
        name: "FallbackNode".to_string(),
        kind: GraphNodeKind::Agent,
        config: json!({}),
        position: 10,
        created_at: Utc::now(),
    });
    state.effective_edges.push(GraphEdge {
        id: "e_off".to_string(),
        spec_id: Some("s1".to_string()),
        graph_id: None,
        from_node: "n2".to_string(),
        to_node: "off".to_string(),
        condition: GraphEdgeCondition::Route("alt".to_string()),
    });
    state.current_node_id = Some("n2".to_string());
    let (text, _) = render_to_text_and_buf(
        &state,
        105,
        30,
        false,
        Some("n2"),
        &NodeRunInfo::default(),
        &Theme::classic(),
    );
    assert_eq!(
        text.matches("Not taken").count(),
        1,
        "Not taken must not be duplicated at w=105:\n{text}"
    );
    assert!(
        text.contains("╭─ "),
        "w=105 must show the rounded right detail card:\n{text}"
    );
    assert!(
        text.contains("▸ alt → FallbackNode (1)"),
        "expected folded Not taken header:\n{text}"
    );
    assert!(
        !text.contains("· FallbackNode"),
        "Not taken groups start folded:\n{text}"
    );
    let (wide_text, _) = render_to_text_and_buf(
        &state,
        120,
        30,
        false,
        Some("n2"),
        &NodeRunInfo::default(),
        &Theme::classic(),
    );
    assert_eq!(
        wide_text.matches("Not taken").count(),
        1,
        "Not taken must not be duplicated under right card at w=120:\n{wide_text}"
    );
    assert!(
        wide_text.contains("╭─ "),
        "w=120 must show the right card:\n{wide_text}"
    );
}

#[test]
fn pass_run_message_is_not_treated_as_error_line() {
    use crate::domain::graphs::{GraphNodeRun, GraphRunStatus};
    use crate::tui::app::graph_live_state::build_node_summaries_and_runs;
    use chrono::Utc;

    let now = Utc::now();
    let run = GraphNodeRun {
        id: "r1".to_string(),
        graph_id: "g1".to_string(),
        spec_id: "s1".to_string(),
        node_id: "n2".to_string(),
        status: GraphRunStatus::Pass,
        input: None,
        output: Some(json!({"message": "all checks passed"})),
        started_at: now,
        completed_at: Some(now),
        iteration: 1,
        pid: None,
        boot_id: None,
        session_id: None,
        executed_platform: None,
        executed_model: None,
    };
    let (_, records) = build_node_summaries_and_runs(&[run]);
    assert_eq!(records[0].error_line, None);

    let mut state = base_state(GraphStatus::Running);
    state
        .node_runs
        .push(crate::tui::app::graph_live_state::NodeRunRecord {
            node_id: "n2".to_string(),
            status: GraphRunStatus::Pass,
            iteration: 1,
            started_at: now,
            completed_at: Some(now),
            duration_secs: 5,
            executed_model: None,
            chosen_route: None,
            error_line: Some("all checks passed".to_string()),
        });
    let (text, _) = render_to_text_and_buf(
        &state,
        60,
        26,
        false,
        Some("n2"),
        &NodeRunInfo {
            status: Some(GraphRunStatus::Pass),
            iteration: Some(1),
            ..NodeRunInfo::default()
        },
        &Theme::classic(),
    );
    assert!(
        !text.contains("err: all checks passed"),
        "Pass run must not show err: prefix in inline details:\n{text}"
    );
}

#[test]
fn pending_approval_prompt_stays_on_gate_node_only() {
    use crate::db::graphs::PendingApproval;
    use crate::domain::graphs::{
        GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphRunStatus,
    };
    use chrono::{Duration, Utc};

    let now = Utc::now();
    let mut state = base_state(GraphStatus::AwaitingApproval);
    state.effective_nodes.push(GraphNode {
        id: "gate".to_string(),
        spec_id: Some("s1".to_string()),
        graph_id: None,
        name: "Release Gate".to_string(),
        kind: GraphNodeKind::Approval,
        config: json!({}),
        position: 4,
        created_at: now,
    });
    state.effective_edges.push(GraphEdge {
        id: "e_gate".to_string(),
        spec_id: Some("s1".to_string()),
        graph_id: None,
        from_node: "n3".to_string(),
        to_node: "gate".to_string(),
        condition: GraphEdgeCondition::Pass,
    });
    state.current_node_id = Some("gate".to_string());
    state.current_node_status = Some(GraphRunStatus::Waiting);
    state.pending_approval = Some(PendingApproval {
        run_id: "r-app".to_string(),
        node_id: "gate".to_string(),
        node_name: "Release Gate".to_string(),
        spec_id: "s1".to_string(),
        prompt: "Ship release 3.5?".to_string(),
        artifacts: vec!["notes.md".to_string()],
        requested_at: now - Duration::seconds(90),
    });

    let (other_txt, _) = render_to_text_and_buf(
        &state,
        120,
        46,
        false,
        Some("n1"),
        &NodeRunInfo::default(),
        &Theme::classic(),
    );
    assert!(
        !other_txt.contains("Ship release 3.5?"),
        "approval prompt must not leak into unrelated node card:\n{other_txt}"
    );
    let (gate_txt, _) = render_to_text_and_buf(
        &state,
        120,
        46,
        false,
        Some("gate"),
        &NodeRunInfo::default(),
        &Theme::classic(),
    );
    assert!(
        gate_txt.contains("Ship release 3.5?"),
        "approval prompt must appear on gate card:\n{gate_txt}"
    );
    // Narrow rail uses pending_approval.requested_at (90s = 1m30s) even without node summary.
    let (narrow_txt, _) = render_to_text_and_buf(
        &state,
        60,
        26,
        true,
        Some("gate"),
        &NodeRunInfo::default(),
        &Theme::classic(),
    );
    assert!(
        narrow_txt.contains("waiting 1m30s"),
        "narrow approval cue must use pending_approval.requested_at:\n{narrow_txt}"
    );
}

#[test]
fn rail_failed_cue_covers_error_status() {
    use crate::domain::graphs::GraphRunStatus;
    use crate::tui::app::graph_live_state::{NodeRunRecord, NodeRunSummary};
    use chrono::{Duration, Utc};

    let now = Utc::now();
    let mut state = base_state(GraphStatus::Failed);
    state.current_node_id = Some("n2".to_string());
    state.current_node_status = Some(GraphRunStatus::Error);
    state.node_summaries.insert(
        "n2".to_string(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Error),
            rounds: 1,
            duration_secs: 12,
            started_at: Some(now - Duration::seconds(12)),
            executed_model: None,
            last_seq: 1,
        },
    );
    state.node_runs.push(NodeRunRecord {
        node_id: "n2".to_string(),
        status: GraphRunStatus::Error,
        iteration: 1,
        started_at: now - Duration::seconds(12),
        completed_at: Some(now),
        duration_secs: 12,
        executed_model: None,
        chosen_route: None,
        error_line: Some("timeout talking to backend".to_string()),
    });
    let (rail_txt, _) = render_to_text_and_buf(
        &state,
        60,
        26,
        true,
        Some("n2"),
        &NodeRunInfo::default(),
        &Theme::classic(),
    );
    assert!(
        rail_txt.contains("timeout talking to backend") && rail_txt.contains("t output"),
        "narrow rail must show failed cue for Error status:\n{rail_txt}"
    );
}

#[test]
fn panel_term_height_sets_log_rows() {
    use super::render::render_graph_live_view;
    use super::LiveViewContext;
    use crate::domain::graphs::GraphRunStatus;
    use crate::tui::app::graph_live_state::NodeRunRecord;
    use chrono::{Duration, Utc};
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use ratatui::Terminal;

    let now = Utc::now();
    let mut state = base_state(GraphStatus::Running);
    for i in 1..=6 {
        state.node_runs.push(NodeRunRecord {
            node_id: "n2".to_string(),
            status: GraphRunStatus::Pass,
            iteration: i,
            started_at: now - Duration::seconds(60 * (7 - i)),
            completed_at: Some(now - Duration::seconds(60 * (7 - i) - 5)),
            duration_secs: 5,
            executed_model: None,
            chosen_route: None,
            error_line: Some(format!("log-r{i}")),
        });
    }
    let info = NodeRunInfo::default();
    let theme = Theme::classic();
    let count_log_rows = |panel_h: u16, term_h: u16| -> usize {
        let mut terminal = Terminal::new(TestBackend::new(120, panel_h)).unwrap();
        terminal
            .draw(|frame| {
                render_graph_live_view(
                    frame,
                    Rect::new(0, 0, 120, panel_h),
                    &LiveViewContext {
                        expanded_not_taken: &std::collections::HashSet::new(),
                        selected_not_taken: None,
                        state: &state,
                        follow: true,
                        follow_anchor: None,
                        highlighted_node_id: Some("n2"),
                        node_info: &info,
                        blocked: false,
                        now,
                        theme: &theme,
                        time_format: "%H:%M",
                        selected_spec_id: None,
                        spec_scroll: 0,
                        scroll: 0,
                        narrow: false,
                        term_height: term_h,
                        running_node_id: None,
                        anim_tick: None,
                        hovered_key: None,
                    },
                );
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let lines: Vec<String> = (0..panel_h)
            .map(|y| (0..120).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        let after_rec = lines
            .iter()
            .position(|l| l.starts_with("on error →"))
            .map(|idx| &lines[idx + 1..])
            .expect("missing recovery line above log");
        (1..=6)
            .filter(|i| after_rec.iter().any(|l| l.contains(&format!("log-r{i}"))))
            .count()
    };
    assert_eq!(count_log_rows(22, 24), 3);
    assert_eq!(count_log_rows(38, 40), 5);
    assert_eq!(count_log_rows(20, 22), 0);
}
