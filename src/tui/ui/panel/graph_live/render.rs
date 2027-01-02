//! The pure renderer behind `draw_graph_live_view`: pinned header with
//! counts and follow/inspect badge, spec marker strip, main-path graph body,
//! clipped return arc, edge node counters, and detail footer.

#[cfg(test)]
use chrono::Utc;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

use super::chrome::{footer_lines, header_lines, spec_counts_label, status_icon_and_label};
use super::draw::{
    draw_graph_body, legend_line, overlay_return_arc, truncate_str_width, BoxRect, DrawOptions,
};
pub(super) use super::spec_strip::spec_strip_layout;
#[cfg(test)]
pub(super) use super::spec_strip::SPEC_CHIP_WIDTH;
use super::{LiveViewContext, LiveViewRenderResult};
use crate::tui::app::graph_live_state::GraphLiveState;
use crate::tui::ui::sidebar::draw_scroll_indicators;
use crate::tui::ui::theme::Theme;

/// Compact single-row header for the narrow pane: name, state, progress,
/// and the `following`/`inspecting` badge pinned on the right when it fits.
fn narrow_header_line(
    state: &GraphLiveState,
    blocked: bool,
    follow: bool,
    area_width: u16,
    theme: &Theme,
    time_format: &str,
) -> Line<'static> {
    let (icon, label, color) = status_icon_and_label(state, blocked, theme, time_format);
    let badge = if area_width < 50 {
        if follow {
            "following"
        } else {
            "inspecting"
        }
    } else if follow {
        " following "
    } else {
        " inspecting "
    };
    let counts = spec_counts_label(state);
    let left_full = if area_width < 50 {
        format!("{icon} {} {label} {counts}", state.graph_name)
    } else {
        format!("{icon} {}  {label}  {counts}", state.graph_name)
    };
    let width = area_width as usize;
    let badge_w = badge.chars().count();
    let badge_style = if follow {
        Style::default()
            .fg(theme.accent_fg)
            .bg(theme.header_color)
            .add_modifier(ratatui::style::Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme.accent_fg)
            .bg(theme.text_primary)
            .add_modifier(ratatui::style::Modifier::BOLD)
    };
    if width > badge_w + 4 {
        let left = truncate_str_width(&left_full, width - badge_w - 1);
        let left_w = unicode_width::UnicodeWidthStr::width(left.as_str());
        let gap = width.saturating_sub(left_w + badge_w);
        Line::from(vec![
            Span::styled(left, Style::default().fg(color)),
            Span::raw(" ".repeat(gap)),
            Span::styled(badge, badge_style),
        ])
    } else {
        Line::from(Span::styled(
            truncate_str_width(&left_full, width),
            Style::default().fg(color),
        ))
    }
}

/// The pinned top block: header row, marker strip and graph heading, plus
/// the areas the body layout derives from.
struct TopBlock {
    body_h: u16,
    body_area: Rect,
    chip_row: u16,
    strip_click_map: Vec<(String, u16, u16, u16)>,
    strip_capacity: usize,
}

/// Draw the pinned header/strip/heading block and split off the body area.
fn render_top_block(frame: &mut Frame, area: Rect, ctx: &LiveViewContext) -> TopBlock {
    let state = ctx.state;
    let mut top_lines = if ctx.narrow {
        vec![narrow_header_line(
            state,
            ctx.blocked,
            ctx.follow,
            area.width,
            ctx.theme,
            ctx.time_format,
        )]
    } else {
        let mut header = header_lines(
            state,
            ctx.blocked,
            ctx.follow,
            area.width,
            ctx.theme,
            ctx.time_format,
        );
        header.push(Line::from(""));
        header
    };

    let chip_row = area.y + top_lines.len() as u16;
    let strip = spec_strip_layout(
        state,
        ctx.selected_spec_id,
        ctx.spec_scroll,
        area.width,
        area.height,
        ctx.theme,
        ctx.narrow,
    );
    let super::spec_strip::SpecStripLayout {
        lines,
        click_map,
        capacity,
        ..
    } = strip;
    top_lines.extend(lines);
    top_lines.push(graph_heading_line(state, area.width, ctx.theme));

    let top_para = Paragraph::new(top_lines)
        .wrap(Wrap { trim: false })
        .style(Style::default().bg(ctx.theme.info_bg));
    let top_h = (top_para.line_count(area.width) as u16).min(area.height);
    let body_h = area.height.saturating_sub(top_h);
    let top_area = Rect::new(area.x, area.y, area.width, top_h);
    let body_area = Rect::new(area.x, area.y + top_h, area.width, body_h);
    if top_h > 0 {
        frame.render_widget(top_para, top_area);
    }
    TopBlock {
        body_h,
        body_area,
        chip_row,
        strip_click_map: click_map,
        strip_capacity: capacity,
    }
}

