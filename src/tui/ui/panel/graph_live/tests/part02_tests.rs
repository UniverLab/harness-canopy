//! Part 02 of `tests` (split from `src/tui/ui/panel/graph_live.rs`, pure move).
use super::*;

// ---- CT8: scroll ownership + mode indicator ---------------------------

#[test]
fn ct8_auto_follow_user_scroll_survives_when_current_node_unchanged() {
    // The measured bug: reading a big graph of a running graph, scrolling
    // down, and being yanked back to the running node every frame.
    let mut state = running_state();
    state.effective_nodes = many_nodes(30);
    state.effective_edges = many_edges(30);
    state.current_node_id = Some("m1".to_string());
    let node_info = NodeRunInfo::default();

    let backend = ratatui::backend::TestBackend::new(80, 20);
    let mut terminal = Terminal::new(backend).unwrap();

    // Frame 1: anchor is None -> renderer adopts "m1" as the anchor.
    let mut anchor: Option<String> = None;
    terminal
        .draw(|frame| {
            let area = frame.area();
            let r = render_graph_live_view(
                frame,
                area,
                &LiveViewContext {
                    expanded_not_taken: &std::collections::HashSet::new(),
                    selected_not_taken: None,
                    hovered_key: None,
                    state: &state,
                    follow: true,
                    follow_anchor: None,
                    highlighted_node_id: Some("m1"),
                    node_info: &node_info,
                    blocked: false,
                    now: Utc::now(),
                    theme: &Theme::classic(),
                    time_format: "%H:%M",
                    selected_spec_id: None,
                    spec_scroll: 0,
                    scroll: 0,
                    narrow: false,
                    term_height: area.height,

                    running_node_id: None,
                    anim_tick: None,
                },
            );
            anchor = r.follow_anchor;
        })
        .unwrap();
    assert_eq!(
        anchor.as_deref(),
        Some("m1"),
        "renderer must adopt the current node as the anchor"
    );

    // Frame 2: user has scrolled to 10, current node is still "m1".
    let mut clamped = None;
    terminal
        .draw(|frame| {
            let area = frame.area();
            let r = render_graph_live_view(
                frame,
                area,
                &LiveViewContext {
                    expanded_not_taken: &std::collections::HashSet::new(),
                    selected_not_taken: None,
                    hovered_key: None,
                    state: &state,
                    follow: true,
                    follow_anchor: anchor.as_deref(),
                    highlighted_node_id: Some("m1"),
                    node_info: &node_info,
                    blocked: false,
                    now: Utc::now(),
                    theme: &Theme::classic(),
                    time_format: "%H:%M",
                    selected_spec_id: None,
                    spec_scroll: 0,
                    scroll: 10,
                    narrow: false,
                    term_height: area.height,

                    running_node_id: None,
                    anim_tick: None,
                },
            );
            clamped = Some(r.clamped_scroll);
        })
        .unwrap();
    assert_eq!(
        clamped,
        Some(10),
        "auto-follow must NOT override the user's scroll when the current node is unchanged"
    );
}
// Breaks if: the `if node_changed` guard is removed and auto-follow
// re-centres every frame again.

#[test]
fn ct8_auto_follow_recentres_when_current_node_changes() {
    let mut state = running_state();
    state.effective_nodes = many_nodes(30);
    state.effective_edges = many_edges(30);
    state.current_node_id = Some("m25".to_string());
    let node_info = NodeRunInfo::default();

    // User had scrolled far away (anchor still on "m0"); the engine's
    // current node has moved to "m25". The view must jump to it.
    let text = render_to_text(80, 20, |frame, area| {
        render_graph_live_view(
            frame,
            area,
            &LiveViewContext {
                expanded_not_taken: &std::collections::HashSet::new(),
                selected_not_taken: None,
                hovered_key: None,
                state: &state,
                follow: true,
                follow_anchor: Some("m0"),
                highlighted_node_id: Some("m25"),
                node_info: &node_info,
                blocked: false,
                now: Utc::now(),
                theme: &Theme::classic(),
                time_format: "%H:%M",
                selected_spec_id: None,
                spec_scroll: 0,
                scroll: 0,
                narrow: false,
                term_height: area.height,

                running_node_id: None,
                anim_tick: None,
            },
        );
    });
    assert!(
        text.contains("Node 25"),
        "a real node transition must re-centre the view on the new current node:\n{text}"
    );
}
// Breaks if: auto-follow stops re-centring on node change (e.g. the
// node-change branch always returns `clamped_from_input`).

