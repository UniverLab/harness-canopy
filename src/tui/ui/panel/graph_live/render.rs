//! The pure renderer behind `draw_graph_live_view`: pinned header with
//! counts and follow/inspect badge, spec marker strip, main-path graph body,
//! clipped return arc, edge node counters, and detail footer.

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

use super::chrome::{footer_lines, header_lines, spec_counts_label, status_icon_and_label};
use super::detail::{focused_node_id, right_card_lines, right_card_width, CardArgs};
use super::draw::{
    draw_graph_body, legend_line, overlay_return_arc, truncate_str_width, BoxRect, DrawOptions,
};
use super::log::{event_log_lines, log_row_count, recovery_line};
use super::path::{build_graph_path, collapse_nodes, ensemble_index};
use super::rail::{draw_rail_body, RailOptions};
pub(super) use super::spec_strip::spec_strip_layout;
#[cfg(test)]
pub(super) use super::spec_strip::SPEC_CHIP_WIDTH;
use super::{LiveViewContext, LiveViewRenderResult};
use crate::domain::graphs::GraphStatus;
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
    let compact_strip = ctx.narrow || area.width < 80;
    let strip = spec_strip_layout(
        state,
        ctx.selected_spec_id,
        ctx.spec_scroll,
        area.width,
        area.height,
        ctx.theme,
        compact_strip,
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

pub(super) fn is_never_run(state: &GraphLiveState) -> bool {
    state.graph_status == GraphStatus::Draft
        && state.node_runs.is_empty()
        && state.current_node_id.is_none()
}

fn effective_highlighted<'a>(
    state: &'a GraphLiveState,
    highlighted_node_id: Option<&'a str>,
) -> Option<&'a str> {
    if highlighted_node_id.is_some() {
        return highlighted_node_id;
    }
    if is_never_run(state) {
        return state.effective_nodes.first().map(|n| n.id.as_str());
    }
    None
}

/// Decide right detail card width, remaining path width, and whether to use
/// the compact rail from one place so card/path/rail never disagree.
/// - `>= 120`: drawing with right detail card (`path_w >= 80`)
/// - `80..=119`: drawing with footer (`card_w = None`, `path_w >= 80`)
/// - `< 80`: compact rail (`card_w = None`, `use_rail = true`)
pub(super) fn body_layout(area_width: u16, has_nodes: bool) -> (Option<u16>, u16, bool) {
    let card_w = right_card_width(area_width).filter(|_| has_nodes);
    let path_w = card_w.map_or(area_width, |cw| area_width.saturating_sub(cw + 2));
    let use_rail = has_nodes && path_w < 80;
    (card_w, path_w, use_rail)
}

fn build_body_lines(
    state: &GraphLiveState,
    ctx: &LiveViewContext,
    area_width: u16,
    use_rail: bool,
    show_off_path: bool,
    include_footer: bool,
    highlighted: Option<&str>,
) -> (Vec<Line<'static>>, Option<super::draw::GraphDrawResult>) {
    let mut body_lines = Vec::new();
    let draw = if state.effective_nodes.is_empty() {
        body_lines.push(Line::from(Span::styled(
            "  (no nodes yet)",
            Style::default().fg(ctx.theme.dim_text),
        )));
        None
    } else if use_rail {
        let rail_opts = RailOptions {
            highlighted_node_id: highlighted,
            follow: ctx.follow,
            running_node_id: ctx.running_node_id,
            anim_tick: ctx.anim_tick,
            node_info: ctx.node_info,
            now: ctx.now,
            area_width,
            term_height: ctx.term_height,
            time_format: ctx.time_format,
            theme: ctx.theme,
            show_inline_details: show_off_path,
            show_off_path,
            expanded_not_taken: ctx.expanded_not_taken,
            selected_not_taken: ctx.selected_not_taken,
        };
        let result = draw_rail_body(state, &rail_opts);
        body_lines.extend(result.lines.iter().cloned());
        Some(result)
    } else {
        let opts = DrawOptions {
            highlighted_node_id: highlighted,
            follow: ctx.follow,
            running_node_id: ctx.running_node_id,
            hovered_key: ctx.hovered_key,
            anim_tick: ctx.anim_tick,
            now: ctx.now,
            area_width,
            theme: ctx.theme,
            show_off_path,
            expanded_not_taken: ctx.expanded_not_taken,
            selected_not_taken: ctx.selected_not_taken,
        };
        let result = draw_graph_body(state, &opts);
        body_lines.extend(result.lines.iter().cloned());
        Some(result)
    };
    if include_footer {
        body_lines.push(Line::from(""));
        body_lines.extend(footer_lines(
            state,
            highlighted,
            ctx.node_info,
            ctx.follow,
            ctx.now,
            ctx.theme,
        ));
    }
    (body_lines, draw)
}