fn build_body_lines(
    state: &GraphLiveState,
    ctx: &LiveViewContext,
    area_width: u16,
) -> (Vec<Line<'static>>, Option<super::draw::GraphDrawResult>) {
    let mut body_lines = Vec::new();
    let draw = if state.effective_nodes.is_empty() {
        body_lines.push(Line::from(Span::styled(
            "  (no nodes yet)",
            Style::default().fg(ctx.theme.dim_text),
        )));
        None
    } else {
        let opts = DrawOptions {
            highlighted_node_id: ctx.highlighted_node_id,
            follow: ctx.follow,
            running_node_id: ctx.running_node_id,
            hovered_key: ctx.hovered_key,
            anim_tick: ctx.anim_tick,
            now: ctx.now,
            area_width,
            theme: ctx.theme,
        };
        let result = draw_graph_body(state, &opts);
        body_lines.extend(result.lines.iter().cloned());
        Some(result)
    };
    body_lines.push(Line::from(""));
    body_lines.extend(footer_lines(
        state,
        ctx.highlighted_node_id,
        ctx.node_info,
        ctx.follow,
        ctx.now,
        ctx.theme,
    ));
    (body_lines, draw)
}

pub(super) fn render_graph_live_view(
    frame: &mut Frame,
    area: Rect,
    ctx: &LiveViewContext,
) -> LiveViewRenderResult {
    let top = render_top_block(frame, area, ctx);
    let (body_h, body_area) = (top.body_h, top.body_area);
    let (mut body_lines, draw) = build_body_lines(ctx.state, ctx, area.width);
    let (graph_offset, graph_span, anim_drawn, box_rects) =
        draw.as_ref().map_or((None, None, false, Vec::new()), |d| {
            (
                d.highlighted_offset,
                d.highlighted_span,
                d.anim_drawn,
                d.box_rects.clone(),
            )
        });

    let body_line_count = body_lines.len() as u16;
    let max_scroll = body_line_count.saturating_sub(body_h);
    let (scroll, next_follow_anchor) = live_view_scroll(
        ctx,
        graph_offset,
        0,
        ctx.scroll.min(max_scroll),
        body_h,
        max_scroll,
        graph_span,
    );
    let clamped_scroll = scroll.min(max_scroll);
    let vis_start = clamped_scroll as usize;
    let vis_end = clamped_scroll.saturating_add(body_h) as usize;

    let (above_nodes, below_nodes) = draw.as_ref().map_or((0, 0), |d| {
        overlay_return_arc(&mut body_lines, d, vis_start, vis_end, ctx.theme);
        let above = d
            .node_line_indices
            .iter()
            .filter(|&&y| y < vis_start)
            .count();
        let below = d
            .node_line_indices
            .iter()
            .filter(|&&y| y >= vis_end)
            .count();
        (above, below)
    });

    if body_h > 0 {
        let body_para = Paragraph::new(body_lines)
            .scroll((clamped_scroll, 0))
            .style(Style::default().bg(ctx.theme.info_bg));
        frame.render_widget(body_para, body_area);
        let has_up = clamped_scroll > 0;
        let has_down = body_line_count > body_h && clamped_scroll < max_scroll;
        if has_up || has_down {
            draw_edge_counts(
                frame,
                body_area,
                above_nodes,
                below_nodes,
                has_up,
                has_down,
                ctx.theme,
            );
        }
    }

    let click_map = top
        .strip_click_map
        .into_iter()
        .map(|(spec_id, row_offset, col_start, col_end)| {
            (
                spec_id,
                top.chip_row + row_offset,
                area.x + col_start,
                area.x + col_end,
            )
        })
        .collect();
    let box_rects = box_rects
        .iter()
        .filter_map(|rect| {
            screen_box_rect(rect, body_area, 0, clamped_scroll, 0)
                .map(|screen| (rect.0.clone(), screen))
        })
        .collect();
    LiveViewRenderResult {
        click_map,
        capacity: top.strip_capacity,
        total_lines: body_area.y.saturating_sub(area.y) + body_line_count,
        clamped_scroll,
        follow_anchor: next_follow_anchor,
        anim_drawn,
        scroll_x: 0,
        max_scroll_x: 0,
        box_rects,
    }
}

/// Draw `▲N` / `▼N` hidden-node counters at the top/bottom right edges of
/// `area`, falling back to `draw_scroll_indicators` when scrolled with no
/// hidden node rows.
fn draw_edge_counts(
    frame: &mut Frame,
    area: Rect,
    above: usize,
    below: usize,
    has_up: bool,
    has_down: bool,
    theme: &Theme,
) {
    if (above == 0 && has_up) || (below == 0 && has_down) {
        draw_scroll_indicators(
            frame,
            area,
            has_up && above == 0,
            has_down && below == 0,
            theme,
        );
    }
    let style = Style::default().fg(theme.dim_text).bg(theme.info_bg);
    if above > 0 {
        let label = format!("▲{above}");
        let w = (label.chars().count() as u16).min(area.width);
        let x = area.x + area.width.saturating_sub(w + 1);
        frame.render_widget(
            Paragraph::new(label).style(style),
            Rect::new(x, area.y, w, 1),
        );
    }
    if below > 0 {
        let label = format!("▼{below}");
        let w = (label.chars().count() as u16).min(area.width);
        let x = area.x + area.width.saturating_sub(w + 1);
        let y = (area.y + area.height).saturating_sub(1);
        frame.render_widget(Paragraph::new(label).style(style), Rect::new(x, y, w, 1));
    }
}