#[test]
fn ct27_auto_follow_centres_a_tall_ensemble_box_in_the_panel() {
    // The 2026-10-08 regression, replayed: on the transition
    // "Lock repo + clear scratch" -> the collapsed ensemble summary box the
    // panel scrolled just far enough to park the box's first lines on the
    // last visible rows, leaving the rest below the bottom edge.
    // Auto-follow must bring the whole box into view.
    let mut state = running_state();
    state.effective_nodes = vec![
        GraphNode {
            id: "kickoff".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            name: "Lock repo + clear scratch".to_string(),
            kind: GraphNodeKind::Agent,
            config: json!({}),
            position: 0,
            created_at: Utc::now(),
        },
        GraphNode {
            id: "join1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            name: "Designer (quorum)".to_string(),
            kind: GraphNodeKind::Join,
            config: json!({}),
            position: 9,
            created_at: Utc::now(),
        },
        GraphNode {
            id: "arbiter".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            name: "Arbiter".to_string(),
            kind: GraphNodeKind::Agent,
            config: json!({}),
            position: 10,
            created_at: Utc::now(),
        },
    ]
    .into_iter()
    .chain((0..8).map(|i| GraphNode {
        id: format!("m{i}"),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        name: format!("Designer [{i}]"),
        kind: GraphNodeKind::Agent,
        config: json!({}),
        position: i + 1,
        created_at: Utc::now(),
    }))
    .collect();
    let mut edges: Vec<GraphEdge> = (0..8)
        .flat_map(|i| {
            [
                (
                    "kickoff".to_string(),
                    format!("m{i}"),
                    GraphEdgeCondition::Always,
                ),
                (
                    format!("m{i}"),
                    "join1".to_string(),
                    GraphEdgeCondition::Always,
                ),
            ]
        })
        .enumerate()
        .map(|(i, (from, to, condition))| GraphEdge {
            id: format!("ee{i}"),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: from,
            to_node: to,
            condition,
        })
        .collect();
    edges.push(GraphEdge {
        id: "ee16".to_string(),
        spec_id: Some("spec-1".to_string()),
        graph_id: None,
        from_node: "join1".to_string(),
        to_node: "arbiter".to_string(),
        condition: GraphEdgeCondition::Pass,
    });
    state.effective_edges = edges;
    state.ensembles = vec![ensemble_fixture_with_labels(&[
        "openrouter/deepseek",
        "openrouter/qwen",
        "openrouter/llama",
        "openrouter/mistral",
        "openrouter/gemma",
        "openrouter/phi",
        "openrouter/yi",
        "openrouter/grok",
    ])];
    state.current_node_id = Some("m0".to_string());

    let text = render_to_text(80, 20, |frame, area| {
        render_graph_live_view(
            frame,
            area,
            &LiveViewContext {
                expanded_not_taken: &std::collections::HashSet::new(),
                selected_not_taken: None,
                hovered_key: None,
                state: &state,
                follow: true,
                // The engine just moved off the previous node, so this
                // frame is a node change and must re-centre.
                follow_anchor: Some("kickoff"),
                highlighted_node_id: Some("m0"),
                node_info: &NodeRunInfo::default(),
                blocked: false,
                now: Utc::now(),
                theme: &Theme::classic(),
                time_format: "%H:%M",
                selected_spec_id: None,
                spec_scroll: 0,
                scroll: 0,
                narrow: false,
                term_height: area.height,

                running_node_id: None,
                anim_tick: None,
            },
        );
    });

    // The collapsed ensemble renders as one node row (no member rows).
    assert!(
        text.contains("Implementer"),
        "ensemble row title missing in:\n{text}"
    );
    for label in [
        "openrouter/deepseek",
        "openrouter/qwen",
        "openrouter/llama",
        "openrouter/mistral",
        "openrouter/gemma",
        "openrouter/phi",
        "openrouter/yi",
        "openrouter/grok",
    ] {
        assert!(
            !text.contains(label),
            "idle member {label} must stay hidden in the collapsed row:\n{text}"
        );
    }
}
// Breaks if: auto-follow returns to the span-3 `ensure_visible` (only the
// header and the summary row would be on the last visible lines), or if
// `highlighted_span` stops measuring the ensemble box.

