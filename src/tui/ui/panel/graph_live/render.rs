//! The pure renderer behind `draw_graph_live_view`: header, spec marker
//! strip, graph body, and detail footer. Split out of `graph_live.rs` to
//! keep every production file within the file-size gate.

#[cfg(test)]
use chrono::Utc;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

use super::chrome::{footer_lines, header_lines, status_icon_and_label};
use super::diagram::{diagram_lines, legend_line, DiagramAnim};
use super::lines::graph_lines;
use super::lines::BoxRect;
pub(super) use super::spec_strip::spec_strip_layout;
#[cfg(test)]
pub(super) use super::spec_strip::SPEC_CHIP_WIDTH;
use super::{LiveViewContext, LiveViewRenderResult};
use crate::tui::app::graph_live_state::GraphLiveState;
use crate::tui::ui::sidebar::draw_scroll_indicators;
#[cfg(test)]
use crate::tui::ui::theme::Theme;

/// Compact single-row header for the narrow pane: name, state and progress.
fn narrow_header_line(
    state: &GraphLiveState,
    blocked: bool,
    theme: &crate::tui::ui::theme::Theme,
    time_format: &str,
) -> Line<'static> {
    let (icon, label, color) = status_icon_and_label(state, blocked, theme, time_format);
    Line::from(vec![
        Span::styled(icon, Style::default().fg(color)),
        Span::raw(" "),
        Span::styled(
            state.graph_name.clone(),
            Style::default()
                .fg(theme.header_color)
                .add_modifier(ratatui::style::Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(label, Style::default().fg(color)),
        Span::raw("   "),
        Span::styled(
            format!("{}/{} specs", state.done_count, state.total_count),
            Style::default().fg(theme.dim_text),
        ),
    ])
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
            ctx.theme,
            ctx.time_format,
        )]
    } else {
        let mut header = header_lines(state, ctx.blocked, ctx.theme, ctx.time_format);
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

/// Horizontal window over the wide diagram: only the narrow pane scrolls.
fn resolve_horizontal_scroll(
    ctx: &LiveViewContext,
    body_lines: &[Line<'static>],
    box_rects: &[BoxRect],
    graph_offset: Option<u16>,
    body_w: u16,
) -> (u16, u16) {
    let max_scroll_x = if ctx.narrow && body_w > 0 {
        body_lines
            .iter()
            .map(|line| line.width() as u16)
            .max()
            .unwrap_or(0)
            .saturating_sub(body_w)
    } else {
        0
    };
    let clamped_x_from_input = ctx.scroll_x.min(max_scroll_x);
    let scroll_x = live_view_scroll_x(
        ctx,
        box_rects,
        graph_offset,
        clamped_x_from_input,
        body_w,
        max_scroll_x,
    )
    .min(max_scroll_x);
    (scroll_x, max_scroll_x)
}

pub(super) fn render_graph_live_view(
    frame: &mut Frame,
    area: Rect,
    ctx: &LiveViewContext,
) -> LiveViewRenderResult {
    let state = ctx.state;
    let top = render_top_block(frame, area, ctx);
    let body_h = top.body_h;
    let body_area = top.body_area;

    // Narrow panes lay the diagram out at least 80 columns wide and scroll
    // it horizontally instead of reflowing the boxes.
    let diagram_w = if ctx.narrow {
        area.width.max(80)
    } else {
        area.width
    };
    let mut body_lines = Vec::new();
    let graph_start_line = body_lines.len() as u16;
    let (graph_offset, graph_span, anim_drawn, box_rects) =
        push_graph_lines(&mut body_lines, state, ctx, diagram_w);
    body_lines.push(Line::from(""));
    body_lines.extend(footer_lines(
        state,
        ctx.highlighted_node_id,
        ctx.node_info,
        ctx.follow,
        ctx.now,
        ctx.theme,
    ));

    let body_line_count = body_lines.len() as u16;
    let max_scroll = body_line_count.saturating_sub(body_h);
    let clamped_from_input = ctx.scroll.min(max_scroll);

    let (scroll, next_follow_anchor) = live_view_scroll(
        ctx,
        graph_offset,
        graph_start_line,
        clamped_from_input,
        body_h,
        max_scroll,
        graph_span,
    );
    let clamped_scroll = scroll.min(max_scroll);

    let (scroll_x, max_scroll_x) =
        resolve_horizontal_scroll(ctx, &body_lines, &box_rects, graph_offset, body_area.width);

    if body_h > 0 {
        let mut body_para = Paragraph::new(body_lines)
            .scroll((clamped_scroll, scroll_x))
            .style(Style::default().bg(ctx.theme.info_bg));
        if !ctx.narrow {
            body_para = body_para.wrap(Wrap { trim: false });
        }
        frame.render_widget(body_para, body_area);
    }

    let has_up = clamped_scroll > 0;
    let has_down = body_line_count > body_h && clamped_scroll < max_scroll;
    if body_h > 0 && (has_up || has_down) {
        draw_scroll_indicators(frame, body_area, has_up, has_down, ctx.theme);
    }

    let top_h = body_area.y.saturating_sub(area.y);
    LiveViewRenderResult {
        click_map: top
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
            .collect(),
        capacity: top.strip_capacity,
        total_lines: top_h + body_line_count,
        clamped_scroll,
        follow_anchor: next_follow_anchor,
        anim_drawn,
        scroll_x,
        max_scroll_x,
        box_rects: box_rects
            .iter()
            .filter_map(|rect| {
                screen_box_rect(rect, body_area, graph_start_line, clamped_scroll, scroll_x)
                    .map(|screen| (rect.0.clone(), screen))
            })
            .collect(),
    }
}

/// Where one diagram box lands on screen: its line `y` sits `graph_start_line`
/// rows into the body, which is scrolled up by `scroll` and right by
/// `scroll_x`, then clipped to the body rows and columns. `None` when the
/// box is scrolled out of view.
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

/// Find the active box's `(x, width)` in diagram coordinates. Matches the
/// exact collapsed box key (handling ensembles and parallel ranks where two
/// boxes share the same rows), falling back to row overlap against the
/// diagram-relative `graph_offset`.
fn active_box_rect(
    state: &GraphLiveState,
    highlighted_node_id: Option<&str>,
    box_rects: &[BoxRect],
    graph_offset: Option<u16>,
) -> Option<(u16, u16)> {
    let key = highlighted_node_id.map(|id| {
        state
            .ensembles
            .iter()
            .find(|e| e.join_node_id == id || e.members.iter().any(|m| m.node_id == id))
            .map_or(id, |e| e.ensemble_id.as_str())
    });
    let matched = key
        .and_then(|k| box_rects.iter().find(|r| r.0 == k))
        .or_else(|| {
            let line = graph_offset?;
            box_rects.iter().find(|rect| {
                let top = u16::try_from(rect.2).unwrap_or(u16::MAX);
                let height = u16::try_from(rect.4).unwrap_or(u16::MAX);
                top <= line && line < top.saturating_add(height)
            })
        })?;
    Some((
        u16::try_from(matched.1).unwrap_or(u16::MAX),
        u16::try_from(matched.3).unwrap_or(u16::MAX),
    ))
}

/// Horizontal twin of [`live_view_scroll`]: the active box's columns are
/// centred on a node transition while auto-following and kept visible in
/// manual mode. Only the narrow pane scrolls horizontally.
fn live_view_scroll_x(
    ctx: &LiveViewContext,
    box_rects: &[BoxRect],
    graph_offset: Option<u16>,
    clamped_x: u16,
    body_w: u16,
    max_scroll_x: u16,
) -> u16 {
    let active = active_box_rect(ctx.state, ctx.highlighted_node_id, box_rects, graph_offset);
    if ctx.follow {
        let node_changed = ctx.highlighted_node_id != ctx.follow_anchor;
        match (node_changed, active) {
            (true, Some((x, w))) => centre_on(x, w, body_w, max_scroll_x),
            _ => clamped_x,
        }
    } else {
        match active {
            Some((x, w)) => ensure_visible(x, w, clamped_x, body_w),
            None => clamped_x,
        }
    }
}

/// Build the pinned `Graph` heading line, appending the node-kind legend
/// when the graph has nodes and the panel is at least 20 columns wide.
fn graph_heading_line(
    state: &GraphLiveState,
    area_width: u16,
    theme: &crate::tui::ui::theme::Theme,
) -> Line<'static> {
    if !state.effective_nodes.is_empty() && area_width >= 20 {
        let mut spans = vec![Span::styled("Graph  ", Style::default().fg(theme.dim_text))];
        spans.extend(legend_line(theme).spans);
        Line::from(spans)
    } else {
        Line::from(Span::styled("Graph", Style::default().fg(theme.dim_text)))
    }
}

/// Append the graph body — either the `no nodes yet` note or the node boxes.
fn push_graph_lines(
    lines: &mut Vec<Line<'static>>,
    state: &GraphLiveState,
    ctx: &LiveViewContext,
    area_width: u16,
) -> (Option<u16>, Option<u16>, bool, Vec<BoxRect>) {
    if state.effective_nodes.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (no nodes yet)",
            Style::default().fg(ctx.theme.dim_text),
        )));
        return (None, None, false, Vec::new());
    }
    let anim = DiagramAnim {
        running_node_id: ctx.running_node_id,
        tick: ctx.anim_tick,
        hovered_key: ctx.hovered_key,
    };
    let result = diagram_lines(
        state,
        ctx.highlighted_node_id,
        ctx.follow,
        area_width,
        ctx.theme,
        &anim,
    )
    .unwrap_or_else(|| {
        graph_lines(
            state,
            ctx.highlighted_node_id,
            ctx.follow,
            area_width,
            ctx.theme,
        )
    });
    let offset = result.highlighted_offset;
    let span = result.highlighted_span;
    let anim_drawn = result.anim_drawn;
    lines.extend(result.lines);
    (offset, span, anim_drawn, result.box_rects)
}