pub(super) fn render_graph_live_view(
    frame: &mut Frame,
    area: Rect,
    ctx: &LiveViewContext,
) -> LiveViewRenderResult {
    let top = render_top_block(frame, area, ctx);
    let highlighted = effective_highlighted(ctx.state, ctx.highlighted_node_id);
    let (card_w, path_area_w, use_rail) =
        body_layout(area.width, !ctx.state.effective_nodes.is_empty());

    let path = build_graph_path(ctx.state);
    let log_rows = log_row_count(ctx.term_height);
    let (bottom_lines, bottom_h) = prepare_bottom_strip(&path, ctx, area.width, log_rows);
    let body_h = top.body_h.saturating_sub(bottom_h);
    let body_area = Rect::new(top.body_area.x, top.body_area.y, path_area_w, body_h);
    let bottom_area = Rect::new(
        top.body_area.x,
        top.body_area.y + body_h,
        area.width,
        bottom_h.min(top.body_h),
    );

    let include_footer = card_w.is_none() && (!use_rail || log_rows == 0);
    let (mut body_lines, draw) = build_body_lines(
        ctx.state,
        ctx,
        path_area_w,
        use_rail,
        card_w.is_none(),
        include_footer,
        highlighted,
    );
    let (graph_offset, graph_span, anim_drawn, box_rects, not_taken_rects) =
        draw.as_ref()
            .map_or((None, None, false, Vec::new(), Vec::new()), |d| {
                (
                    d.highlighted_offset,
                    d.highlighted_span,
                    d.anim_drawn,
                    d.box_rects.clone(),
                    d.not_taken_rects.clone(),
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
    let (above_nodes, below_nodes) = draw.as_ref().map_or((0, 0), |d| {
        let vis_start = clamped_scroll as usize;
        let vis_end = clamped_scroll.saturating_add(body_h) as usize;
        overlay_return_arc(&mut body_lines, d, vis_start, vis_end, ctx.theme);
        (
            d.node_line_indices
                .iter()
                .filter(|&&y| y < vis_start)
                .count(),
            d.node_line_indices
                .iter()
                .filter(|&&y| y >= vis_end)
                .count(),
        )
    });

    let mut card_not_taken_rects = Vec::new();
    if body_h > 0 {
        let has_up = clamped_scroll > 0;
        let has_down = body_line_count > body_h && clamped_scroll < max_scroll;
        render_body_frame(
            frame,
            body_area,
            body_lines,
            clamped_scroll,
            (use_rail, has_up, has_down, above_nodes, below_nodes),
            ctx.theme,
        );
        if let Some(cw) = card_w {
            let card_area = Rect::new(
                top.body_area.x + path_area_w + 2,
                top.body_area.y,
                cw,
                body_h,
            );
            card_not_taken_rects =
                render_right_card_rects(frame, card_area, ctx, &path, highlighted);
        }
    }
    render_bottom_strip(frame, bottom_area, bottom_lines, ctx.theme);
    let mut result = build_render_result(
        top,
        area,
        body_area,
        body_line_count,
        clamped_scroll,
        next_follow_anchor,
        (anim_drawn, &box_rects, &not_taken_rects),
    );
    result.not_taken_rects.extend(card_not_taken_rects);
    result
}

fn render_right_card_rects(
    frame: &mut Frame,
    card_area: Rect,
    ctx: &LiveViewContext,
    path: &super::path::GraphPath,
    highlighted: Option<&str>,
) -> Vec<(String, Rect)> {
    render_right_card(frame, card_area, ctx, path, highlighted)
        .into_iter()
        .filter_map(|rect| {
            screen_box_rect(&rect, card_area, 0, 0, 0).map(|screen| (rect.0, screen))
        })
        .collect()
}

fn render_body_frame(
    frame: &mut Frame,
    body_area: Rect,
    body_lines: Vec<Line<'static>>,
    clamped_scroll: u16,
    (use_rail, has_up, has_down, above_nodes, below_nodes): (bool, bool, bool, usize, usize),
    theme: &Theme,
) {
    let body_para = Paragraph::new(body_lines)
        .scroll((clamped_scroll, 0))
        .style(Style::default().bg(theme.info_bg));
    frame.render_widget(body_para, body_area);
    if has_up || has_down {
        if use_rail {
            draw_rail_scroll_marks(frame, body_area, has_up, has_down, theme);
        } else {
            draw_edge_counts(
                frame,
                body_area,
                above_nodes,
                below_nodes,
                has_up,
                has_down,
                theme,
            );
        }
    }
}

fn build_render_result(
    top: TopBlock,
    area: Rect,
    body_area: Rect,
    body_line_count: u16,
    clamped_scroll: u16,
    follow_anchor: Option<String>,
    (anim_drawn, raw_boxes, raw_not_taken): (bool, &[BoxRect], &[BoxRect]),
) -> LiveViewRenderResult {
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
    let box_rects = raw_boxes
        .iter()
        .filter_map(|rect| {
            screen_box_rect(rect, body_area, 0, clamped_scroll, 0)
                .map(|screen| (rect.0.clone(), screen))
        })
        .collect();
    let not_taken_rects = raw_not_taken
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
        follow_anchor,
        anim_drawn,
        scroll_x: 0,
        max_scroll_x: 0,
        box_rects,
        not_taken_rects,
    }
}

fn render_right_card(
    frame: &mut Frame,
    card_area: Rect,
    ctx: &LiveViewContext,
    path: &super::path::GraphPath,
    highlighted: Option<&str>,
) -> Vec<BoxRect> {
    let index = ensemble_index(ctx.state);
    let (nodes, _) = collapse_nodes(ctx.state, &index);
    let focused = focused_node_id(ctx.state, highlighted, ctx.follow);
    let skip_active_header = ctx.follow
        && ctx.state.graph_status == GraphStatus::Running
        && focused.as_deref() == ctx.running_node_id;
    let (card_lines, not_taken_rects) = right_card_lines(&CardArgs {
        state: ctx.state,
        path,
        nodes: &nodes,
        focused_id: focused.as_deref(),
        node_info: ctx.node_info,
        card_w: card_area.width as usize,
        time_format: ctx.time_format,
        theme: ctx.theme,
        skip_active_header,
        expanded_not_taken: ctx.expanded_not_taken,
        selected_not_taken: ctx.selected_not_taken,
    });
    frame.render_widget(
        Paragraph::new(card_lines).style(Style::default().bg(ctx.theme.info_bg)),
        card_area,
    );
    not_taken_rects
}

fn prepare_bottom_strip(
    path: &super::path::GraphPath,
    ctx: &LiveViewContext,
    width: u16,
    log_rows: usize,
) -> (Vec<Line<'static>>, u16) {
    let mut lines = Vec::new();
    if let Some(rec) = recovery_line(path, ctx.state, width as usize, ctx.theme) {
        lines.push(rec);
    }
    lines.extend(event_log_lines(
        ctx.state,
        log_rows,
        width as usize,
        ctx.time_format,
        ctx.theme,
    ));
    let h = lines.len() as u16;
    (lines, h)
}

fn render_bottom_strip(
    frame: &mut Frame,
    bottom_area: Rect,
    bottom_lines: Vec<Line<'static>>,
    theme: &Theme,
) {
    if bottom_area.height == 0 || bottom_lines.is_empty() {
        return;
    }
    frame.render_widget(
        Paragraph::new(bottom_lines).style(Style::default().bg(theme.info_bg)),
        bottom_area,
    );
}

/// In compact rail mode, draw `▲` / `▼` in the reserved last column so they
/// never cover row text.
fn draw_rail_scroll_marks(
    frame: &mut Frame,
    area: Rect,
    has_up: bool,
    has_down: bool,
    theme: &Theme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let style = Style::default().fg(theme.dim_text).bg(theme.info_bg);
    let x = area.x + area.width - 1;
    if has_up {
        frame.render_widget(Paragraph::new("▲").style(style), Rect::new(x, area.y, 1, 1));
    }
    if has_down {
        let y = (area.y + area.height).saturating_sub(1);
        frame.render_widget(Paragraph::new("▼").style(style), Rect::new(x, y, 1, 1));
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
pub(super) fn live_view_scroll(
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
pub(super) fn centre_on(start: u16, span: u16, height: u16, max_scroll: u16) -> u16 {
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