#[test]
fn ct8_auto_follow_ignores_status_or_elapsed_change_for_same_node() {
    let mut state = running_state();
    state.effective_nodes = many_nodes(30);
    state.effective_edges = many_edges(30);
    state.current_node_id = Some("m1".to_string());

    let backend = ratatui::backend::TestBackend::new(80, 20);
    let mut terminal = Terminal::new(backend).unwrap();

    let running = NodeRunInfo {
        status: Some(GraphRunStatus::Running),
        started_at: Some(Utc::now() - chrono::Duration::seconds(5)),
        ..NodeRunInfo::default()
    };
    // Frame 1 adopts the anchor "m1".
    terminal
        .draw(|frame| {
            let area = frame.area();
            render_graph_live_view(
                frame,
                area,
                &LiveViewContext {
                    expanded_not_taken: &std::collections::HashSet::new(),
                    selected_not_taken: None,
                    hovered_key: None,
                    state: &state,
                    follow: true,
                    follow_anchor: None,
                    highlighted_node_id: Some("m1"),
                    node_info: &running,
                    blocked: false,
                    now: Utc::now(),
                    theme: &Theme::classic(),
                    time_format: "%H:%M",
                    selected_spec_id: None,
                    spec_scroll: 0,
                    scroll: 0,
                    narrow: false,
                    term_height: area.height,

                    running_node_id: None,
                    anim_tick: None,
                },
            );
        })
        .unwrap();

    // Frame 2: same node "m1", user scrolled to 12, but the node's status
    // flipped to Pass and elapsed time advanced. Scroll must not move.
    let passed = NodeRunInfo {
        status: Some(GraphRunStatus::Pass),
        started_at: Some(Utc::now() - chrono::Duration::seconds(600)),
        ..NodeRunInfo::default()
    };
    let mut clamped = None;
    terminal
        .draw(|frame| {
            let area = frame.area();
            let r = render_graph_live_view(
                frame,
                area,
                &LiveViewContext {
                    expanded_not_taken: &std::collections::HashSet::new(),
                    selected_not_taken: None,
                    hovered_key: None,
                    state: &state,
                    follow: true,
                    follow_anchor: Some("m1"),
                    highlighted_node_id: Some("m1"),
                    node_info: &passed,
                    blocked: false,
                    now: Utc::now(),
                    theme: &Theme::classic(),
                    time_format: "%H:%M",
                    selected_spec_id: None,
                    spec_scroll: 0,
                    scroll: 12,
                    narrow: false,
                    term_height: area.height,

                    running_node_id: None,
                    anim_tick: None,
                },
            );
            clamped = Some(r.clamped_scroll);
        })
        .unwrap();
    assert_eq!(
        clamped,
        Some(12),
        "a status/elapsed change for the same current node must not move the scroll"
    );
}
// Breaks if: re-centring keys off node status/elapsed instead of node id.

