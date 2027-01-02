use std::cmp::Reverse;

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};
use ratatui::Frame;

use crate::domain::graphs::{Graph, GraphStatus};
use crate::graph_engine::NodeState;
use crate::tui::app::types::{App, GraphSidebarMeta};
use crate::tui::ui::theme::Theme;
use crate::tui::ui::{borders_for, last_two_segments, truncate_str};

use super::graph_bar::{layout, Segment};
use super::sync::{draw_panel_placeholder, graph_status_color};

pub(super) const CARD_HEIGHT: u16 = 6;

/// Render one 6-row card per active (`Running`, `Pausing`, or
/// `AwaitingApproval`) graph, or the selected graph when none are active,
/// with scroll indicator and click map.
pub(crate) fn draw_graph_cards(frame: &mut Frame, area: Rect, app: &mut App, theme: &Theme) {
    draw_graph_cards_with_blocked(frame, area, app, theme, false);
}

/// Activity includes blocked graphs alongside active ones; the Graph face
/// keeps its existing active-or-selected selection policy.
pub(super) fn draw_activity_graph_cards(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    theme: &Theme,
) {
    draw_graph_cards_with_blocked(frame, area, app, theme, true);
}

fn draw_graph_cards_with_blocked(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    theme: &Theme,
    include_blocked: bool,
) {
    app.last_graph_face_rect = Some(area);
    app.graph_card_click_map.clear();

    let cards = ordered_card_graphs(app, include_blocked);
    // Subagent cards render after the graph cards in the same scrolling:
    // cloned once so the click-map push below can borrow `app`.
    let subs = app.subagent_cards.clone();
    let graphs = cards.len();
    let n = graphs + subs.len();
    if n == 0 {
        app.graph_face_total_lines = 0;
        draw_panel_placeholder(frame, area, "no graphs yet", theme);
        return;
    }

    if include_blocked && area.height < CARD_HEIGHT {
        draw_compact_activity_cards(frame, area, app, theme, &cards, &subs);
        return;
    }

    app.graph_face_total_lines = (CARD_HEIGHT as usize * n) as u16;

    let all_fit = area.height as usize >= CARD_HEIGHT as usize * n;
    let cards_h = if all_fit {
        area.height
    } else {
        area.height.saturating_sub(1)
    };
    let visible = (cards_h / CARD_HEIGHT) as usize;
    let first = (app.graph_face_scroll as usize / CARD_HEIGHT as usize).min(n - 1);
    let end = (first + visible).min(n);

    for (pos, idx) in (first..end).enumerate() {
        let y = area.y + (pos as u16) * CARD_HEIGHT;
        let card_rect = Rect::new(area.x, y, area.width, CARD_HEIGHT);
        if idx < graphs {
            let graph = &cards[idx];
            app.graph_card_click_map
                .push((graph.id.clone(), y, y + CARD_HEIGHT));
            let meta = app
                .graph_sidebar_meta
                .get(&graph.id)
                .cloned()
                .unwrap_or_default();
            draw_one_card(frame, card_rect, graph, &meta, theme);
        } else {
            // Subagent cards stay out of the click map: display-only.
            super::subagent_cards::draw_one_subagent_card(
                frame,
                card_rect,
                &subs[idx - graphs],
                theme,
            );
        }
    }

    if !all_fit && end > first && area.height > 0 {
        let indicator = format!("({}-{} of {})", first + 1, end, n);
        let row = Rect::new(area.x, area.y + area.height - 1, area.width, 1);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_str(&indicator, area.width as usize),
                Style::default().fg(theme.dim_text),
            ))),
            row,
        );
    }
}

