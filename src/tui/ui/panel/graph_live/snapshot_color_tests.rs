//! Colour snapshot tests for the approved graph drawing at widths 105, 117
//! and the narrow rail at 58 across running, failed, and waiting graphs.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use ratatui::Terminal;
use serde_json::json;

use super::detail::right_card_width;
use super::render::{body_layout, render_graph_live_view};
use super::LiveViewContext;
use crate::db::graphs::PendingApproval;
use crate::domain::graphs::{
    EnsembleKind, GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphRunStatus,
    GraphSpecStatus, GraphStatus,
};
use crate::tui::app::graph_live_state::{
    EnsembleLiveInfo, EnsembleMemberLiveInfo, GraphLiveState, NodeRunInfo, NodeRunRecord,
    NodeRunSummary, SpecQueueEntry,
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

fn mk_edge(id: &str, from: &str, to: &str, cond: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: Some("s1".to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition: cond,
    }
}

fn mk_run(
    node_id: &str,
    status: GraphRunStatus,
    iter: i64,
    started_at: DateTime<Utc>,
    dur: i64,
    model: Option<&str>,
) -> NodeRunRecord {
    NodeRunRecord {
        node_id: node_id.to_string(),
        status,
        iteration: iter,
        started_at,
        completed_at: (dur > 0).then_some(started_at + Duration::seconds(dur)),
        duration_secs: dur,
        executed_model: model.map(str::to_string),
        chosen_route: None,
        error_line: None,
    }
}

fn fixture_state(status: GraphStatus) -> GraphLiveState {
    let now = Utc::now();
    let mut impl_node = mk_node("impl", "Implementer", GraphNodeKind::Agent, 2);
    impl_node.config = json!({ "crew": "e2-rev2" });
    let mut nodes = vec![
        mk_node("chk", "Start", GraphNodeKind::Check, 0),
        mk_node("rtr", "Route tier", GraphNodeKind::Router, 1),
        impl_node,
        mk_node("rev", "Reviewer", GraphNodeKind::Agent, 3),
        mk_node("apr", "Approve", GraphNodeKind::Approval, 4),
        mk_node("end", "Commit", GraphNodeKind::Check, 5),
        mk_node("triv", "Trivial", GraphNodeKind::Check, 6),
        mk_node("res", "Resilience", GraphNodeKind::Agent, 7),
    ];
    if status == GraphStatus::Running {
        nodes.push(mk_node("aud_join", "Auditor", GraphNodeKind::Join, 8));
    }
    let edges = vec![
        mk_edge("e1", "chk", "rtr", GraphEdgeCondition::Pass),
        mk_edge("e2", "rtr", "impl", GraphEdgeCondition::Pass),
        mk_edge(
            "e2t",
            "rtr",
            "triv",
            GraphEdgeCondition::Route("small".to_string()),
        ),
        mk_edge("e3", "impl", "rev", GraphEdgeCondition::Pass),
        mk_edge("e4", "rev", "impl", GraphEdgeCondition::Fail),
        mk_edge("e5", "rev", "apr", GraphEdgeCondition::Pass),
        mk_edge("e6", "apr", "end", GraphEdgeCondition::Pass),
        mk_edge("e7", "rev", "res", GraphEdgeCondition::Error),
    ];

    let mut summaries = HashMap::new();
    summaries.insert(
        "chk".to_string(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Pass),
            rounds: 1,
            duration_secs: 1,
            started_at: Some(now - Duration::minutes(10)),
            executed_model: None,
            last_seq: 1,
        },
    );
    summaries.insert(
        "rtr".to_string(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Pass),
            rounds: 1,
            duration_secs: 19,
            started_at: Some(now - Duration::minutes(9)),
            executed_model: None,
            last_seq: 2,
        },
    );
    summaries.insert(
        "impl".to_string(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Pass),
            rounds: 3,
            duration_secs: 90,
            started_at: Some(now - Duration::minutes(7)),
            executed_model: Some("gemini-helium".to_string()),
            last_seq: 3,
        },
    );
    let rev_status = match status {
        GraphStatus::Failed => GraphRunStatus::Fail,
        GraphStatus::AwaitingApproval => GraphRunStatus::Pass,
        _ => GraphRunStatus::Running,
    };
    summaries.insert(
        "rev".to_string(),
        NodeRunSummary {
            status: Some(rev_status),
            rounds: 2,
            duration_secs: if rev_status == GraphRunStatus::Running {
                0
            } else {
                45
            },
            started_at: Some(now - Duration::minutes(3)),
            executed_model: Some("codex".to_string()),
            last_seq: 4,
        },
    );
    if status == GraphStatus::AwaitingApproval {
        summaries.insert(
            "apr".to_string(),
            NodeRunSummary {
                status: Some(GraphRunStatus::Waiting),
                rounds: 1,
                duration_secs: 0,
                started_at: Some(now - Duration::minutes(2)),
                executed_model: None,
                last_seq: 5,
            },
        );
    }

    let mut runs = vec![
        mk_run(
            "chk",
            GraphRunStatus::Pass,
            1,
            now - Duration::minutes(10),
            1,
            None,
        ),
        mk_run(
            "rtr",
            GraphRunStatus::Pass,
            1,
            now - Duration::minutes(9),
            19,
            None,
        ),
        mk_run(
            "rev",
            GraphRunStatus::Fail,
            1,
            now - Duration::minutes(6),
            20,
            Some("codex"),
        ),
        mk_run(
            "impl",
            GraphRunStatus::Pass,
            3,
            now - Duration::minutes(5),
            90,
            Some("gemini-helium"),
        ),
        mk_run(
            "rev",
            rev_status,
            2,
            now - Duration::minutes(3),
            if rev_status == GraphRunStatus::Running {
                0
            } else {
                45
            },
            Some("codex"),
        ),
    ];
    if rev_status == GraphRunStatus::Fail {
        runs.last_mut().unwrap().error_line = Some("clippy failed".to_string());
    }

    let current_node_id = match status {
        GraphStatus::AwaitingApproval => "apr",
        _ => "rev",
    };
    let ensembles = if status == GraphStatus::Running {
        vec![EnsembleLiveInfo {
            ensemble_id: "ens-rev".to_string(),
            name: "Reviewer".to_string(),
            join_node_id: "aud_join".to_string(),
            kind: EnsembleKind::RoundRobin,
            crew_name: Some("e2-rev2".to_string()),
            members: vec![EnsembleMemberLiveInfo {
                node_id: "rev".to_string(),
                label: "codex".to_string(),
                status: Some(GraphRunStatus::Running),
            }],
            straggler_timeout_minutes: None,
            quorum_grace_minutes: None,
        }]
    } else {
        Vec::new()
    };

    GraphLiveState {
        graph_id: "g1".to_string(),
        graph_name: "canopy-engine-next".to_string(),
        graph_status: status,
        workdir: "/tmp/work".to_string(),
        trigger_type: "manual".to_string(),
        schedule_expr: None,
        watch_path: None,
        autorun_at: None,
        spec_queue: vec![
            SpecQueueEntry {
                spec_id: "s0".to_string(),
                spec_name: "earlier".to_string(),
                status: GraphSpecStatus::Completed,
                failure_reason: None,
                spec_code: Some("FIX-14".to_string()),
                spec_type: None,
                spec_scope: None,
            },
            SpecQueueEntry {
                spec_id: "s1".to_string(),
                spec_name: "draw the graph view with the approved colours".to_string(),
                status: GraphSpecStatus::Running,
                failure_reason: None,
                spec_code: Some("FIX-15".to_string()),
                spec_type: None,
                spec_scope: None,
            },
        ],
        done_count: 1,
        total_count: 2,
        current_spec_id: Some("s1".to_string()),
        effective_nodes: nodes,
        effective_edges: edges,
        ensembles,
        router_taken_routes: HashMap::new(),
        pause_waiting_for: Vec::new(),
        pending_approval: (status == GraphStatus::AwaitingApproval).then(|| PendingApproval {
            run_id: "run-apr".to_string(),
            spec_id: "s1".to_string(),
            node_id: "apr".to_string(),
            node_name: "Approve".to_string(),
            prompt: "Ship it?".to_string(),
            artifacts: Vec::new(),
            requested_at: now - Duration::minutes(2),
        }),
        current_node_id: Some(current_node_id.to_string()),
        current_node_status: Some(if status == GraphStatus::AwaitingApproval {
            GraphRunStatus::Waiting
        } else {
            rev_status
        }),
        current_node_started_at: Some(now - Duration::minutes(3)),
        current_node_iteration: Some(2),
        node_summaries: summaries,
        node_runs: runs,
    }
}