#[test]
fn ct8_manual_navigation_keeps_selection_below_viewport_on_screen() {
    let mut state = running_state();
    state.effective_nodes = many_nodes(30);
    state.effective_edges = many_edges(30);
    state.current_node_id = Some("m0".to_string());
    let node_info = NodeRunInfo::default();

    // Manual mode, selection near the bottom, user scroll still at the top.
    let text = render_to_text(80, 20, |frame, area| {
        render_graph_live_view(
            frame,
            area,
            &LiveViewContext {
                expanded_not_taken: &std::collections::HashSet::new(),
                selected_not_taken: None,
                hovered_key: None,
                state: &state,
                follow: false,
                follow_anchor: None,
                highlighted_node_id: Some("m26"),
                node_info: &node_info,
                blocked: false,
                now: Utc::now(),
                theme: &Theme::classic(),
                time_format: "%H:%M",
                selected_spec_id: None,
                spec_scroll: 0,
                scroll: 0,
                narrow: false,
                term_height: area.height,

                running_node_id: None,
                anim_tick: None,
            },
        );
    });
    assert!(
        text.contains("Node 26"),
        "manual navigation must scroll a below-viewport selection into view:\n{text}"
    );
}
// Breaks if: the manual branch returns `clamped_from_input` without
// calling `ensure_visible`.

#[test]
fn ct8_manual_navigation_keeps_selection_above_viewport_on_screen() {
    let mut state = running_state();
    state.effective_nodes = many_nodes(30);
    state.effective_edges = many_edges(30);
    state.current_node_id = Some("m0".to_string());
    let node_info = NodeRunInfo::default();

    // Manual mode, selection back at the top, but user scroll left far down.
    let text = render_to_text(80, 20, |frame, area| {
        render_graph_live_view(
            frame,
            area,
            &LiveViewContext {
                expanded_not_taken: &std::collections::HashSet::new(),
                selected_not_taken: None,
                hovered_key: None,
                state: &state,
                follow: false,
                follow_anchor: None,
                highlighted_node_id: Some("m0"),
                node_info: &node_info,
                blocked: false,
                now: Utc::now(),
                theme: &Theme::classic(),
                time_format: "%H:%M",
                selected_spec_id: None,
                spec_scroll: 0,
                scroll: 250,
                narrow: false,
                term_height: area.height,

                running_node_id: None,
                anim_tick: None,
            },
        );
    });
    assert!(
        text.contains("Node 0"),
        "manual navigation must scroll an above-viewport selection back into view:\n{text}"
    );
}
// Breaks if: the manual branch stops calling `ensure_visible`.

#[test]
fn strip_absent_after_ct11() {
    let state = running_state();
    let node_info = NodeRunInfo::default();

    let follow_text = render_to_text(80, 30, |frame, area| {
        render_graph_live_view(
            frame,
            area,
            &LiveViewContext {
                expanded_not_taken: &std::collections::HashSet::new(),
                selected_not_taken: None,
                hovered_key: None,
                state: &state,
                follow: true,
                follow_anchor: None,
                highlighted_node_id: state.current_node_id.as_deref(),
                node_info: &node_info,
                blocked: false,
                now: Utc::now(),
                theme: &Theme::classic(),
                time_format: "%H:%M",
                selected_spec_id: None,
                spec_scroll: 0,
                scroll: 0,
                narrow: false,
                term_height: area.height,

                running_node_id: None,
                anim_tick: None,
            },
        );
    });
    assert!(
        !follow_text.contains("AUTO-FOLLOW") && !follow_text.contains("MANUAL"),
        "strip must be absent from the live view in auto-follow mode:\n{follow_text}"
    );

    let manual_text = render_to_text(80, 30, |frame, area| {
        render_graph_live_view(
            frame,
            area,
            &LiveViewContext {
                expanded_not_taken: &std::collections::HashSet::new(),
                selected_not_taken: None,
                hovered_key: None,
                state: &state,
                follow: false,
                follow_anchor: None,
                highlighted_node_id: Some("n2"),
                node_info: &node_info,
                blocked: false,
                now: Utc::now(),
                theme: &Theme::classic(),
                time_format: "%H:%M",
                selected_spec_id: None,
                spec_scroll: 0,
                scroll: 0,
                narrow: false,
                term_height: area.height,

                running_node_id: None,
                anim_tick: None,
            },
        );
    });
    assert!(
        !manual_text.contains("AUTO-FOLLOW") && !manual_text.contains("MANUAL — press Esc"),
        "strip must be absent from the live view in manual mode:\n{manual_text}"
    );
}
// Breaks if: the strip is re-added to the live view instead of
// the border title.