fn draw_compact_activity_cards(
    frame: &mut Frame,
    area: Rect,
    app: &mut App,
    theme: &Theme,
    cards: &[Graph],
    subs: &[crate::db::SubagentCardInfo],
) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let total = cards.len() + subs.len();
    app.graph_face_total_lines = total.min(u16::MAX as usize) as u16;
    let overflowing = total > area.height as usize;
    let visible = if overflowing {
        area.height.saturating_sub(1).max(1) as usize
    } else {
        area.height as usize
    };
    let mut drawn = 0usize;
    for graph in cards.iter().take(visible) {
        let y = area.y + drawn as u16;
        app.graph_card_click_map.push((graph.id.clone(), y, y + 1));
        let line = compact_graph_line(app, graph, area.width as usize, theme);
        frame.render_widget(Paragraph::new(line), Rect::new(area.x, y, area.width, 1));
        drawn += 1;
    }
    for sub in subs.iter().take(visible.saturating_sub(drawn)) {
        let y = area.y + drawn as u16;
        let line = Line::from(super::subagent_cards::subagent_title_spans(
            sub,
            area.width as usize,
        ));
        frame.render_widget(Paragraph::new(line), Rect::new(area.x, y, area.width, 1));
        drawn += 1;
    }
    if overflowing {
        let indicator = format!("({} of {})", visible, total);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_str(&indicator, area.width as usize),
                Style::default().fg(theme.dim_text),
            ))),
            Rect::new(area.x, area.y + area.height - 1, area.width, 1),
        );
    }
}

fn compact_graph_line(app: &App, graph: &Graph, width: usize, theme: &Theme) -> Line<'static> {
    let (icon, color) = if app
        .graph_sidebar_meta
        .get(&graph.id)
        .is_some_and(|meta| meta.blocked)
    {
        ("!", theme.warning)
    } else {
        match graph.status {
            GraphStatus::Running => ("▶", graph_status_color(graph.status)),
            GraphStatus::Pausing => ("‖", graph_status_color(graph.status)),
            GraphStatus::AwaitingApproval => ("?", theme.warning),
            _ => ("○", graph_status_color(graph.status)),
        }
    };
    let title_width = width.saturating_sub(2);
    Line::from(vec![
        Span::styled(icon, Style::default().fg(color)),
        Span::raw(" "),
        Span::styled(
            truncate_str(&graph.name, title_width),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
    ])
}

fn ordered_card_graphs(app: &App, include_blocked: bool) -> Vec<Graph> {
    let mut active: Vec<Graph> = app
        .graphs
        .iter()
        .filter(|g| {
            matches!(
                g.status,
                GraphStatus::Running | GraphStatus::Pausing | GraphStatus::AwaitingApproval
            ) || (include_blocked
                && app
                    .graph_sidebar_meta
                    .get(&g.id)
                    .is_some_and(|meta| meta.blocked))
        })
        .cloned()
        .collect();
    if active.is_empty() {
        if let Some(selected) = app
            .selected_graph_id
            .as_deref()
            .and_then(|id| app.graphs.iter().find(|g| g.id == id))
        {
            active.push(selected.clone());
        }
        return active;
    }

    active.sort_by(|a, b| {
        let a_ts = app.graph_sidebar_meta.get(&a.id).map(|m| m.last_activity);
        let b_ts = app.graph_sidebar_meta.get(&b.id).map(|m| m.last_activity);
        Reverse(a_ts)
            .cmp(&Reverse(b_ts))
            .then_with(|| a.name.cmp(&b.name))
    });
    active
}

