//! Multi-line state cards (active, failed, approval) for the main-path
//! renderer in [`super::draw`].

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::draw::{entry_name, format_duration, RenderCtx};
use super::draw_arc::fit_two_halves;
use super::draw_style::status_mark;
use super::path::{is_collapsed_highlighted, Collapsed, KeyRuntime};
use crate::domain::graphs::{GraphNodeKind, GraphRunStatus};

fn card_top_border(
    left_pad_s: &str,
    inner: usize,
    border: Style,
    caret_fg: Option<Color>,
    bg: Color,
) -> Line<'static> {
    if let (Some(fg), true) = (caret_fg, inner >= 1) {
        let mid = inner / 2;
        let right = inner.saturating_sub(mid + 1);
        Line::from(vec![
            Span::raw(left_pad_s.to_string()),
            Span::styled(format!("╭{}", "─".repeat(mid)), border),
            Span::styled("▼", Style::default().fg(fg).bg(bg)),
            Span::styled(format!("{}╮", "─".repeat(right)), border),
        ])
    } else {
        Line::from(vec![
            Span::raw(left_pad_s.to_string()),
            Span::styled(format!("╭{}╮", "─".repeat(inner)), border),
        ])
    }
}

fn card_bottom_border(left_pad_s: &str, inner: usize, border: Style) -> Line<'static> {
    Line::from(vec![
        Span::raw(left_pad_s.to_string()),
        Span::styled(format!("╰{}╯", "─".repeat(inner)), border),
    ])
}

fn card_mark_row_line(
    left_pad_s: &str,
    border: Style,
    bg_space: Style,
    mark: (String, Style),
    name: (String, Style),
    pad: usize,
    right: (String, Style),
) -> Line<'static> {
    Line::from(vec![
        Span::raw(left_pad_s.to_string()),
        Span::styled("│", border),
        Span::styled(" ", bg_space),
        Span::styled(mark.0, mark.1),
        Span::styled(name.0, name.1),
        Span::styled(" ".repeat(pad), bg_space),
        Span::styled(right.0, right.1),
        Span::styled(" ", bg_space),
        Span::styled("│", border),
    ])
}

/// Split `left` into leading mark glyph and remaining name text when non-empty.
fn split_leading_mark(left: String, mark: &str) -> (String, String) {
    if let Some(rest) = left.strip_prefix(mark) {
        (mark.to_string(), rest.to_string())
    } else {
        (String::new(), left)
    }
}

fn card_row_line(
    left_pad_s: &str,
    border: Style,
    bg_space: Style,
    left: (String, Style),
    pad: usize,
    right: (String, Style),
) -> Line<'static> {
    Line::from(vec![
        Span::raw(left_pad_s.to_string()),
        Span::styled("│", border),
        Span::styled(" ", bg_space),
        Span::styled(left.0, left.1),
        Span::styled(" ".repeat(pad), bg_space),
        Span::styled(right.0, right.1),
        Span::styled(" ", bg_space),
        Span::styled("│", border),
    ])
}

pub(super) fn build_failed_card(
    ctx: &RenderCtx<'_>,
    key: &str,
    entry: &Collapsed<'_>,
    rt: Option<&KeyRuntime>,
    (left_pad, width): (usize, usize),
    selected: bool,
    hovered: bool,
) -> Vec<Line<'static>> {
    let theme = ctx.opts.theme;
    let red = theme.graph_red;
    let bg = theme.error_bg;
    let left_pad_s = " ".repeat(left_pad);
    let inner = width.saturating_sub(2);
    let content_w = inner.saturating_sub(2);
    let border = card_border_style(red, bg, theme.text_primary, selected, hovered);
    let round_num = rt.map_or(1, |r| r.rounds.max(1));
    let shown_mark = if selected { "▸" } else { "✗" };
    let (l1, r1, pad1) = fit_two_halves(
        &format!("{shown_mark} {}", entry_name(entry)),
        &format!("round {round_num}"),
        content_w,
    );
    let err_line = ctx
        .state
        .node_runs
        .iter()
        .rev()
        .find(|r| is_collapsed_highlighted(ctx.nodes, Some(r.node_id.as_str()), key))
        .and_then(|r| r.error_line.as_deref())
        .unwrap_or("failed");
    let (l2, r2, pad2) = fit_two_halves(&format!("  {err_line}"), "t output", content_w);

    let name_style = Style::default()
        .fg(theme.text_primary)
        .bg(bg)
        .add_modifier(Modifier::BOLD);
    let state_style = Style::default().fg(red).bg(bg);
    let meta_style = Style::default().fg(theme.dim_text).bg(bg);
    let bg_space = Style::default().bg(bg);

    let (mark_s, rest_s) = split_leading_mark(l1, shown_mark);

    vec![
        card_top_border(&left_pad_s, inner, border, None, bg),
        card_mark_row_line(
            &left_pad_s,
            border,
            bg_space,
            (mark_s, state_style.add_modifier(Modifier::BOLD)),
            (rest_s, name_style),
            pad1,
            (r1, state_style),
        ),
        card_row_line(
            &left_pad_s,
            border,
            bg_space,
            (l2, state_style),
            pad2,
            (r2, meta_style),
        ),
        card_bottom_border(&left_pad_s, inner, border),
    ]
}