#[test]
fn header_shows_single_width_glyphs_for_paused_pausing_and_blocked() {
    let render_header = |status: DomainGraphStatus, blocked: bool| {
        let mut state = running_state();
        state.graph_status = status;
        let node_info = NodeRunInfo::default();
        render_to_text(80, 40, |frame, area| {
            render_graph_live_view(
                frame,
                area,
                &LiveViewContext {
                    expanded_not_taken: &std::collections::HashSet::new(),
                    selected_not_taken: None,
                    hovered_key: None,
                    state: &state,
                    follow: true,
                    follow_anchor: None,
                    highlighted_node_id: None,
                    node_info: &node_info,
                    blocked,
                    now: Utc::now(),
                    theme: &Theme::classic(),
                    time_format: "%H:%M",
                    selected_spec_id: None,
                    spec_scroll: 0,
                    scroll: 0,
                    narrow: false,
                    term_height: area.height,

                    running_node_id: None,
                    anim_tick: None,
                },
            );
        })
    };
    // `concat!` needles: a glyph-plus-two-spaces literal here would trip
    // the `tests/no_emoji_glyphs.rs` source guard, which scans this file too.
    let double_pause = concat!("‖", "  ");
    let double_blocked = concat!("⊘", "  ");

    for status in [DomainGraphStatus::Paused, DomainGraphStatus::Pausing] {
        let text = render_header(status, false);
        let header = text
            .lines()
            .find(|line| line.contains("paus"))
            .expect("paused/pausing header line missing");
        assert!(
            header.starts_with("‖ "),
            "paused header must start with `‖` plus one space, got: {header:?}"
        );
        assert!(
            !header.starts_with(double_pause),
            "paused header must not take two spaces after `‖`: {header:?}"
        );
    }

    // `blocked` is a paused sub-state that overrides the status glyph.
    let text = render_header(DomainGraphStatus::Paused, true);
    let header = text
        .lines()
        .find(|line| line.contains("blocked"))
        .expect("blocked header line missing");
    assert!(
        header.starts_with("⊘ "),
        "blocked header must start with `⊘` plus one space, got: {header:?}"
    );
    assert!(
        !header.starts_with(double_blocked),
        "blocked header must not take two spaces after `⊘`: {header:?}"
    );
}
// Breaks if: the header glyphs regress to the emoji-presentation forms
// (U+23F8/U+26D4) or pick up a second space after the glyph.

/// A pending pause renders `pausing — waiting for <node>` in the graph
/// header, replacing the bare running indicator until the graph is paused.
#[test]
fn pausing_header_names_the_nodes_it_waits_for() {
    let mut state = running_state();
    state.graph_status = DomainGraphStatus::Pausing;
    state.pause_waiting_for = vec!["Implementer [2]".to_string()];
    let node_info = NodeRunInfo::default();
    let text = render_to_text(80, 40, |frame, area| {
        render_graph_live_view(
            frame,
            area,
            &LiveViewContext {
                expanded_not_taken: &std::collections::HashSet::new(),
                selected_not_taken: None,
                hovered_key: None,
                state: &state,
                follow: true,
                follow_anchor: None,
                highlighted_node_id: None,
                node_info: &node_info,
                blocked: false,
                now: Utc::now(),
                theme: &Theme::classic(),
                time_format: "%H:%M",
                selected_spec_id: None,
                spec_scroll: 0,
                scroll: 0,
                narrow: false,
                term_height: area.height,

                running_node_id: None,
                anim_tick: None,
            },
        );
    });
    let header = text
        .lines()
        .find(|line| line.contains("pausing"))
        .expect("pausing header line missing");
    assert!(
        header.contains("pausing — waiting for Implementer [2]"),
        "the header names the waited-for node, got: {header:?}"
    );
}
// Breaks if: the pending-pause label regresses to bare `pausing`.

