//! The hub's Shelf tab — every shelf's files merged, newest first: filter bar,
//! row list with unseen/comment/decision badges, selected-file detail pane with
//! oldest-first comments, clickable action strip, confirmation lines and the
//! multi-line comment box.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Frame;

use crate::sessions::protocol::ShelfItem;
use crate::tui::app::hub_shelf_review::{
    comment_date, decision_badge, format_shelf_timestamp, is_media_mime, ShelfFilter,
    ShelfMouseAction,
};
use crate::tui::app::types::App;
use crate::tui::ui::theme::Theme;

pub(super) fn draw_shelf_tab(frame: &mut Frame, app: &mut App, theme: &Theme, area: Rect) {
    app.hub.shelf.row_rects.clear();
    app.hub.shelf.filter_rects.clear();
    app.hub.shelf.action_rects.clear();

    if app.hub.shelf.items.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "No shelf files yet — ask an agent to `shelf` with action `send`.",
                Style::default().fg(theme.dim_text),
            ))),
            area,
        );
        return;
    }

    let bottom_rows = if let Some(cbox) = app.hub.shelf.comment_box.as_ref() {
        let is_media = app
            .selected_shelf_item()
            .is_some_and(|item| is_media_mime(&item.mime));
        let err_row = u16::from(cbox.err.is_some());
        if is_media {
            7 + err_row
        } else {
            6 + err_row
        }
    } else if app.hub.shelf.delete_confirm || app.hub.shelf.approve_confirm {
        1
    } else {
        0
    };

    let [filter_area, body_area, action_area, bottom_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(bottom_rows),
    ])
    .areas(area);

    draw_filter_bar(frame, app, theme, filter_area);

    let [list_area, detail_area] =
        Layout::vertical([Constraint::Percentage(52), Constraint::Min(3)]).areas(body_area);

    draw_shelf_list(frame, app, theme, list_area);
    draw_shelf_detail(frame, app, theme, detail_area);
    draw_action_bar(frame, app, theme, action_area);

    if app.hub.shelf.comment_box.is_some() {
        draw_comment_box(frame, app, theme, bottom_area);
    } else if app.hub.shelf.approve_confirm {
        draw_approve_confirm(frame, app, theme, bottom_area);
    } else if app.hub.shelf.delete_confirm {
        draw_delete_confirm(frame, app, theme, bottom_area);
    }
}

fn draw_filter_bar(frame: &mut Frame, app: &mut App, theme: &Theme, area: Rect) {
    let unseen_count = app.unseen_shelf_count();
    let active = app.hub.shelf.filter;
    let mut x = area.x;
    let prefix = "Filter (f): ";
    let prefix_w = prefix.chars().count() as u16;
    if x < area.x + area.width {
        let rect = Rect::new(x, area.y, prefix_w.min(area.width), 1);
        frame.render_widget(
            Paragraph::new(Span::styled(prefix, Style::default().fg(theme.dim_text))),
            rect,
        );
        x += prefix_w;
    }
    for filter in ShelfFilter::ALL {
        let label = match filter {
            ShelfFilter::Unseen if unseen_count > 0 => format!(" Unseen ({unseen_count}) "),
            other => format!(" {} ", other.label()),
        };
        let w = label.chars().count() as u16;
        if x + w > area.x + area.width {
            break;
        }
        let rect = Rect::new(x, area.y, w, 1);
        let style = if filter == active {
            Style::default()
                .fg(theme.accent_fg)
                .bg(theme.header_color)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.dim_text)
        };
        frame.render_widget(Paragraph::new(Span::styled(label, style)), rect);
        app.hub.shelf.filter_rects.push((filter, rect));
        x += w + 1;
    }
}

fn draw_shelf_list(frame: &mut Frame, app: &mut App, theme: &Theme, area: Rect) {
    let indices = app.filtered_shelf_indices();
    if indices.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(
                    "No {} shelf files — press f to switch filter.",
                    app.hub.shelf.filter.label().to_lowercase()
                ),
                Style::default().fg(theme.dim_text),
            ))),
            area,
        );
        return;
    }

    let height = area.height as usize;
    let start = crate::tui::selection::clamp_scroll(app.hub.shelf.sel, 0, indices.len(), height);
    let end = (start + height).min(indices.len());
    for (offset, filtered_idx) in (start..end).enumerate() {
        let item = &app.hub.shelf.items[indices[filtered_idx]];
        let row_rect = Rect::new(area.x, area.y + offset as u16, area.width, 1);
        let line = shelf_row(
            item,
            filtered_idx == app.hub.shelf.sel,
            app.hub.shelf.marked.contains(&item.file_id),
            area.width as usize,
            theme,
        );
        frame.render_widget(Paragraph::new(line), row_rect);
        app.hub.shelf.row_rects.push((filtered_idx, row_rect));
    }
}

