//! Render and unit tests covering graph live states, recovery nodes, right
//! detail card, event log height rules, narrow left-rail layout, color modes
//! (`Ansi16`, `NoColor`, light contrast), and the size matrix (widths
//! 40/60/80/105/160, heights 20/26/46).

use std::collections::HashMap;

use chrono::{Duration, Utc};
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::Terminal;
use serde_json::json;

use super::log::{event_log_lines, log_row_count, recovery_line};
use super::path::build_graph_path;
use super::render::render_graph_live_view;
use super::LiveViewContext;
use crate::db::graphs::PendingApproval;
use crate::db::mutex_store::MutexWaitDetail;
use crate::domain::graphs::{
    EnsembleKind, GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphRunStatus,
    GraphSpecStatus, GraphStatus,
};
use crate::tui::app::graph_live_state::{
    EnsembleLiveInfo, EnsembleMemberLiveInfo, GraphLiveState, NodeRunInfo, NodeRunRecord,
    NodeRunSummary, SpecQueueEntry,
};
use crate::tui::ui::theme::Theme;

fn make_node(id: &str, name: &str, kind: GraphNodeKind, pos: i64) -> GraphNode {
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

fn make_edge(id: &str, from: &str, to: &str, cond: GraphEdgeCondition) -> GraphEdge {
    GraphEdge {
        id: id.to_string(),
        spec_id: Some("s1".to_string()),
        graph_id: None,
        from_node: from.to_string(),
        to_node: to.to_string(),
        condition: cond,
    }
}

pub(super) fn base_state(status: GraphStatus) -> GraphLiveState {
    let nodes = vec![
        make_node("n1", "Designer", GraphNodeKind::Agent, 0),
        make_node("n2", "Implementer", GraphNodeKind::Agent, 1),
        make_node("n3", "Reviewer", GraphNodeKind::Check, 2),
        make_node("n4", "Resilience", GraphNodeKind::Agent, 3),
    ];
    let edges = vec![
        make_edge("e1", "n1", "n2", GraphEdgeCondition::Pass),
        make_edge("e2", "n2", "n3", GraphEdgeCondition::Pass),
        make_edge("e3", "n3", "n2", GraphEdgeCondition::Fail),
        make_edge("e4", "n2", "n4", GraphEdgeCondition::Error),
        make_edge("e5", "n3", "n4", GraphEdgeCondition::Error),
    ];
    GraphLiveState {
        graph_id: "g1".to_string(),
        graph_name: "demo-graph".to_string(),
        graph_status: status,
        workdir: "/tmp/demo".to_string(),
        trigger_type: "manual".to_string(),
        schedule_expr: None,
        watch_path: None,
        autorun_at: None,
        pause_waiting_for: Vec::new(),
        pending_approval: None,
        spec_queue: vec![SpecQueueEntry {
            spec_id: "s1".to_string(),
            spec_name: "spec-alpha".to_string(),
            status: GraphSpecStatus::Running,
            failure_reason: None,
            spec_code: Some("UI-1".to_string()),
            spec_type: None,
            spec_scope: None,
        }],
        done_count: 0,
        total_count: 1,
        current_spec_id: Some("s1".to_string()),
        effective_nodes: nodes,
        effective_edges: edges,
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

pub(super) fn render_to_text_and_buf(
    state: &GraphLiveState,
    width: u16,
    height: u16,
    follow: bool,
    highlighted: Option<&str>,
    node_info: &NodeRunInfo,
    theme: &Theme,
) -> (String, ratatui::buffer::Buffer) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    let now = Utc::now();
    let running = (state.graph_status == GraphStatus::Running
        && state.current_node_status == Some(GraphRunStatus::Running))
    .then_some(state.current_node_id.as_deref())
    .flatten();
    terminal
        .draw(|frame| {
            let area = Rect::new(0, 0, width, height);
            render_graph_live_view(
                frame,
                area,
                &LiveViewContext {
                    expanded_not_taken: &std::collections::HashSet::new(),
                    selected_not_taken: None,
                    state,
                    follow,
                    follow_anchor: None,
                    highlighted_node_id: highlighted,
                    node_info,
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
                },
            );
        })
        .unwrap();
    let buf = terminal.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..height {
        let row: String = (0..width).map(|x| buf[(x, y)].symbol()).collect();
        out.push_str(row.trim_end());
        out.push('\n');
    }
    (out, buf)
}

#[test]
fn recovery_node_detected_and_omitted_from_exits_and_not_taken() {
    let state = base_state(GraphStatus::Running);
    let path = build_graph_path(&state);
    assert_eq!(path.recovery_nodes, vec!["n4".to_string()]);
    assert!(path.not_taken.is_empty());
    assert!(path.unreachable.is_empty());
    assert!(!path
        .exits
        .values()
        .flatten()
        .any(|e| e.to == "n4" && matches!(e.condition, GraphEdgeCondition::Error)));

    let line = recovery_line(&path, &state, 80, &Theme::classic()).unwrap();
    let rendered: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(rendered, "on error → Resilience");
}

#[test]
fn single_error_source_is_not_recovery_node() {
    let mut state = base_state(GraphStatus::Running);
    state.effective_edges.retain(|e| e.id != "e5");
    let path = build_graph_path(&state);
    assert!(path.recovery_nodes.is_empty());
}

#[test]
fn failed_state_shows_header_red_card_error_and_output_key() {
    let now = Utc::now();
    let mut state = base_state(GraphStatus::Failed);
    state.current_node_id = Some("n2".to_string());
    state.current_node_status = Some(GraphRunStatus::Fail);
    state.node_summaries.insert(
        "n2".to_string(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Fail),
            rounds: 2,
            duration_secs: 45,
            started_at: Some(now - Duration::seconds(45)),
            executed_model: Some("sonnet".to_string()),
            last_seq: 1,
        },
    );
    state.node_runs.push(NodeRunRecord {
        node_id: "n2".to_string(),
        status: GraphRunStatus::Fail,
        iteration: 2,
        started_at: now - Duration::seconds(45),
        completed_at: Some(now),
        duration_secs: 45,
        executed_model: Some("sonnet".to_string()),
        chosen_route: None,
        error_line: Some("compiler exploded on line 9".to_string()),
    });

    let info = NodeRunInfo {
        status: Some(GraphRunStatus::Fail),
        iteration: Some(2),
        ..NodeRunInfo::default()
    };
    let (text, _) =
        render_to_text_and_buf(&state, 120, 46, true, Some("n2"), &info, &Theme::classic());
    assert!(text.contains("✗ demo-graph"), "{text}");
    assert!(text.contains("✗ Implementer"), "{text}");
    assert!(text.contains("round 2"), "{text}");
    assert!(text.contains("compiler exploded"), "{text}");
    assert!(text.contains("t output"), "{text}");
}

#[test]
fn waiting_for_approval_shows_amber_card_keys_prompt_and_no_dot() {
    let now = Utc::now();
    let mut state = base_state(GraphStatus::AwaitingApproval);
    state.effective_nodes.push(make_node(
        "gate",
        "Release Gate",
        GraphNodeKind::Approval,
        4,
    ));
    state
        .effective_edges
        .push(make_edge("e6", "n3", "gate", GraphEdgeCondition::Pass));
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

    let (text, _) = render_to_text_and_buf(
        &state,
        120,
        46,
        true,
        Some("gate"),
        &NodeRunInfo::default(),
        &Theme::classic(),
    );
    assert!(text.contains("waiting for you"), "{text}");
    assert!(text.contains("? Release Gate"), "{text}");
    assert!(text.contains("a approve · R reject"), "{text}");
    assert!(text.contains("Ship release 3.5?"), "{text}");
    assert!(!text.contains('●'), "no travelling dot allowed:\n{text}");
}

#[test]
fn paused_and_pausing_show_no_dot_and_name_resume_or_target() {
    let mut paused = base_state(GraphStatus::Paused);
    paused.current_node_id = Some("n2".to_string());
    paused.current_node_status = Some(GraphRunStatus::Running);
    let (paused_txt, _) = render_to_text_and_buf(
        &paused,
        105,
        30,
        true,
        Some("n2"),
        &NodeRunInfo::default(),
        &Theme::classic(),
    );
    assert!(paused_txt.contains("paused"), "{paused_txt}");
    assert!(paused_txt.contains("c retry · C skip"), "{paused_txt}");
    assert!(
        !paused_txt.contains('●'),
        "no dot while paused:\n{paused_txt}"
    );

    let mut pausing = base_state(GraphStatus::Pausing);
    pausing.pause_waiting_for = vec!["Implementer".to_string()];
    let (pausing_txt, _) = render_to_text_and_buf(
        &pausing,
        105,
        30,
        true,
        None,
        &NodeRunInfo::default(),
        &Theme::classic(),
    );
    assert!(pausing_txt.contains("pausing"), "{pausing_txt}");
    assert!(pausing_txt.contains("Implementer"), "{pausing_txt}");
    assert!(
        !pausing_txt.contains('●'),
        "no dot while pausing:\n{pausing_txt}"
    );
}

#[test]
fn never_run_graph_marks_all_pending_and_logs_no_runs_yet() {
    let state = base_state(GraphStatus::Draft);
    let (text, buf) = render_to_text_and_buf(
        &state,
        120,
        30,
        true,
        None,
        &NodeRunInfo::default(),
        &Theme::classic(),
    );
    assert!(text.contains('○'), "{text}");
    assert!(
        text.contains('▸'),
        "first node should be selected on never-run graph:\n{text}"
    );
    assert!(
        buf.content
            .iter()
            .any(|cell| cell.modifier.contains(Modifier::REVERSED)),
        "selected first node must carry REVERSED modifier"
    );
    assert!(text.contains("no runs yet"), "{text}");
    assert!(text.contains("kind") && text.contains("agent"), "{text}");

    let (narrow_txt, narrow_buf) = render_to_text_and_buf(
        &state,
        60,
        26,
        true,
        None,
        &NodeRunInfo::default(),
        &Theme::classic(),
    );
    assert!(
        narrow_txt.contains('▸'),
        "narrow never-run graph should select first node:\n{narrow_txt}"
    );
    assert!(
        narrow_txt.contains("agent · pending"),
        "narrow never-run graph should show inline detail:\n{narrow_txt}"
    );
    assert!(narrow_buf
        .content
        .iter()
        .any(|cell| cell.modifier.contains(Modifier::REVERSED)));
}

#[test]
fn detail_card_shows_every_round_without_capping_at_six() {
    let now = Utc::now();
    let mut state = base_state(GraphStatus::Running);
    state.current_node_status = Some(GraphRunStatus::Pass);
    for i in 1..=8 {
        state.node_runs.push(NodeRunRecord {
            node_id: "n2".to_string(),
            status: GraphRunStatus::Pass,
            iteration: i,
            started_at: now - Duration::seconds(60 * (9 - i)),
            completed_at: Some(now - Duration::seconds(60 * (9 - i) - 10)),
            duration_secs: 10,
            executed_model: None,
            chosen_route: None,
            error_line: None,
        });
    }
    let (text, _) = render_to_text_and_buf(
        &state,
        120,
        46,
        false,
        Some("n2"),
        &NodeRunInfo::default(),
        &Theme::classic(),
    );
    for i in 1..=8 {
        let marker = format!(" {i}  pass");
        assert!(text.contains(&marker), "missing {marker} in:\n{text}");
    }
}

#[test]
fn log_row_counts_follow_height_thresholds() {
    assert_eq!(log_row_count(20), 0);
    assert_eq!(log_row_count(23), 0);
    assert_eq!(log_row_count(24), 3);
    assert_eq!(log_row_count(26), 3);
    assert_eq!(log_row_count(39), 3);
    assert_eq!(log_row_count(40), 5);
    assert_eq!(log_row_count(46), 5);

    let now = Utc::now();
    let mut state = base_state(GraphStatus::Running);
    for i in 1..=6 {
        state.node_runs.push(NodeRunRecord {
            node_id: "n2".to_string(),
            status: GraphRunStatus::Pass,
            iteration: i,
            started_at: now - Duration::seconds(60 * (7 - i)),
            completed_at: Some(now - Duration::seconds(60 * (7 - i) - 10)),
            duration_secs: 10,
            executed_model: None,
            chosen_route: None,
            error_line: Some(format!("step-{i}")),
        });
    }
    let lines = event_log_lines(&state, 5, 80, "%H:%M", &Theme::classic());
    assert_eq!(lines.len(), 6);
    let rule: String = lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(rule.starts_with("── log ─"), "{rule}");
    let first: String = lines[1].spans.iter().map(|s| s.content.as_ref()).collect();
    let last: String = lines[5].spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(first.contains("step-2"), "{first}");
    assert!(last.contains("step-6"), "{last}");
}

#[test]
fn right_card_shows_ensemble_waiting_exits_and_not_taken_below() {
    let mut state = base_state(GraphStatus::Running);
    state
        .effective_nodes
        .push(make_node("off", "FallbackNode", GraphNodeKind::Agent, 10));
    state.effective_edges.push(make_edge(
        "e_off",
        "n2",
        "off",
        GraphEdgeCondition::Route("alt".to_string()),
    ));
    state.ensembles.push(EnsembleLiveInfo {
        ensemble_id: "ens1".to_string(),
        name: "Panel".to_string(),
        join_node_id: "join1".to_string(),
        kind: EnsembleKind::Parallel,
        crew_name: None,
        members: vec![EnsembleMemberLiveInfo {
            node_id: "n2".to_string(),
            label: "claude/sonnet".to_string(),
            status: Some(GraphRunStatus::Running),
        }],
        straggler_timeout_minutes: None,
        quorum_grace_minutes: None,
    });
    let info = NodeRunInfo {
        status: Some(GraphRunStatus::Waiting),
        waiting_for: vec![MutexWaitDetail {
            resource: "cpu".to_string(),
            holder_graph: Some("other".to_string()),
            holder_node: Some("build".to_string()),
            since: None,
        }],
        ..NodeRunInfo::default()
    };

    let (text, _) =
        render_to_text_and_buf(&state, 160, 46, false, Some("n2"), &info, &Theme::classic());
    assert!(text.contains("╭─ Panel "), "{text}");
    assert!(text.contains("claude/sonnet"), "{text}");
    assert!(text.contains("waiting   cpu"), "{text}");
    assert!(text.contains("if alt    FallbackNode"), "{text}");
    assert!(text.contains("Not taken"), "{text}");
}

#[test]
fn narrow_rail_shows_inline_return_duration_and_detail_lines() {
    let now = Utc::now();
    let mut state = base_state(GraphStatus::Running);
    state.current_node_id = Some("n3".to_string());
    state.current_node_status = Some(GraphRunStatus::Running);
    state.node_summaries.insert(
        "n3".to_string(),
        NodeRunSummary {
            status: Some(GraphRunStatus::Fail),
            rounds: 1,
            duration_secs: 75,
            started_at: Some(now - Duration::seconds(75)),
            executed_model: None,
            last_seq: 1,
        },
    );
    let info = NodeRunInfo {
        status: Some(GraphRunStatus::Fail),
        iteration: Some(1),
        ..NodeRunInfo::default()
    };
    let (text, _) =
        render_to_text_and_buf(&state, 60, 26, false, Some("n3"), &info, &Theme::classic());
    assert!(text.contains("│ "), "{text}");
    assert!(text.contains("fail ↩ Implementer"), "{text}");
    assert!(text.contains("1m15s"), "{text}");
    assert!(text.contains("check · fail"), "{text}");
}

pub(super) fn state_for_matrix(
    status: GraphStatus,
) -> (GraphLiveState, Option<&'static str>, NodeRunInfo) {
    let now = Utc::now();
    let mut state = base_state(status);
    for i in 1..=6 {
        state.node_runs.push(NodeRunRecord {
            node_id: "n2".to_string(),
            status: if status == GraphStatus::Failed && i == 6 {
                GraphRunStatus::Fail
            } else {
                GraphRunStatus::Pass
            },
            iteration: i,
            started_at: now - Duration::seconds(60 * (7 - i)),
            completed_at: Some(now - Duration::seconds(60 * (7 - i) - 10)),
            duration_secs: 10,
            executed_model: None,
            chosen_route: None,
            error_line: Some(format!("log-r{i}")),
        });
    }
    let mut info = NodeRunInfo::default();
    let hl = match status {
        GraphStatus::Draft => {
            state.node_runs.clear();
            None
        }
        GraphStatus::Failed => {
            state.current_node_id = Some("n2".to_string());
            state.current_node_status = Some(GraphRunStatus::Fail);
            info.status = Some(GraphRunStatus::Fail);
            info.iteration = Some(6);
            Some("n2")
        }
        GraphStatus::AwaitingApproval => {
            state
                .effective_nodes
                .push(make_node("gate", "Gate", GraphNodeKind::Approval, 4));
            state
                .effective_edges
                .push(make_edge("eg", "n3", "gate", GraphEdgeCondition::Pass));
            state.current_node_id = Some("gate".to_string());
            state.current_node_status = Some(GraphRunStatus::Waiting);
            state.pending_approval = Some(PendingApproval {
                run_id: "ra".to_string(),
                node_id: "gate".to_string(),
                node_name: "Gate".to_string(),
                spec_id: "s1".to_string(),
                prompt: "Approve?".to_string(),
                artifacts: Vec::new(),
                requested_at: now - Duration::seconds(30),
            });
            Some("gate")
        }
        GraphStatus::Pausing => {
            state.pause_waiting_for = vec!["Implementer".to_string()];
            None
        }
        GraphStatus::Paused | GraphStatus::Running | GraphStatus::Completed => {
            state.current_node_id = Some("n2".to_string());
            state.current_node_status = Some(GraphRunStatus::Running);
            Some("n2")
        }
    };
    (state, hl, info)
}

#[test]
fn size_matrix_renders_all_states_and_layout_thresholds() {
    let theme = Theme::classic();
    let states = [
        GraphStatus::Running,
        GraphStatus::Failed,
        GraphStatus::AwaitingApproval,
        GraphStatus::Paused,
        GraphStatus::Pausing,
        GraphStatus::Draft,
    ];
    for status in states {
        let (state, hl, info) = state_for_matrix(status);
        for width in [40u16, 60, 79, 80, 99, 100, 105, 119, 120, 160] {
            for height in [20u16, 26, 46] {
                let (text, _) =
                    render_to_text_and_buf(&state, width, height, true, hl, &info, &theme);
                assert!(
                    !text.trim().is_empty(),
                    "empty render for {status:?} at {width}x{height}"
                );
                let has_rail = text
                    .lines()
                    .any(|l| l.starts_with("│ ") || l.starts_with("┃ ") || l.starts_with("● "));
                if width < 64 {
                    assert!(
                        has_rail,
                        "expected rail at {width}x{height} ({status:?}):\n{text}"
                    );
                } else if width >= 100 {
                    assert!(
                        text.contains("╭─ "),
                        "expected right card at {width}x{height} ({status:?}):\n{text}"
                    );
                    assert!(
                        !has_rail,
                        "unexpected rail at {width}x{height} ({status:?}):\n{text}"
                    );
                } else {
                    assert!(
                        !text.contains("╭─ "),
                        "no right card at {width}x{height} ({status:?}):\n{text}"
                    );
                    assert!(
                        !has_rail,
                        "unexpected rail at {width}x{height} ({status:?}):\n{text}"
                    );
                }
                if status == GraphStatus::Running && width >= 105 {
                    let lines: Vec<&str> = text.lines().collect();
                    let after_rec = lines
                        .iter()
                        .position(|l| l.starts_with("on error →"))
                        .map(|idx| &lines[idx + 1..])
                        .unwrap_or(&[]);
                    let count = (1..=6)
                        .filter(|i| {
                            let tag = format!("log-r{i}");
                            after_rec.iter().any(|line| line.contains(&tag))
                        })
                        .count();
                    let expected = match height {
                        20 => 0,
                        26 => 3,
                        _ => 5,
                    };
                    assert_eq!(count, expected, "log rows at {width}x{height}:\n{text}");
                }
            }
        }
    }
}

#[test]
fn narrow_rail_indents_parallel_fork_branches() {
    let mut state = base_state(GraphStatus::Running);
    state.effective_nodes = vec![
        make_node("plan", "Plan", GraphNodeKind::Agent, 0),
        make_node("lint", "Lint", GraphNodeKind::Check, 1),
        make_node("tests", "Tests", GraphNodeKind::Check, 2),
        make_node("join", "Join", GraphNodeKind::Join, 3),
    ];
    state.effective_edges = vec![
        make_edge("f1", "plan", "lint", GraphEdgeCondition::Pass),
        make_edge("f2", "plan", "tests", GraphEdgeCondition::Pass),
        make_edge("f3", "lint", "join", GraphEdgeCondition::Pass),
        make_edge("f4", "tests", "join", GraphEdgeCondition::Pass),
    ];
    let (text, _) = render_to_text_and_buf(
        &state,
        60,
        26,
        true,
        None,
        &NodeRunInfo::default(),
        &Theme::classic(),
    );
    let col_of = |label: &str| {
        text.lines()
            .find_map(|line| line.find(label))
            .unwrap_or_else(|| panic!("missing {label} in:\n{text}"))
    };
    let plan_col = col_of("Plan");
    let lint_col = col_of("Lint");
    let tests_col = col_of("Tests");
    let join_col = col_of("Join");
    assert!(
        lint_col > plan_col && tests_col > plan_col,
        "fork branches should indent past split ({plan_col}): lint={lint_col}, tests={tests_col}\n{text}"
    );
    assert_eq!(join_col, plan_col, "merge should align with split:\n{text}");
}