fn draw_one_card(
    frame: &mut Frame,
    area: Rect,
    graph: &Graph,
    meta: &GraphSidebarMeta,
    theme: &Theme,
) {
    let block = Block::default()
        .borders(borders_for(theme))
        .border_style(Style::default().fg(theme.border_color));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let w = inner.width as usize;
    let (icon, icon_color) = match graph.status {
        GraphStatus::Running => ("▶", graph_status_color(graph.status)),
        GraphStatus::Pausing => ("‖", graph_status_color(graph.status)),
        GraphStatus::AwaitingApproval => ("?", theme.warning),
        _ => ("○", graph_status_color(graph.status)),
    };
    let mut row1_spans = vec![
        Span::styled(icon, Style::default().fg(icon_color)),
        Span::raw(" "),
    ];
    if graph.status == GraphStatus::AwaitingApproval {
        let badge = "awaiting approval";
        let badge_w = badge.chars().count();
        if w > badge_w + 4 {
            row1_spans.push(Span::styled(
                truncate_str(&graph.name, w - badge_w - 3),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ));
            row1_spans.push(Span::raw(" "));
            row1_spans.push(Span::styled(badge, Style::default().fg(theme.warning)));
        } else {
            row1_spans.push(Span::styled(
                truncate_str(&graph.name, w.saturating_sub(2)),
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ));
        }
    } else {
        row1_spans.push(Span::styled(
            truncate_str(&graph.name, w.saturating_sub(2)),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ));
    }
    let row1 = Line::from(row1_spans);

    let path = last_two_segments(&graph.workdir);
    let row2 = Line::from(Span::styled(
        truncate_str(&path, w),
        Style::default().fg(theme.dim_text),
    ));

    let row3 = progress_bar_line(
        &meta.node_states,
        meta.specs_done,
        meta.specs_total,
        meta.parked_items,
        w,
        theme,
    );

    let spec_text = match (
        meta.current_spec_code.is_empty(),
        meta.current_spec_intent.is_empty(),
    ) {
        (true, true) => String::new(),
        (true, false) => meta.current_spec_intent.clone(),
        (false, true) => meta.current_spec_code.clone(),
        (false, false) => format!("{} {}", meta.current_spec_code, meta.current_spec_intent),
    };
    let row4 = Line::from(Span::styled(
        truncate_str(&spec_text, w),
        Style::default().fg(Color::White),
    ));

    frame.render_widget(Paragraph::new(vec![row1, row2, row3, row4]), inner);
}

/// The card's progress row: the `specs_done/specs_total` queue counter, then
/// one segment per expected-path node (see `graph_bar`), coloured by the
/// node's state. No nodes (no expected path) or no columns left for the bar
/// draws the counter alone.
fn progress_bar_line(
    states: &[NodeState],
    specs_done: usize,
    specs_total: usize,
    parked_items: usize,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    let mut counter = format!("{specs_done}/{specs_total} ");
    if parked_items > 0 {
        counter.push_str(&format!("parked {parked_items} "));
    }
    let bar_w = width.saturating_sub(counter.chars().count());
    let mut spans = vec![Span::styled(
        truncate_str(&counter, width),
        Style::default().fg(theme.dim_text),
    )];
    if !states.is_empty() && bar_w > 0 {
        spans.extend(
            layout(states, bar_w)
                .into_iter()
                .map(|segment| segment_span(segment, theme)),
        );
    }
    Line::from(spans)
}