/// One row: `▸` selected, `✓` marked, `●` unseen, `HH:MM  from  name  size`,
/// optional comment count, optional decision sign+word, and dim caption.
fn shelf_row(
    item: &ShelfItem,
    selected: bool,
    marked: bool,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    let marker_style = if selected {
        Style::default()
            .fg(theme.header_color)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.dim_text)
    };
    let name_style = if selected {
        Style::default()
            .fg(theme.accent_fg)
            .bg(theme.header_color)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.text_primary)
    };

    let mut rest = width;
    let mut spans = vec![Span::styled(if selected { "▸" } else { " " }, marker_style)];
    rest = rest.saturating_sub(1);
    let push = |spans: &mut Vec<Span<'static>>, rest: &mut usize, text: String, style: Style| {
        if *rest == 0 {
            return;
        }
        let text = crate::tui::ui::truncate_str(&text, *rest);
        *rest -= text.chars().count();
        spans.push(Span::styled(text, style));
    };

    let check_style = if marked {
        Style::default().fg(theme.header_color)
    } else {
        Style::default()
    };
    push(
        &mut spans,
        &mut rest,
        if marked { "✓" } else { " " }.to_string(),
        check_style,
    );
    let unseen_style = if !item.seen {
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    push(
        &mut spans,
        &mut rest,
        if !item.seen { "●" } else { " " }.to_string(),
        unseen_style,
    );

    let dim = Style::default().fg(theme.dim_text);
    push(&mut spans, &mut rest, " ".to_string(), Style::default());
    push(&mut spans, &mut rest, shelf_time(&item.created_at), dim);
    push(&mut spans, &mut rest, "  ".to_string(), Style::default());
    push(&mut spans, &mut rest, item.from_label.clone(), dim);
    push(&mut spans, &mut rest, "  ".to_string(), Style::default());
    push(&mut spans, &mut rest, item.name.clone(), name_style);
    push(&mut spans, &mut rest, "  ".to_string(), Style::default());
    push(&mut spans, &mut rest, human_size(item.size), dim);
    push_review_badges(item, &mut spans, &mut rest, theme);
    if let Some(caption) = item.caption.as_deref().filter(|c| !c.is_empty()) {
        push(&mut spans, &mut rest, "  ".to_string(), Style::default());
        push(&mut spans, &mut rest, caption.to_string(), dim);
    }

    let line = Line::from(spans);
    if selected {
        line.style(Style::default().bg(theme.selected_bg))
    } else {
        line
    }
}

fn push_review_badges(
    item: &ShelfItem,
    spans: &mut Vec<Span<'static>>,
    rest: &mut usize,
    theme: &Theme,
) {
    let push = |spans: &mut Vec<Span<'static>>, rest: &mut usize, text: String, style: Style| {
        if *rest == 0 {
            return;
        }
        let text = crate::tui::ui::truncate_str(&text, *rest);
        *rest -= text.chars().count();
        spans.push(Span::styled(text, style));
    };
    if item.comment_count > 0 {
        let noun = if item.comment_count == 1 {
            "comment"
        } else {
            "comments"
        };
        push(spans, rest, "  ".to_string(), Style::default());
        push(
            spans,
            rest,
            format!("{} {noun}", item.comment_count),
            Style::default().fg(theme.header_color),
        );
    }
    if let Some((sign, word)) = decision_badge(item.decision.as_deref()) {
        let badge_style = if word == "approved" {
            Style::default()
                .fg(theme.success)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD)
        };
        push(spans, rest, "  ".to_string(), Style::default());
        push(spans, rest, format!("{sign} {word}"), badge_style);
    }
}