/// Where one node row lands on screen: its line `y` sits `graph_start_line`
/// rows into the body, scrolled up by `scroll` and right by `scroll_x`,
/// clipped to the body rect. `None` when scrolled out of view.
pub(super) fn screen_box_rect(
    (_, x, y, width, height): &BoxRect,
    body: Rect,
    graph_start_line: u16,
    scroll: u16,
    scroll_x: u16,
) -> Option<Rect> {
    let top = i32::from(body.y) + i32::from(graph_start_line) + *y as i32 - i32::from(scroll);
    let bottom = (top + *height as i32).min(i32::from(body.bottom()));
    let top = top.max(i32::from(body.y));
    let left = i32::from(body.x) + *x as i32 - i32::from(scroll_x);
    let right = (left + *width as i32).min(i32::from(body.right()));
    let left = left.max(i32::from(body.x));
    if bottom <= top || right <= left {
        return None;
    }
    Some(Rect::new(
        left as u16,
        top as u16,
        (right - left) as u16,
        (bottom - top) as u16,
    ))
}

/// Build the pinned `Graph` heading line, appending the node-kind legend
/// when the graph has nodes and the whole legend fits on the row.
fn graph_heading_line(state: &GraphLiveState, area_width: u16, theme: &Theme) -> Line<'static> {
    let legend = legend_line(theme);
    let heading = "Graph  ";
    if !state.effective_nodes.is_empty() && heading.len() + legend.width() <= area_width as usize {
        let mut spans = vec![Span::styled(heading, Style::default().fg(theme.dim_text))];
        spans.extend(legend.spans);
        Line::from(spans)
    } else {
        Line::from(Span::styled("Graph", Style::default().fg(theme.dim_text)))
    }
}

/// CT8: who owns the scroll.
///
/// Auto-follow: re-centre on the highlighted node ONLY on the frame where its
/// identity changed since `ctx.follow_anchor`.
/// Manual navigation (`inspecting`): keep the selected node visible.
fn live_view_scroll(
    ctx: &LiveViewContext,
    graph_offset: Option<u16>,
    graph_start_line: u16,
    clamped_from_input: u16,
    area_height: u16,
    max_scroll: u16,
    graph_span: Option<u16>,
) -> (u16, Option<String>) {
    let span = graph_span.unwrap_or(1);
    if ctx.follow {
        let node_changed = ctx.highlighted_node_id != ctx.follow_anchor;
        let scroll = if node_changed {
            match graph_offset {
                Some(offset) => centre_on(graph_start_line + offset, span, area_height, max_scroll),
                None => clamped_from_input,
            }
        } else {
            clamped_from_input
        };
        return (scroll, ctx.highlighted_node_id.map(str::to_string));
    }
    (
        match graph_offset {
            Some(offset) => ensure_visible(
                graph_start_line + offset,
                span,
                clamped_from_input,
                area_height,
            ),
            None => clamped_from_input,
        },
        ctx.follow_anchor.map(str::to_string),
    )
}

/// Place a highlighted block of `span` lines starting at `start` in the
/// middle of a panel of `height` lines, clamped to `max_scroll`.
fn centre_on(start: u16, span: u16, height: u16, max_scroll: u16) -> u16 {
    if height == 0 {
        return start.min(max_scroll);
    }
    let scroll = if span <= height {
        start.saturating_add(span / 2).saturating_sub(height / 2)
    } else {
        start.saturating_sub(1)
    };
    scroll.min(max_scroll)
}

fn ensure_visible(start: u16, span: u16, scroll: u16, height: u16) -> u16 {
    let end = start.saturating_add(span);
    let view_end = scroll.saturating_add(height);
    if height == 0 {
        return scroll;
    }
    if start < scroll {
        start
    } else if end > view_end {
        end.saturating_sub(height)
    } else {
        scroll
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::mutex_store::MutexWaitDetail;
    use crate::domain::graphs::{
        GraphEdge, GraphEdgeCondition, GraphNode, GraphNodeKind, GraphStatus,
    };
    use crate::tui::app::graph_live_state::NodeRunInfo;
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
        LiveViewContext {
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
        assert_eq!(&rows0[..6], &rows_scrolled[..6]);
        assert!(rows_scrolled[4].contains("pinned-spec"));
        assert!(rows_scrolled[5].contains("Graph"));
        assert!(rows_scrolled[5].contains("▌ agent"));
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
}