/// One segment as a span: full blocks ending in a left half block `▌`, which
/// leaves an empty half column before the next segment.
fn segment_span(segment: Segment, theme: &Theme) -> Span<'static> {
    let glyphs = format!("{}▌", "█".repeat(segment.cols - 1));
    let color = match segment.state {
        NodeState::Current => theme.header_color,
        NodeState::Approval => theme.warning,
        NodeState::Passed => theme.progress_passed,
        NodeState::Pending => theme.progress_pending,
    };
    Span::styled(glyphs, Style::default().fg(color))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::tui::app::types::{AutomationKind, Focus, SidebarLayer};
    use chrono::{Duration, Utc};
    use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use std::collections::BTreeMap;

    fn test_app() -> App {
        let path = crate::test_support::temp_db_path();
        let db = std::sync::Arc::new(Database::new(&path).expect("create test db"));
        let data_dir = tempfile::tempdir().expect("create data dir");
        let dir_path = data_dir.path().to_path_buf();
        crate::test_support::hold(data_dir);
        App::new(
            db,
            &dir_path,
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app")
    }

    fn make_graph(id: &str, name: &str, workdir: &str, status: GraphStatus) -> Graph {
        Graph {
            id: id.to_string(),
            name: name.to_string(),
            description: None,
            workdir: workdir.to_string(),
            status,
            trigger: None,
            trigger_prompt: None,
            created_at: Utc::now(),
            started_at: None,
            completed_at: None,
            autorun_at: None,
            auto_continue_at: None,
            auto_continue_action: None,
            active_run_queue_id: None,
            hooks: BTreeMap::new(),
            require_spec_type: false,
            spec_review_mode: Default::default(),
            archived: false,
            paused_by_reconciliation: false,
            allow_dirty_start: false,
            approval_mode: crate::domain::graphs::ApprovalMode::Gate,
            infra_node_id: None,
            enabled: true,
            enable_at: None,
            expires_at: None,
        }
    }

    fn render_cards(app: &mut App, width: u16, height: u16) -> String {
        let theme = Theme::classic();
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                draw_graph_cards(frame, area, app, &theme);
            })
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn card_renders_running_and_pausing_icons() {
        let mut app = test_app();
        app.graphs = vec![
            make_graph("g1", "Alpha", "/tmp/proj/alpha", GraphStatus::Running),
            make_graph("g2", "Beta", "/tmp/proj/beta", GraphStatus::Pausing),
        ];
        app.graph_sidebar_meta.insert(
            "g1".into(),
            GraphSidebarMeta {
                last_activity: Utc::now(),
                done: 1,
                total: 2,
                current_spec_code: "C-1".into(),
                current_spec_intent: "build cards".into(),
                ..Default::default()
            },
        );
        app.graph_sidebar_meta.insert(
            "g2".into(),
            GraphSidebarMeta {
                last_activity: Utc::now() - Duration::seconds(10),
                done: 0,
                total: 1,
                current_spec_code: String::new(),
                current_spec_intent: "pause work".into(),
                ..Default::default()
            },
        );

        let text = render_cards(&mut app, 40, 12);
        assert!(text.contains("▶ Alpha"), "missing running icon:\n{text}");
        assert!(text.contains("‖ Beta"), "missing pausing icon:\n{text}");
        assert!(text.contains("C-1 build cards"), "missing spec:\n{text}");
        assert!(text.contains("pause work"), "missing intent:\n{text}");
    }

    #[test]
    fn card_truncates_at_20_40_and_80_columns() {
        let long_name = "VeryLongGraphNameThatExceedsWidth";
        let long_intent = "A".repeat(90);
        for width in [20u16, 40, 80] {
            let mut app = test_app();
            app.graphs = vec![make_graph(
                "g1",
                long_name,
                "/a/b/c/workdir",
                GraphStatus::Running,
            )];
            app.graph_sidebar_meta.insert(
                "g1".into(),
                GraphSidebarMeta {
                    done: 1,
                    total: 2,
                    current_spec_code: "LONG-99".into(),
                    current_spec_intent: long_intent.clone(),
                    ..Default::default()
                },
            );
            let text = render_cards(&mut app, width, 6);
            for line in text.lines() {
                assert_eq!(
                    line.chars().count(),
                    width as usize,
                    "row width mismatch at {width}:\n{text}"
                );
            }
        }
    }

    #[test]
    fn progress_bar_renders_queue_counter_and_segments() {
        let theme = Theme::classic();
        let line_text = |states: &[NodeState], specs_done, specs_total| -> String {
            progress_bar_line(states, specs_done, specs_total, 0, 20, &theme)
                .spans
                .into_iter()
                .map(|s| s.content.into_owned())
                .collect()
        };

        // No expected path: counter alone, no bar glyphs.
        assert_eq!(line_text(&[], 2, 7), "2/7 ");
        // "0/0 " = 4 chars, bar_w = 16 over three segments: 6, 5, 5 columns.
        assert_eq!(
            line_text(
                &[NodeState::Passed, NodeState::Current, NodeState::Pending],
                0,
                0
            ),
            format!("0/0 {}{}{}", "█████▌", "████▌", "████▌")
        );
        // "3/10 " = 5 chars, bar_w = 15 over five segments: 3 columns each.
        let five = [
            NodeState::Passed,
            NodeState::Passed,
            NodeState::Current,
            NodeState::Pending,
            NodeState::Pending,
        ];
        assert_eq!(line_text(&five, 3, 10), format!("3/10 {}", "██▌".repeat(5)));
    }

    #[test]
    fn progress_bar_names_parked_items_only_when_there_are_some() {
        let theme = Theme::default();
        let text = |parked| -> String {
            progress_bar_line(&[], 1, 3, parked, 40, &theme)
                .spans
                .into_iter()
                .map(|span| span.content.into_owned())
                .collect()
        };
        assert_eq!(text(0), "1/3 ");
        assert_eq!(text(2), "1/3 parked 2 ");
    }

    #[test]
    fn progress_bar_colors_each_segment_by_its_state() {
        let theme = Theme::classic();
        let states = [NodeState::Passed, NodeState::Current, NodeState::Pending];
        let line = progress_bar_line(&states, 1, 2, 0, 20, &theme);
        assert_eq!(line.spans.len(), 4, "counter plus one span per segment");
        assert_eq!(line.spans[0].style.fg, Some(theme.dim_text), "counter");
        assert_eq!(line.spans[1].style.fg, Some(theme.progress_passed));
        assert_eq!(line.spans[2].style.fg, Some(theme.header_color));
        assert_eq!(line.spans[3].style.fg, Some(theme.progress_pending));
        for span in &line.spans {
            assert_ne!(span.style.fg, Some(Color::Blue), "no blue override");
            assert_ne!(span.style.fg, Some(Color::Yellow), "no yellow override");
            assert_ne!(span.style.fg, Some(Color::Red), "no red override");
        }

        let waiting = progress_bar_line(
            &[NodeState::Passed, NodeState::Approval],
            1,
            2,
            0,
            20,
            &theme,
        );
        assert_eq!(waiting.spans[2].style.fg, Some(theme.warning), "approval");
    }

    #[test]
    fn cards_ordered_by_last_activity_desc_then_name_asc() {
        let mut app = test_app();
        let now = Utc::now();
        app.graphs = vec![
            make_graph("g-old", "Zeta", "/tmp/z", GraphStatus::Running),
            make_graph("g-tie-b", "Bravo", "/tmp/b", GraphStatus::Running),
            make_graph("g-tie-a", "Alpha", "/tmp/a", GraphStatus::Running),
        ];
        app.graph_sidebar_meta.insert(
            "g-old".into(),
            GraphSidebarMeta {
                last_activity: now - Duration::seconds(60),
                ..Default::default()
            },
        );
        app.graph_sidebar_meta.insert(
            "g-tie-b".into(),
            GraphSidebarMeta {
                last_activity: now,
                ..Default::default()
            },
        );
        app.graph_sidebar_meta.insert(
            "g-tie-a".into(),
            GraphSidebarMeta {
                last_activity: now,
                ..Default::default()
            },
        );

        let text = render_cards(&mut app, 40, 18);
        let alpha = text.find("Alpha").unwrap();
        let bravo = text.find("Bravo").unwrap();
        let zeta = text.find("Zeta").unwrap();
        assert!(alpha < bravo && bravo < zeta, "wrong order:\n{text}");
    }

    #[test]
    fn scroll_indicator_appears_when_more_cards_than_fit() {
        let mut app = test_app();
        let now = Utc::now();
        app.graphs = (0..3)
            .map(|i| {
                make_graph(
                    &format!("g{i}"),
                    &format!("Graph{i}"),
                    "/tmp/p",
                    GraphStatus::Running,
                )
            })
            .collect();
        for i in 0..3 {
            app.graph_sidebar_meta.insert(
                format!("g{i}"),
                GraphSidebarMeta {
                    last_activity: now - Duration::seconds(i as i64),
                    ..Default::default()
                },
            );
        }

        // Height 13: 2 cards fit (12 rows) + 1 indicator row.
        let text = render_cards(&mut app, 40, 13);
        assert!(text.contains("(1-2 of 3)"), "missing indicator:\n{text}");
        assert_eq!(app.graph_face_total_lines, 18);
    }

    #[test]
    fn click_inside_card_selects_graph_and_outside_falls_through() {
        let mut app = test_app();
        app.graphs = vec![make_graph(
            "g1",
            "Alpha",
            "/tmp/alpha",
            GraphStatus::Running,
        )];
        let sync_area = Rect::new(40, 2, 40, 18);
        app.last_sync_area = Some(sync_area);
        let theme = Theme::classic();
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                draw_graph_cards(frame, sync_area, &mut app, &theme);
            })
            .unwrap();

        let click_outside = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 45,
            row: 12,
            modifiers: KeyModifiers::empty(),
        };
        assert!(crate::tui::event::mouse::handle_panel_mouse(
            &mut app,
            &click_outside
        ));
        assert!(app.panel_focused);
        assert_eq!(app.selected_graph_id, None);

        let click_card = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 45,
            row: 4,
            modifiers: KeyModifiers::empty(),
        };
        assert!(crate::tui::event::mouse::handle_panel_mouse(
            &mut app,
            &click_card
        ));
        assert_eq!(app.selected_graph_id.as_deref(), Some("g1"));
        assert_eq!(app.sidebar_layer, SidebarLayer::Automation);
        assert_eq!(app.automation_kind, AutomationKind::Graph);
        assert!(matches!(app.focus, Focus::Preview));
    }

    #[test]
    fn card_renders_awaiting_approval_icon_badge_and_click_map() {
        let mut app = test_app();
        app.graphs = vec![make_graph(
            "g-wait",
            "Approval Gate",
            "/tmp/proj/gate",
            GraphStatus::AwaitingApproval,
        )];
        app.graph_sidebar_meta.insert(
            "g-wait".into(),
            GraphSidebarMeta {
                done: 1,
                total: 2,
                current_spec_code: "FEAT-9".into(),
                current_spec_intent: "ship gate".into(),
                ..Default::default()
            },
        );

        let sync_area = Rect::new(20, 0, 50, 12);
        app.last_sync_area = Some(sync_area);
        let theme = Theme::classic();
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                draw_graph_cards(frame, sync_area, &mut app, &theme);
            })
            .unwrap();

        let buffer = terminal.backend().buffer().clone();
        let mut text = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        assert!(text.contains("? Approval Gate"), "{text}");
        assert!(text.contains("awaiting approval"), "{text}");
        assert_eq!(app.graph_card_click_map.len(), 1);

        let click_card = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 25,
            row: 2,
            modifiers: KeyModifiers::empty(),
        };
        assert!(crate::tui::event::mouse::handle_panel_mouse(
            &mut app,
            &click_card
        ));
        assert_eq!(app.selected_graph_id.as_deref(), Some("g-wait"));
        assert_eq!(app.sidebar_layer, SidebarLayer::Automation);
        assert_eq!(app.automation_kind, AutomationKind::Graph);
    }

    #[test]
    fn icons_keep_status_colors() {
        let theme = Theme::classic();
        // The row-1 status symbol keeps its status color per graph status.
        for (status, icon, expected) in [
            (
                GraphStatus::Running,
                "▶",
                graph_status_color(GraphStatus::Running),
            ),
            (
                GraphStatus::Pausing,
                "‖",
                graph_status_color(GraphStatus::Pausing),
            ),
            (GraphStatus::AwaitingApproval, "?", theme.warning),
        ] {
            let graph = make_graph("g1", "Alpha", "/tmp/proj/alpha", status);
            let meta = GraphSidebarMeta {
                done: 3,
                total: 10,
                ..Default::default()
            };
            let backend = ratatui::backend::TestBackend::new(40, CARD_HEIGHT);
            let mut terminal = ratatui::Terminal::new(backend).unwrap();
            terminal
                .draw(|frame| {
                    draw_one_card(frame, frame.area(), &graph, &meta, &theme);
                })
                .unwrap();
            let buffer = terminal.backend().buffer().clone();
            // Classic theme draws borders, so row 1 starts at inner (1, 1).
            let cell = &buffer[(1, 1)];
            assert_eq!(cell.symbol(), icon, "icon for {status:?}");
            assert_eq!(cell.fg, expected, "icon color for {status:?}");
        }
    }
}