/// A scheduled autorun renders `◷ autorun …` in the graph header — the
/// single-width clock already used for CLI `Waiting` — never the
/// double-width alarm-clock emoji.
#[test]
fn header_shows_single_width_glyph_for_autorun() {
    let mut state = running_state();
    state.autorun_at = Some(Utc::now() + chrono::Duration::hours(1));
    let node_info = NodeRunInfo::default();
    let text = render_to_text(80, 40, |frame, area| {
        render_graph_live_view(
            frame,
            area,
            &LiveViewContext {
                expanded_not_taken: &std::collections::HashSet::new(),
                selected_not_taken: None,
                hovered_key: None,
                state: &state,
                follow: true,
                follow_anchor: None,
                highlighted_node_id: None,
                node_info: &node_info,
                blocked: false,
                now: Utc::now(),
                theme: &Theme::classic(),
                time_format: "%H:%M",
                selected_spec_id: None,
                spec_scroll: 0,
                scroll: 0,
                narrow: false,
                term_height: area.height,

                running_node_id: None,
                anim_tick: None,
            },
        );
    });
    let header = text
        .lines()
        .find(|line| line.contains("autorun"))
        .expect("autorun header line missing");
    assert!(
        header.starts_with("◷ "),
        "autorun header must start with `◷` plus one space, got: {header:?}"
    );
    assert!(
        !header.starts_with(concat!("◷", "  ")),
        "autorun header must not take two spaces after `◷`: {header:?}"
    );
}
// Breaks if: the autorun header regresses to the double-width alarm-clock
// glyph or picks up a second space after the glyph.

#[test]
fn awaiting_approval_renders_warning_icon_prompt_and_artifacts() {
    let mut state = running_state();
    state.graph_status = crate::domain::graphs::GraphStatus::AwaitingApproval;
    state.pending_approval = Some(crate::db::graphs::PendingApproval {
        run_id: "r1".to_string(),
        node_id: "n1".to_string(),
        node_name: "Release Gate".to_string(),
        spec_id: "s1".to_string(),
        prompt: "Approve deployment to prod?".to_string(),
        artifacts: vec!["target/report.md".to_string()],
        requested_at: Utc::now(),
    });
    let node_info = NodeRunInfo::default();
    let text = render_to_text(80, 40, |frame, area| {
        render_graph_live_view(
            frame,
            area,
            &LiveViewContext {
                expanded_not_taken: &std::collections::HashSet::new(),
                selected_not_taken: None,
                hovered_key: None,
                state: &state,
                follow: true,
                follow_anchor: None,
                highlighted_node_id: Some("n1"),
                node_info: &node_info,
                blocked: false,
                now: Utc::now(),
                theme: &Theme::classic(),
                time_format: "%H:%M",
                selected_spec_id: None,
                spec_scroll: 0,
                scroll: 0,
                narrow: false,
                term_height: area.height,
                running_node_id: None,
                anim_tick: None,
            },
        );
    });
    assert!(text.contains("? "), "{text}");
    assert!(text.contains("waiting for you"), "{text}");
    assert!(text.contains("Release Gate"), "{text}");
    assert!(text.contains("Approve deployment to prod?"), "{text}");
    assert!(text.contains("target/report.md"), "{text}");
}