/// CT8: who owns the scroll.
///
/// Auto-follow: re-derive the scroll from the highlighted node ONLY on the
/// frame where the current node's identity changed since the last
/// re-centre (`ctx.follow_anchor`). While `follow` is true,
/// `highlighted_node_id` == the engine's current node id, so this fires on
/// a real node-to-node transition and on nothing else — not a status
/// change, not elapsed time, not the user scrolling. Every other redraw
/// keeps `clamped_from_input`, the user's own scroll, so the whole graph
/// of a running graph can be read.
///
/// Manual navigation: the scroll always chases the selection with the same
/// margin `ensure_visible` uses, so the highlight can never leave the panel.
fn live_view_scroll(
    ctx: &LiveViewContext,
    graph_offset: Option<u16>,
    graph_start_line: u16,
    clamped_from_input: u16,
    area_height: u16,
    max_scroll: u16,
    graph_span: Option<u16>,
) -> (u16, Option<String>) {
    let span = graph_span.unwrap_or(3);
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

/// CT27: place the highlighted box of `span` lines, starting at absolute
/// line `start`, in the middle of a panel of `height` lines. A box that
/// fits gets its middle line on the panel's middle line; a box taller than
/// the panel gets its top border on the first or second visible line so at
/// least its head is readable. Always clamped to `max_scroll` so it never
/// scrolls past the content.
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
    use crate::domain::graphs::{GraphNode, GraphNodeKind, GraphStatus};
    use crate::tui::app::graph_live_state::NodeRunInfo;
    use crate::tui::app::graph_live_state::{EnsembleLiveInfo, EnsembleMemberLiveInfo};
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
            scroll_x: 0,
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

    #[test]
    fn auto_follow_centres_tall_box_in_panel() {
        // (a) Forward transition to a 10-line box in a 20-line panel: the
        // box's middle line must sit on panel row 10 ± 1.
        let state = blank_state();
        let info = NodeRunInfo::default();
        let theme = Theme::classic();
        let ctx = scroll_ctx(&state, &info, &theme, true, Some("new"), Some("old"), 0);
        let (scroll, anchor) = live_view_scroll(&ctx, Some(10), 0, 0, 20, u16::MAX, Some(10));
        assert_eq!(scroll, 5);
        assert_eq!(anchor.as_deref(), Some("new"));
        for middle in [14u16, 15u16] {
            let row = middle - scroll;
            assert!(
                (9..=11).contains(&row),
                "box middle line {middle} lands on panel row {row}, expected 10 ± 1"
            );
        }
    }
    // Breaks if: auto-follow keeps the old span-3 `ensure_visible` (which
    // would leave scroll at 0 and the box hanging off the bottom edge).

    #[test]
    fn centre_on_taller_than_panel_anchors_top_border() {
        // (b) A 30-line box in a 20-line panel: top border on row 0 or 1.
        assert_eq!(centre_on(5, 30, 20, u16::MAX), 4);
        assert_eq!(5 - centre_on(5, 30, 20, u16::MAX), 1);
        assert_eq!(centre_on(0, 30, 20, u16::MAX), 0);
    }
    // Breaks if: `centre_on` uses `start` instead of `start.saturating_sub(1)`
    // for the taller-than-panel case.

    #[test]
    fn auto_follow_near_end_of_content_clamps_without_overscroll() {
        // (c) A box near the end of the content: the centred scroll is
        // clamped to `max_scroll` inside `centre_on`, so the view never
        // scrolls past the content.
        let state = blank_state();
        let info = NodeRunInfo::default();
        let theme = Theme::classic();
        let ctx = scroll_ctx(&state, &info, &theme, true, Some("last"), Some("prev"), 0);
        // centre_on(35, 5, 20) = 35 + 2 - 10 = 27, but only 20 lines of
        // content follow row 0, so it must clamp to 20.
        assert_eq!(centre_on(35, 5, 20, u16::MAX), 27);
        let (scroll, _) = live_view_scroll(&ctx, Some(35), 0, 0, 20, 20, Some(5));
        assert_eq!(scroll, 20, "centred scroll must clamp to max_scroll");
        assert!(
            scroll <= 20,
            "scroll {scroll} overscrolls past max_scroll 20"
        );
    }
    // Breaks if: `centre_on` drops its `max_scroll` clamp (the unclamped
    // value 27 would be returned and scroll past the content).

    #[test]
    fn auto_follow_keeps_user_scroll_when_node_unchanged() {
        // (d) CT8 regression: a redraw without a node change keeps the
        // user's own scroll.
        let state = blank_state();
        let info = NodeRunInfo::default();
        let theme = Theme::classic();
        let ctx = scroll_ctx(&state, &info, &theme, true, Some("m1"), Some("m1"), 12);
        let (scroll, anchor) = live_view_scroll(&ctx, Some(5), 3, 12, 20, u16::MAX, Some(10));
        assert_eq!(scroll, 12);
        assert_eq!(anchor.as_deref(), Some("m1"));
    }
    // Breaks if: the `node_changed` guard is removed and auto-follow
    // re-centres every frame again.

    #[test]
    fn manual_selection_brings_whole_tall_box_into_view() {
        // (e) Manual selection of a 10-line box below the viewport: all 10
        // lines end up visible.
        let state = blank_state();
        let info = NodeRunInfo::default();
        let theme = Theme::classic();
        let ctx = scroll_ctx(&state, &info, &theme, false, Some("big"), None, 0);
        let (scroll, _) = live_view_scroll(&ctx, Some(30), 3, 0, 20, u16::MAX, Some(10));
        assert_eq!(scroll, 23);
        assert!(
            33 >= scroll && 43 <= scroll + 20,
            "box lines 33..43 must sit inside viewport {scroll}..{}",
            scroll + 20
        );
    }
    // Breaks if: the manual branch falls back to the hardcoded span of 3
    // (which would scroll to 16 and leave most of the box cut off).

    #[test]
    fn highlighted_span_measures_plain_and_ensemble_boxes() {
        let theme = Theme::classic();
        let mut state = blank_state();
        state.effective_nodes = vec![agent_node("n", 0)];
        let plain = graph_lines(&state, Some("n"), true, 80, &theme);
        assert_eq!(plain.highlighted_offset, Some(0));
        assert_eq!(plain.highlighted_span, Some(3));

        state.effective_nodes = vec![agent_node("m0", 0), agent_node("j", 1)];
        state.ensembles = vec![EnsembleLiveInfo {
            ensemble_id: "ens".to_string(),
            name: "Designer".to_string(),
            join_node_id: "j".to_string(),
            kind: crate::domain::graphs::EnsembleKind::Parallel,
            crew_name: None,
            members: vec![EnsembleMemberLiveInfo {
                node_id: "m0".to_string(),
                label: "m0".to_string(),
                status: None,
            }],
            straggler_timeout_minutes: None,
            quorum_grace_minutes: None,
        }];
        let collapsed = graph_lines(&state, Some("m0"), true, 80, &theme);
        assert_eq!(collapsed.highlighted_offset, Some(0));
        assert_eq!(collapsed.highlighted_span, Some(4));
    }
    // Breaks if: `highlighted_span` is not measured after `dfs_push_box`
    // (plain box 3 lines, 1-member ensemble box 4 lines).

    fn buffer_row_text(buf: &ratatui::buffer::Buffer, y: u16, width: u16) -> String {
        (0..width)
            .map(|x| buf[(x, y)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn strip_remains_fixed_at_top_when_body_scrolls() {
        use crate::domain::graphs::{GraphEdge, GraphEdgeCondition, GraphSpecStatus};
        use crate::tui::app::graph_live_state::SpecQueueEntry;
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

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
        state.effective_nodes = (0..10).map(|i| agent_node(&format!("n{i}"), i)).collect();
        state.effective_edges = (0..9)
            .map(|i| GraphEdge {
                id: format!("e{i}"),
                spec_id: Some("s1".to_string()),
                graph_id: None,
                from_node: format!("n{i}"),
                to_node: format!("n{}", i + 1),
                condition: GraphEdgeCondition::Pass,
            })
            .collect();

        let info = NodeRunInfo::default();
        let theme = Theme::classic();
        let draw_at = |scroll: u16| -> (Vec<String>, LiveViewRenderResult) {
            let mut terminal = Terminal::new(TestBackend::new(60, 18)).unwrap();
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
            let rows = (0..18).map(|y| buffer_row_text(&buf, y, 60)).collect();
            (rows, res.unwrap())
        };

        let (rows0, res0) = draw_at(0);
        let (rows_scrolled, res_scrolled) = draw_at(500);
        // Header (2) + blank (1) + strip chips (1) + spec detail (1) + graph heading/legend (1) = 6 top rows
        assert_eq!(&rows0[..6], &rows_scrolled[..6]);
        assert!(rows_scrolled[4].contains("pinned-spec"));
        assert!(rows_scrolled[5].contains("Graph"));
        assert!(rows_scrolled[5].contains("■ agent"));
        assert!(res_scrolled.clamped_scroll > 0);
        assert_eq!(res0.total_lines, res_scrolled.total_lines);
    }

    #[test]
    fn scrolling_graph_body_keeps_pinned_legend_visible_in_top_area() {
        use crate::domain::graphs::{GraphEdge, GraphEdgeCondition};
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut state = blank_state();
        state.graph_name = "demo".to_string();
        state.effective_nodes = (0..12).map(|i| agent_node(&format!("n{i}"), i)).collect();
        state.effective_edges = (0..11)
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
        let mut terminal = Terminal::new(TestBackend::new(60, 16)).unwrap();
        let mut res = None;
        terminal
            .draw(|frame| {
                let area = frame.area();
                res = Some(render_graph_live_view(
                    frame,
                    area,
                    &scroll_ctx(&state, &info, &theme, false, Some("n11"), None, 20),
                ));
            })
            .unwrap();
        let res = res.unwrap();
        assert!(res.clamped_scroll > 0);
        let buf = terminal.backend().buffer();
        let top_text = (0..5)
            .map(|y| buffer_row_text(buf, y, 60))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            top_text.contains("Graph") && top_text.contains("■ agent"),
            "pinned legend must stay visible in top area when scrolled, got:\n{top_text}"
        );
        let body_text = (5..16)
            .map(|y| buffer_row_text(buf, y, 60))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !body_text.contains("■ agent"),
            "legend must not be duplicated in scrolled body, got:\n{body_text}"
        );
    }

    #[test]
    fn max_scroll_matches_total_minus_full_height_and_shows_footer_end() {
        use crate::domain::graphs::{GraphEdge, GraphEdgeCondition};
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut state = blank_state();
        state.graph_name = "demo".to_string();
        state.effective_nodes = (0..10).map(|i| agent_node(&format!("n{i}"), i)).collect();
        state.effective_edges = (0..9)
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
        let full_height = 18u16;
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

    #[test]
    fn width_29_panel_uses_diagram_without_vertical_edge_labels() {
        use crate::domain::graphs::{GraphEdge, GraphEdgeCondition};
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut state = blank_state();
        state.graph_name = "demo".to_string();
        state.effective_nodes = vec![agent_node("a", 0), agent_node("b", 1)];
        state.effective_edges = vec![GraphEdge {
            id: "e1".to_string(),
            spec_id: Some("spec-1".to_string()),
            graph_id: None,
            from_node: "a".to_string(),
            to_node: "b".to_string(),
            condition: GraphEdgeCondition::Pass,
        }];

        let info = NodeRunInfo::default();
        let theme = Theme::classic();
        let mut terminal = Terminal::new(TestBackend::new(29, 40)).unwrap();
        terminal
            .draw(|frame| {
                let area = frame.area();
                render_graph_live_view(
                    frame,
                    area,
                    &scroll_ctx(&state, &info, &theme, false, Some("a"), None, 0),
                );
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let text = (0..40)
            .map(|y| buffer_row_text(&buf, y, 29))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("■ agent"),
            "width-29 panel must render the diagram legend, got:\n{text}"
        );
        assert!(
            !text.contains("pass →"),
            "diagram mode must not render vertical-list edge labels, got:\n{text}"
        );
    }
    // Breaks if: width 29 incorrectly falls back despite meeting the diagram's
    // minimum width, or if the diagram path starts rendering list edge labels.
}