fn draw_shelf_detail(frame: &mut Frame, app: &App, theme: &Theme, area: Rect) {
    let Some(item) = app.selected_shelf_item() else {
        return;
    };
    let decision_text = match decision_badge(item.decision.as_deref()) {
        Some((sign, word)) => format!("{sign} {word}"),
        None => "no decision".to_string(),
    };
    let seen_text = if item.seen { "seen" } else { "unseen" };
    let title = format!(" {} — {decision_text} ({seen_text}) ", item.name);
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(theme.dim_text))
        .title(Span::styled(
            crate::tui::ui::truncate_str(&title, area.width as usize),
            Style::default()
                .fg(theme.header_color)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 {
        return;
    }

    let mut lines: Vec<Line<'static>> = Vec::new();
    let meta = match item.caption.as_deref().filter(|c| !c.is_empty()) {
        Some(cap) => format!("{} · {} · {cap}", item.from_label, item.mime),
        None => format!("{} · {}", item.from_label, item.mime),
    };
    lines.push(Line::from(Span::styled(
        meta,
        Style::default().fg(theme.dim_text),
    )));

    let comments = app.selected_shelf_comments();
    if comments.is_empty() {
        lines.push(Line::from(Span::styled(
            "No comments yet — press c to comment or r to request changes.",
            Style::default().fg(theme.dim_text),
        )));
    } else {
        for comment in comments {
            let mut prefix = comment_date(&comment.created_at);
            if let Some(sec) = comment.media_sec {
                prefix.push_str(&format!(" [{}]", format_shelf_timestamp(sec)));
            }
            let mut body_lines = comment.body.lines();
            if let Some(first) = body_lines.next() {
                lines.push(Line::from(vec![
                    Span::styled(
                        format!("{prefix}  "),
                        Style::default().fg(theme.header_color),
                    ),
                    Span::styled(first.to_string(), Style::default().fg(theme.text_primary)),
                ]));
            } else {
                lines.push(Line::from(Span::styled(
                    prefix,
                    Style::default().fg(theme.header_color),
                )));
            }
            for cont in body_lines {
                lines.push(Line::from(Span::styled(
                    format!("  {cont}"),
                    Style::default().fg(theme.text_primary),
                )));
            }
        }
    }
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_action_bar(frame: &mut Frame, app: &mut App, theme: &Theme, area: Rect) {
    const ACTIONS: &[(ShelfMouseAction, &str)] = &[
        (ShelfMouseAction::Open, "[Enter]open"),
        (ShelfMouseAction::Approve, "[a]approve"),
        (ShelfMouseAction::Changes, "[r]changes"),
        (ShelfMouseAction::Comment, "[c]comment"),
        (ShelfMouseAction::Mark, "[m]mark"),
        (ShelfMouseAction::MarkSession, "[A]session"),
        (ShelfMouseAction::Delete, "[d]del"),
        (ShelfMouseAction::CopyPath, "[Y]copy"),
    ];
    let mut x = area.x;
    for &(action, label) in ACTIONS {
        let w = label.chars().count() as u16;
        if x + w > area.x + area.width {
            break;
        }
        let rect = Rect::new(x, area.y, w, 1);
        frame.render_widget(
            Paragraph::new(Span::styled(label, Style::default().fg(theme.dim_text))),
            rect,
        );
        app.hub.shelf.action_rects.push((action, rect));
        x += w + 1;
    }
}

/// The delete confirmation line pinned to the tab's last row.
fn draw_delete_confirm(frame: &mut Frame, app: &mut App, theme: &Theme, area: Rect) {
    let marked_count = app
        .hub
        .shelf
        .items
        .iter()
        .filter(|item| app.hub.shelf.marked.contains(&item.file_id))
        .count();
    let text = if marked_count == 0 {
        let Some(item) = app.selected_shelf_item() else {
            return;
        };
        format!("Delete {}?  y = confirm  n = cancel", item.name)
    } else {
        let noun = if marked_count == 1 { "file" } else { "files" };
        format!("Delete {marked_count} {noun}?  y = confirm  n = cancel")
    };
    draw_confirm_line(frame, app, theme, area, &text);
}

/// The approve confirmation line pinned to the tab's last row.
fn draw_approve_confirm(frame: &mut Frame, app: &mut App, theme: &Theme, area: Rect) {
    let Some(item) = app.selected_shelf_item() else {
        return;
    };
    let text = format!("Approve {}?  y = confirm  n = cancel", item.name);
    draw_confirm_line(frame, app, theme, area, &text);
}

fn draw_confirm_line(frame: &mut Frame, app: &mut App, theme: &Theme, area: Rect, text: &str) {
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            crate::tui::ui::truncate_str(text, area.width as usize),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        ))),
        area,
    );
    if let Some(byte) = text.find("y = confirm") {
        let x = area.x + text[..byte].chars().count() as u16;
        let w = "y = confirm".chars().count() as u16;
        if x + w <= area.x + area.width {
            app.hub
                .shelf
                .action_rects
                .push((ShelfMouseAction::ConfirmYes, Rect::new(x, area.y, w, 1)));
        }
    }
    if let Some(byte) = text.find("n = cancel") {
        let x = area.x + text[..byte].chars().count() as u16;
        let w = "n = cancel".chars().count() as u16;
        if x + w <= area.x + area.width {
            app.hub
                .shelf
                .action_rects
                .push((ShelfMouseAction::ConfirmNo, Rect::new(x, area.y, w, 1)));
        }
    }
}