pub(super) fn build_approval_card(
    ctx: &RenderCtx<'_>,
    entry: &Collapsed<'_>,
    rt: Option<&KeyRuntime>,
    left_pad: usize,
    width: usize,
    selected: bool,
    hovered: bool,
) -> Vec<Line<'static>> {
    let theme = ctx.opts.theme;
    let amber = theme.warning;
    let bg = theme.warn_bg;
    let left_pad_s = " ".repeat(left_pad);
    let inner = width.saturating_sub(2);
    let content_w = inner.saturating_sub(2);
    let border = card_border_style(amber, bg, theme.text_primary, selected, hovered);
    let wait = ctx
        .state
        .pending_approval
        .as_ref()
        .map(|p| format_duration((ctx.opts.now - p.requested_at).num_seconds().max(0)))
        .or_else(|| {
            rt.and_then(|r| r.started_at)
                .map(|s| format_duration((ctx.opts.now - s).num_seconds().max(0)))
        })
        .unwrap_or_default();
    let right1 = if wait.is_empty() {
        "waiting".to_string()
    } else {
        format!("waiting {wait}")
    };
    let shown_mark = if selected { "▸" } else { "?" };
    let (l1, r1, pad1) = fit_two_halves(
        &format!("{shown_mark} {}", entry_name(entry)),
        &right1,
        content_w,
    );
    let (l2, r2, pad2) = fit_two_halves("  a approve · R reject", "", content_w);

    let name_style = Style::default()
        .fg(theme.text_primary)
        .bg(bg)
        .add_modifier(Modifier::BOLD);
    let state_style = Style::default().fg(amber).bg(bg);
    let meta_style = Style::default().fg(theme.dim_text).bg(bg);
    let bg_space = Style::default().bg(bg);

    vec![
        card_top_border(&left_pad_s, inner, border, None, bg),
        card_mark_row_line(
            &left_pad_s,
            border,
            bg_space,
            (
                split_leading_mark(l1.clone(), shown_mark).0,
                state_style.add_modifier(Modifier::BOLD),
            ),
            (split_leading_mark(l1, shown_mark).1, name_style),
            pad1,
            (r1, state_style),
        ),
        card_row_line(
            &left_pad_s,
            border,
            bg_space,
            (l2, meta_style),
            pad2,
            (r2, meta_style),
        ),
        card_bottom_border(&left_pad_s, inner, border),
    ]
}

fn card_border_style(
    accent: Color,
    bg: Color,
    hover_fg: Color,
    selected: bool,
    hovered: bool,
) -> Style {
    if selected {
        Style::default()
            .fg(accent)
            .bg(bg)
            .add_modifier(Modifier::BOLD | Modifier::REVERSED)
    } else if hovered {
        Style::default()
            .fg(hover_fg)
            .bg(bg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(accent).bg(bg)
    }
}

pub(super) fn build_active_card(
    ctx: &RenderCtx<'_>,
    entry: &Collapsed<'_>,
    rt: Option<&KeyRuntime>,
    left_pad: usize,
    width: usize,
    selected: bool,
    hovered: bool,
) -> Vec<Line<'static>> {
    let theme = ctx.opts.theme;
    let amber = theme.status_interrupted;
    let status = rt.and_then(|r| r.status);
    let is_waiting = status == Some(GraphRunStatus::Waiting);
    let (border_fg, bg) = if is_waiting {
        (amber, theme.warn_bg)
    } else {
        (theme.graph_edge_agent, theme.graph_bg_active)
    };
    let left_pad_s = " ".repeat(left_pad);
    let inner = width.saturating_sub(2);
    let content_w = inner.saturating_sub(2);
    let border = card_border_style(border_fg, bg, theme.text_primary, selected, hovered);

    let is_approval = matches!(entry, Collapsed::Node(n) if n.kind == GraphNodeKind::Approval);
    let (mark, _) = status_mark(status, is_approval, ctx.state.graph_status, theme);
    let state_word = if is_waiting { "waiting" } else { "running" };
    let elapsed = rt
        .and_then(|r| r.started_at)
        .map(|s| format_duration((ctx.opts.now - s).num_seconds().max(0)))
        .unwrap_or_default();
    let right1 = if elapsed.is_empty() {
        state_word.to_string()
    } else {
        format!("{state_word} {elapsed}")
    };
    let shown_mark = if selected { "▸" } else { mark };
    let (l1, r1, pad1) = fit_two_halves(
        &format!("{shown_mark} {}", entry_name(entry)),
        &right1,
        content_w,
    );

    let model = rt
        .and_then(|r| r.executed_model.as_deref())
        .unwrap_or_else(|| match entry {
            Collapsed::Node(n) => n.kind.display_str(),
            Collapsed::Ensemble(e) => e.kind.as_str(),
        });
    let round_num = rt.map_or(1, |r| r.rounds.max(1));
    let right2 = match rt.and_then(|r| r.active_member) {
        Some((k, n)) => format!("round {round_num} · {k}/{n}"),
        None => format!("round {round_num}"),
    };
    let (l2, r2, pad2) = fit_two_halves(&format!("  {model}"), &right2, content_w);
    let (mark_s, rest_s) = split_leading_mark(l1, shown_mark);

    let name_style = Style::default()
        .fg(theme.text_primary)
        .bg(bg)
        .add_modifier(Modifier::BOLD);
    let state_style = Style::default().fg(amber).bg(bg);
    let model_style = Style::default().fg(theme.dim_text).bg(bg);
    let round_style = Style::default().fg(theme.graph_faint).bg(bg);
    let bg_space = Style::default().bg(bg);

    vec![
        card_top_border(&left_pad_s, inner, border, Some(amber), bg),
        card_mark_row_line(
            &left_pad_s,
            border,
            bg_space,
            (mark_s, state_style.add_modifier(Modifier::BOLD)),
            (rest_s, name_style),
            pad1,
            (r1, state_style),
        ),
        card_row_line(
            &left_pad_s,
            border,
            bg_space,
            (l2, model_style),
            pad2,
            (r2, round_style),
        ),
        card_bottom_border(&left_pad_s, inner, border),
    ]
}