fn render_buf(state: &GraphLiveState, width: u16, height: u16, theme: &Theme) -> (String, Buffer) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    let empty = HashSet::new();
    let info = NodeRunInfo::default();
    let running_node_id = (state.graph_status == GraphStatus::Running)
        .then_some(state.current_node_id.as_deref())
        .flatten();
    let ctx = LiveViewContext {
        state,
        follow: true,
        follow_anchor: state.current_node_id.as_deref(),
        highlighted_node_id: state.current_node_id.as_deref(),
        node_info: &info,
        blocked: false,
        now: Utc::now(),
        theme,
        time_format: "%H:%M",
        selected_spec_id: None,
        spec_scroll: 0,
        scroll: 0,
        narrow: width < 64,
        term_height: height,
        running_node_id,
        anim_tick: None,
        hovered_key: None,
        expanded_not_taken: &empty,
        selected_not_taken: None,
    };
    terminal
        .draw(|frame| {
            render_graph_live_view(frame, frame.area(), &ctx);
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
    (text, buf)
}

fn has_cell(buf: &Buffer, sym: &str, fg: Color, bg: Option<Color>, bold: bool) -> bool {
    buf.content.iter().any(|c| {
        c.symbol() == sym
            && c.fg == fg
            && bg.is_none_or(|b| c.bg == b)
            && (!bold || c.modifier.contains(Modifier::BOLD))
    })
}

fn find_log_word_fg(buf: &Buffer, width: u16, height: u16, word: &str) -> Option<Color> {
    let mut in_log = false;
    for y in 0..height {
        let row: String = (0..width).map(|x| buf[(x, y)].symbol()).collect();
        if row.contains("── log ─") {
            in_log = true;
            continue;
        }
        if !in_log {
            continue;
        }
        if let Some(byte_idx) = row.find(word) {
            let col = row[..byte_idx].chars().count() as u16;
            return Some(buf[(col, y)].fg);
        }
    }
    None
}

#[test]
fn body_layout_matches_approved_widths_105_117_and_58() {
    assert_eq!(right_card_width(105), Some(39));
    assert_eq!(body_layout(105, true), (Some(39), 64, false));
    assert_eq!(right_card_width(117), Some(44));
    assert_eq!(body_layout(117, true), (Some(44), 71, false));
    assert_eq!(right_card_width(58), None);
    assert_eq!(body_layout(58, true), (None, 58, true));
}

#[test]
fn running_graph_colors_at_105_and_117() {
    let theme = Theme::classic();
    let state = fixture_state(GraphStatus::Running);
    for w in [105u16, 117u16] {
        let (text, buf) = render_buf(&state, w, 46, &theme);
        assert!(
            !text.contains("Workdir:"),
            "no Workdir row at w={w}:\n{text}"
        );
        assert!(!text.contains("[running]"), "no [running] badge at w={w}");
        assert!(text.contains("following"), "following badge at w={w}");
        assert!(text.contains("▌agent"), "legend present at w={w}");
        assert!(text.contains("── log ─"), "log rule present at w={w}");
        assert!(text.contains("Not taken"), "Not taken below card at w={w}");
        assert!(
            text.contains("started"),
            "running card shows started at w={w}"
        );
        assert!(
            text.contains("members"),
            "running ensemble shows members at w={w}"
        );
        assert!(text.contains("if error"), "error exit shown at w={w}");
        assert!(
            text.contains("╭") && text.contains("╰"),
            "rounded card corners at w={w}"
        );
        assert!(
            text.contains("▼"),
            "amber top caret on active card at w={w}"
        );
        assert!(text.contains("┆"), "taken return arc drawn at w={w}");
        assert!(has_cell(
            &buf,
            "▌",
            theme.graph_edge_check,
            Some(theme.graph_bg_check),
            false
        ));
        assert!(has_cell(
            &buf,
            "▌",
            theme.graph_edge_router,
            Some(theme.graph_bg_router),
            false
        ));
        assert!(has_cell(
            &buf,
            "▌",
            theme.graph_edge_agent,
            Some(theme.graph_bg_agent),
            false
        ));
        assert!(has_cell(
            &buf,
            "▌",
            theme.graph_pending_edge,
            Some(theme.graph_bg_pending),
            false
        ));
        assert!(has_cell(&buf, "┃", theme.graph_edge_agent, None, false));
        assert!(has_cell(&buf, "│", theme.graph_pending_edge, None, false));
        assert!(has_cell(
            &buf,
            "╭",
            theme.graph_edge_agent,
            Some(theme.graph_bg_active),
            false
        ));
        assert!(has_cell(
            &buf,
            "▼",
            theme.status_interrupted,
            Some(theme.graph_bg_active),
            false
        ));
        assert!(has_cell(&buf, "╭", theme.graph_line, None, false));
        assert!(has_cell(&buf, "╭", theme.graph_red, None, false));
        assert!(has_cell(&buf, "╌", theme.graph_red, None, false));
        assert!(has_cell(&buf, "▶", theme.graph_red, None, false));
        assert!(has_cell(&buf, "┆", theme.graph_red, None, false));
        assert!(has_cell(&buf, "╰", theme.graph_red, None, false));
        assert!(has_cell(&buf, "f", theme.graph_red, None, true));
        assert!(has_cell(
            &buf,
            "3",
            theme.status_interrupted,
            Some(theme.graph_bg_agent),
            false
        ));
        assert_eq!(find_log_word_fg(&buf, w, 46, "fail"), Some(theme.graph_red));
        assert_eq!(find_log_word_fg(&buf, w, 46, "pass"), Some(theme.status_ok));
        assert_eq!(
            find_log_word_fg(&buf, w, 46, "started"),
            Some(theme.status_interrupted)
        );
        assert!(has_cell(&buf, "▶", theme.status_interrupted, None, true));
    }
}

#[test]
fn failed_and_waiting_cards_keep_semantic_colors_at_105_and_117() {
    let theme = Theme::classic();
    for w in [105u16, 117u16] {
        let (fail_text, fail_buf) = render_buf(&fixture_state(GraphStatus::Failed), w, 46, &theme);
        assert!(
            fail_text.contains("clippy failed"),
            "fail card text at w={w}"
        );
        assert!(
            fail_text.contains("kind"),
            "finished card shows kind at w={w}"
        );
        assert!(
            fail_text.contains("rounds"),
            "finished card shows rounds at w={w}"
        );
        assert!(has_cell(
            &fail_buf,
            "╭",
            theme.graph_red,
            Some(theme.error_bg),
            false
        ));
        assert!(has_cell(
            &fail_buf,
            "✗",
            theme.graph_red,
            Some(theme.error_bg),
            true
        ));

        let (wait_text, wait_buf) =
            render_buf(&fixture_state(GraphStatus::AwaitingApproval), w, 46, &theme);
        assert!(wait_text.contains("waiting"), "waiting card text at w={w}");
        assert!(has_cell(
            &wait_buf,
            "╭",
            theme.warning,
            Some(theme.warn_bg),
            false
        ));
    }
}

#[test]
fn narrow_rail_at_58_uses_approved_grounds_and_omits_legend() {
    let theme = Theme::classic();
    let (run_text, run_buf) = render_buf(&fixture_state(GraphStatus::Running), 58, 30, &theme);
    assert!(!run_text.contains("▌agent"), "no legend under 100 cols");
    assert!(
        run_text.contains("╭") && run_text.contains("╰"),
        "rounded active card in rail"
    );
    assert!(has_cell(
        &run_buf,
        "▌",
        theme.graph_edge_check,
        Some(theme.graph_bg_check),
        false
    ));
    assert!(has_cell(
        &run_buf,
        "▌",
        theme.graph_edge_agent,
        Some(theme.graph_bg_agent),
        false
    ));
    assert!(has_cell(
        &run_buf,
        "▌",
        theme.graph_edge_router,
        Some(theme.graph_bg_router),
        false
    ));
    assert!(has_cell(
        &run_buf,
        "▌",
        theme.graph_pending_edge,
        Some(theme.graph_bg_pending),
        false
    ));
    assert!(has_cell(&run_buf, "┃", theme.graph_edge_agent, None, false));
    assert!(has_cell(
        &run_buf,
        "╭",
        theme.graph_edge_agent,
        Some(theme.graph_bg_active),
        false
    ));

    let (_fail_text, fail_buf) = render_buf(&fixture_state(GraphStatus::Failed), 58, 30, &theme);
    assert!(has_cell(&fail_buf, "✗", theme.graph_red, None, false));

    let (_wait_text, wait_buf) = render_buf(
        &fixture_state(GraphStatus::AwaitingApproval),
        58,
        30,
        &theme,
    );
    assert!(has_cell(
        &wait_buf,
        "?",
        theme.status_interrupted,
        None,
        false
    ));
}

#[test]
fn ansi16_and_no_color_drop_node_grounds() {
    let state = fixture_state(GraphStatus::Running);
    for mode in [ColorMode::Ansi16, ColorMode::NoColor] {
        let theme = Theme::classic().apply_color_mode(mode);
        let (_, buf) = render_buf(&state, 105, 46, &theme);
        if mode == ColorMode::NoColor {
            assert!(buf
                .content
                .iter()
                .all(|c| c.fg == Color::Reset && c.bg == Color::Reset));
        } else {
            // Row 0 carries the `following` badge bg; every body/log row drops tinted grounds.
            for y in 1..46u16 {
                for x in 0..105u16 {
                    assert_eq!(
                        buf[(x, y)].bg,
                        Color::Reset,
                        "expected Reset bg in Ansi16 at ({x},{y})"
                    );
                }
            }
        }
    }
}

#[test]
fn detail_card_keeps_long_route_exit_inside_border_and_fits_interrupted_member() {
    let theme = Theme::classic();
    let mut state = fixture_state(GraphStatus::Running);
    state.effective_edges.push(mk_edge(
        "e_long",
        "rev",
        "end",
        GraphEdgeCondition::Route("very_long_route_name".to_string()),
    ));
    state.ensembles[0].members.push(EnsembleMemberLiveInfo {
        node_id: "rev_int".to_string(),
        label: "muse".to_string(),
        status: Some(GraphRunStatus::Interrupted),
    });
    let (text, buf) = render_buf(&state, 105, 46, &theme);
    assert!(
        text.contains("interrupted"),
        "member status 'interrupted' must not truncate:\n{text}"
    );
    let card_right_x = 104u16;
    let mut found_route_row = false;
    for y in 0..46u16 {
        let row: String = (0..105u16).map(|x| buf[(x, y)].symbol()).collect();
        if row.contains("if very_long_route") {
            found_route_row = true;
            assert_eq!(
                buf[(card_right_x, y)].symbol(),
                "│",
                "long route exit must not push right card border out:\n{row}"
            );
        }
    }
    assert!(found_route_row, "expected long route exit in card:\n{text}");
}