fn draw_comment_box(frame: &mut Frame, app: &mut App, theme: &Theme, area: Rect) {
    let is_media = app
        .selected_shelf_item()
        .is_some_and(|item| is_media_mime(&item.mime));
    let Some(cbox) = app.hub.shelf.comment_box.clone() else {
        return;
    };
    let title = if cbox.decide_on_send {
        " Request changes (Ctrl+S send · Enter newline · Esc cancel) "
    } else {
        " Comment (Ctrl+S send · Enter newline · Esc cancel) "
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.header_color))
        .title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 {
        return;
    }

    let time_rows = if is_media { 1 } else { 0 };
    let err_rows = if cbox.err.is_some() { 1 } else { 0 };
    let [time_area, body_area, err_area, footer_area] = Layout::vertical([
        Constraint::Length(time_rows),
        Constraint::Min(1),
        Constraint::Length(err_rows),
        Constraint::Length(1),
    ])
    .areas(inner);

    if is_media {
        let prefix = if cbox.focus_time { "> " } else { "  " };
        let style = if cbox.focus_time {
            Style::default().fg(theme.accent_fg).bg(theme.header_color)
        } else {
            Style::default().fg(theme.text_primary)
        };
        let line = Line::from(vec![
            Span::styled(
                format!("{prefix}Time (ss|m:ss|h:mm:ss, Tab): "),
                Style::default().fg(theme.dim_text),
            ),
            Span::styled(cbox.media_time.clone(), style),
        ]);
        frame.render_widget(Paragraph::new(line), time_area);
        app.hub
            .shelf
            .action_rects
            .push((ShelfMouseAction::CommentTime, time_area));
    }

    let body_text = if cbox.buf.is_empty() && !cbox.focus_time {
        Span::styled("Write a comment…", Style::default().fg(theme.dim_text))
    } else {
        Span::styled(cbox.buf.clone(), Style::default().fg(theme.text_primary))
    };
    let body_lines: Vec<Line<'static>> = if cbox.buf.is_empty() {
        vec![Line::from(body_text)]
    } else {
        cbox.buf
            .split('\n')
            .map(|l| {
                Line::from(Span::styled(
                    l.to_string(),
                    Style::default().fg(theme.text_primary),
                ))
            })
            .collect()
    };
    let visible = body_area.height as usize;
    let skip = body_lines.len().saturating_sub(visible);
    let shown: Vec<Line<'static>> = body_lines.into_iter().skip(skip).collect();
    frame.render_widget(Paragraph::new(shown), body_area);
    app.hub
        .shelf
        .action_rects
        .push((ShelfMouseAction::CommentBody, body_area));

    if let Some(err) = cbox.err.as_deref() {
        frame.render_widget(
            Paragraph::new(Span::styled(err, Style::default().fg(theme.error))),
            err_area,
        );
    }
    draw_comment_footer(frame, app, theme, footer_area);
}

fn draw_comment_footer(frame: &mut Frame, app: &mut App, theme: &Theme, footer_area: Rect) {
    let send = "[Ctrl+S send]";
    let cancel = "[Esc cancel]";
    let send_w = send.chars().count() as u16;
    let cancel_w = cancel.chars().count() as u16;
    if footer_area.width >= send_w {
        let rect = Rect::new(footer_area.x, footer_area.y, send_w, 1);
        frame.render_widget(
            Paragraph::new(Span::styled(send, Style::default().fg(theme.success))),
            rect,
        );
        app.hub
            .shelf
            .action_rects
            .push((ShelfMouseAction::CommentSend, rect));
    }
    let cx = footer_area.x + send_w + 2;
    if cx + cancel_w <= footer_area.x + footer_area.width {
        let rect = Rect::new(cx, footer_area.y, cancel_w, 1);
        frame.render_widget(
            Paragraph::new(Span::styled(cancel, Style::default().fg(theme.dim_text))),
            rect,
        );
        app.hub
            .shelf
            .action_rects
            .push((ShelfMouseAction::CommentCancel, rect));
    }
}

/// `created_at` as `HH:MM`, falling back to the raw string when it does not
/// parse as RFC3339. Shared with the Remote tab's device rows.
pub(super) fn shelf_time(created_at: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(created_at)
        .map(|dt| dt.format("%H:%M").to_string())
        .unwrap_or_else(|_| created_at.to_string())
}

/// Bytes as `B` / `KiB` / `MiB`. Shared with the prompt builder's
/// attachment chips.
pub(crate) fn human_size(bytes: i64) -> String {
    let bytes = bytes.max(0) as f64;
    if bytes < 1024.0 {
        format!("{bytes:.0} B")
    } else if bytes < 1024.0 * 1024.0 {
        format!("{:.1} KiB", bytes / 1024.0)
    } else {
        format!("{:.1} MiB", bytes / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
#[path = "hub_shelf_tests.rs"]
mod tests;
