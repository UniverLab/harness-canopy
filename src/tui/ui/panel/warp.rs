use crate::tui::app::types::App;
use crate::tui::terminal_history::SessionHistory;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

fn ghost_for(
    histories: &std::collections::HashMap<String, SessionHistory>,
    session_name: &str,
    input: &str,
) -> Option<String> {
    histories
        .get(session_name)
        .and_then(|h| h.ghost_suggestion(input))
        .map(str::to_string)
}

/// Hard cap so the input box never eats the whole panel.
const MAX_HEIGHT: u16 = 8;

/// Columns a character takes on screen. Combining marks, joiners and
/// variation selectors take none; wide characters and emoji take two.
fn char_columns(ch: char) -> usize {
    UnicodeWidthChar::width(ch).unwrap_or(0)
}

/// Split `text` into visual rows at `width` display columns. Breaks at explicit
/// `\n` and hard-wraps whichever segment overflows `width`. A character never
/// starts a row unless it takes a column, and a wide character is never split
/// between two rows. When the text ends exactly on the last column, one empty
/// row follows so the cursor has a place to sit. Byte ranges are exact slices
/// of `text`, so no content is rewritten.
pub(crate) fn wrap_offsets(text: &str, width: usize) -> Vec<(usize, usize)> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut seg_start = 0usize;
    let bytes_len = text.len();
    let mut ends_full = false;

    for segment in text.split('\n') {
        let seg_len = segment.len();
        ends_full = false;
        if segment.is_empty() {
            lines.push((seg_start, seg_start));
        } else {
            let mut line_start = seg_start;
            let mut col = 0usize;
            for (i, ch) in segment.char_indices() {
                let cols = char_columns(ch);
                if cols > 0 && col > 0 && col + cols > width {
                    lines.push((line_start, seg_start + i));
                    line_start = seg_start + i;
                    col = 0;
                }
                col += cols;
            }
            lines.push((line_start, seg_start + seg_len));
            ends_full = col == width;
        }
        seg_start += seg_len;
        if seg_start < bytes_len {
            seg_start += 1; // skip the '\n' separator
        }
    }

    if ends_full {
        lines.push((bytes_len, bytes_len));
    }
    lines
}

/// The text width left for the command once the prompt is drawn. This is the
/// only wrap width: sizing and drawing both use it, so they always agree.
pub(crate) fn content_width(box_width: u16, prompt: &str) -> usize {
    (box_width as usize)
        .saturating_sub(UnicodeWidthStr::width(prompt))
        .max(1)
}

/// Height (rows) the warp input box needs to show `text` in a box `box_width`
/// columns wide: one row per wrapped line, at least 1, capped at `MAX_HEIGHT`.
pub(crate) fn box_height(text: &str, box_width: u16, cwd: &str) -> u16 {
    let prompt = warp_prompt(cwd, box_width);
    let width = content_width(box_width, &prompt);
    let total_lines = wrap_offsets(text, width).len() as u16;
    total_lines.clamp(1, MAX_HEIGHT)
}

/// Map a byte cursor position to (wrapped line index, display column) using the
/// same offsets `wrap_offsets` produced, so rendering and cursor placement never
/// disagree.
fn cursor_line_col(offsets: &[(usize, usize)], text: &str, cursor_pos: usize) -> (usize, usize) {
    let mut best = 0;
    for (idx, &(start, _end)) in offsets.iter().enumerate() {
        if start <= cursor_pos {
            best = idx;
        } else {
            break;
        }
    }
    let (start, _) = offsets[best];
    let col = UnicodeWidthStr::width(&text[start..cursor_pos.max(start)]);
    (best, col)
}

/// The prompt shown before the command: the compact cwd and a chevron. When
/// the prompt would take more than half of the box, the path is shortened from
/// the left to `…/<last folder>`, and then that folder loses characters from its
/// left until the prompt fits.
pub(crate) fn warp_prompt(cwd: &str, box_width: u16) -> String {
    let limit = box_width as usize / 2;
    let full = format!("{} ❯ ", compact_cwd(cwd));
    if UnicodeWidthStr::width(full.as_str()) <= limit {
        return full;
    }
    let last = cwd.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let mut tail = last.to_string();
    loop {
        let prompt = format!("…/{tail} ❯ ");
        if UnicodeWidthStr::width(prompt.as_str()) <= limit || tail.is_empty() {
            return prompt;
        }
        tail = tail.chars().skip(1).collect();
    }
}

pub fn draw_warp_input_box(frame: &mut Frame, area: Rect, app: &App, idx: usize) {
    let Some(agent) = app.terminal_agents.get(idx) else {
        return;
    };

    let raw_input_text = agent
        .input_buffer
        .lock()
        .map(|b| b.clone())
        .unwrap_or_default();
    let sensitive_input = agent.is_sensitive_input_active();
    let input_text = if sensitive_input {
        String::new()
    } else {
        raw_input_text
    };
    let cursor_pos = agent.warp_cursor.min(input_text.len());

    let accent = agent.accent_color;
    // Borderless: the box has the terminal's own background, like the output
    // above it. The split layout reserves exactly the wrapped rows.
    let inner = area;

    if inner.height == 0 || inner.width < 4 {
        return;
    }
    fill_box_background(frame.buffer_mut(), inner);

    // Prompt indicator: compact cwd + chevron. Continuation lines are
    // indented by the same width so wrapped/typed text stays aligned.
    let prompt = warp_prompt(&agent.working_dir, inner.width);
    let prompt_len = UnicodeWidthStr::width(prompt.as_str()) as u16;
    let indent = " ".repeat(prompt_len as usize);
    let text_width = content_width(inner.width, &prompt);

    if sensitive_input {
        draw_warp_hidden_input(frame, inner, &prompt, prompt_len, accent);
        return;
    }

    if input_text.is_empty() {
        draw_warp_placeholder(frame, inner, &prompt, prompt_len, accent);
        return;
    }

    let offsets = wrap_offsets(&input_text, text_width);
    let (cursor_line, cursor_col) = cursor_line_col(&offsets, &input_text, cursor_pos);

    // Vertical scroll: keep the cursor's row visible within inner.height rows.
    let visible_rows = inner.height as usize;
    let scroll_start = warp_scroll_start(&offsets, cursor_line, visible_rows);

    let ghost = if cursor_pos == input_text.len() {
        ghost_for(&app.terminal_histories, &agent.name, &input_text)
    } else {
        None
    };

    let ctx = WarpInputCtx {
        input_text: &input_text,
        offsets: &offsets,
        prompt: &prompt,
        prompt_len,
        indent: &indent,
        inner_width: inner.width,
        accent,
    };
    let lines = warp_input_lines(&ctx, scroll_start, visible_rows, ghost.as_deref());
    frame.render_widget(Paragraph::new(lines), inner);

    if cursor_line >= scroll_start && cursor_line < scroll_start + visible_rows {
        let row_on_screen = (cursor_line - scroll_start) as u16;
        let col_prefix = if cursor_line == 0 {
            prompt_len
        } else {
            indent.chars().count() as u16
        };
        let cx = inner.x + col_prefix + cursor_col as u16;
        let cy = inner.y + row_on_screen;
        if cx < inner.x + inner.width && cy < inner.y + inner.height {
            frame.set_cursor_position((cx, cy));
        }
    }
}

/// Paint the box with the background the output's cells use (the terminal's
/// default, `Color::Reset`). Without it the box keeps whatever the frame holds
/// under it, which is a different colour from the output above in some themes.
pub(crate) fn fill_box_background(buf: &mut Buffer, area: Rect) {
    buf.set_style(area, Style::default().bg(Color::Reset));
}

/// Text spans use the terminal's own background; only the foreground
/// carries the prompt/text/placeholder colors.
fn warp_prompt_style(fg: Color, bold: bool) -> Style {
    let mut s = Style::default().fg(fg);
    if bold {
        s = s.add_modifier(Modifier::BOLD);
    }
    s
}

/// Draw the `[hidden input]` field shown while a sensitive prompt is active.
fn draw_warp_hidden_input(
    frame: &mut Frame,
    inner: Rect,
    prompt: &str,
    prompt_len: u16,
    accent: Color,
) {
    let line = Line::from(vec![
        Span::styled(prompt, warp_prompt_style(accent, true)),
        Span::styled(
            "[hidden input]",
            warp_prompt_style(Color::Rgb(180, 180, 120), false),
        ),
    ]);
    frame.render_widget(Paragraph::new(line), inner);
    let cx = inner.x + prompt_len;
    if cx < inner.x + inner.width {
        frame.set_cursor_position((cx, inner.y));
    }
}

/// Draw the `type a command…` placeholder shown for an empty buffer.
fn draw_warp_placeholder(
    frame: &mut Frame,
    inner: Rect,
    prompt: &str,
    prompt_len: u16,
    accent: Color,
) {
    let line = Line::from(vec![
        Span::styled(prompt, warp_prompt_style(accent, true)),
        Span::styled(
            "type a command…",
            warp_prompt_style(Color::Rgb(80, 80, 100), false),
        ),
    ]);
    frame.render_widget(Paragraph::new(line), inner);
    let cx = inner.x + prompt_len;
    if cx < inner.x + inner.width {
        frame.set_cursor_position((cx, inner.y));
    }
}

/// First wrapped row to display so the cursor's row stays on screen.
fn warp_scroll_start(offsets: &[(usize, usize)], cursor_line: usize, visible_rows: usize) -> usize {
    if offsets.len() > visible_rows {
        cursor_line
            .saturating_sub(visible_rows.saturating_sub(1))
            .min(offsets.len() - visible_rows)
    } else {
        0
    }
}

/// Borrowed values shared by the wrapped-input line builders.
struct WarpInputCtx<'a> {
    input_text: &'a str,
    offsets: &'a [(usize, usize)],
    prompt: &'a str,
    prompt_len: u16,
    indent: &'a str,
    inner_width: u16,
    accent: Color,
}

/// Build the visible wrapped rows, prompt/indent/text plus any ghost suffix.
fn warp_input_lines(
    ctx: &WarpInputCtx,
    scroll_start: usize,
    visible_rows: usize,
    ghost: Option<&str>,
) -> Vec<Line<'static>> {
    let mut lines: Vec<Line> = Vec::new();
    for (row_idx, &(start, end)) in ctx
        .offsets
        .iter()
        .enumerate()
        .skip(scroll_start)
        .take(visible_rows)
    {
        let text_slice = &ctx.input_text[start..end];
        let mut spans = if row_idx == 0 {
            vec![Span::styled(
                ctx.prompt.to_string(),
                warp_prompt_style(ctx.accent, true),
            )]
        } else {
            vec![Span::styled(
                ctx.indent.to_string(),
                warp_prompt_style(Color::Reset, false),
            )]
        };
        spans.push(Span::styled(
            text_slice.to_string(),
            warp_prompt_style(Color::White, false),
        ));
        spans.extend(warp_ghost_spans(
            ctx,
            row_idx,
            ctx.offsets.len(),
            text_slice,
            ghost,
        ));

        lines.push(Line::from(spans));
    }
    lines
}

/// Inline ghost-text suggestion on the last visual row, only when the
/// cursor sits at the very end of the buffer — otherwise accepting it
/// would interleave with the current cursor position, which is surprising.
fn warp_ghost_spans(
    ctx: &WarpInputCtx,
    row_idx: usize,
    offsets_len: usize,
    text_slice: &str,
    ghost: Option<&str>,
) -> Vec<Span<'static>> {
    if row_idx != offsets_len - 1 {
        return Vec::new();
    }
    let Some(ghost) = ghost else {
        return Vec::new();
    };
    let suffix = &ghost[ctx.input_text.len()..];
    if suffix.is_empty() {
        return Vec::new();
    }
    let used_prefix = if row_idx == 0 {
        ctx.prompt_len as usize
    } else {
        ctx.indent.chars().count()
    };
    let used = used_prefix + UnicodeWidthStr::width(text_slice);
    let max_suffix = (ctx.inner_width as usize).saturating_sub(used);
    let mut visible_suffix = String::new();
    let mut taken = 0usize;
    for ch in suffix.chars() {
        taken += char_columns(ch);
        if taken > max_suffix {
            break;
        }
        visible_suffix.push(ch);
    }
    if visible_suffix.is_empty() {
        return Vec::new();
    }
    vec![Span::styled(
        visible_suffix,
        warp_prompt_style(Color::Rgb(110, 110, 130), false).add_modifier(Modifier::ITALIC),
    )]
}

pub fn render_command_chips(frame: &mut Frame, area: Rect, app: &App, session_name: &str) {
    let hist = match app.terminal_histories.get(session_name) {
        Some(h) if !h.commands.is_empty() => h,
        _ => return,
    };

    // Get last 5 unique commands, most recent first
    let mut recent: Vec<&str> = Vec::new();
    let mut sorted: Vec<&crate::tui::terminal_history::CommandEntry> =
        hist.commands.iter().collect();
    sorted.sort_by_key(|entry| std::cmp::Reverse(entry.last_run));
    for entry in &sorted {
        if !recent.contains(&entry.cmd.as_str()) {
            recent.push(&entry.cmd);
        }
        if recent.len() >= 5 {
            break;
        }
    }
    if recent.is_empty() {
        return;
    }

    // Build chip spans that fit in the available width
    let bar_y = area.y + area.height.saturating_sub(1);
    let max_w = area.width as usize;
    let mut spans: Vec<Span> = Vec::new();
    let mut used = 0;

    for cmd in &recent {
        let chip = format!(" ✓ {} ", cmd);
        let chip_len = chip.chars().count() + 1; // +1 for gap
        if used + chip_len > max_w {
            break;
        }
        spans.push(Span::styled(
            chip,
            Style::default()
                .fg(Color::Rgb(180, 220, 180))
                .bg(Color::Rgb(20, 40, 20)),
        ));
        spans.push(Span::raw(" "));
        used += chip_len;
    }

    if !spans.is_empty() {
        let bar = Paragraph::new(Line::from(spans));
        let bar_area = Rect::new(area.x, bar_y, area.width, 1);
        frame.render_widget(bar, bar_area);
    }
}

pub fn compact_cwd(cwd: &str) -> String {
    let mut path = cwd.to_string();

    // Replace home dir with ~
    if let Some(home) = dirs::home_dir() {
        let home_str = home.to_string_lossy();
        if let Some(rest) = path.strip_prefix(home_str.as_ref()) {
            path = format!("~{rest}");
        }
    }

    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 3 {
        return path;
    }

    // Show first + last segment with … in between
    let first = parts[0];
    let last = parts[parts.len() - 1];
    if first.starts_with('~') {
        format!("{first}/…/{last}")
    } else {
        format!("/{first}/…/{last}")
    }
}

#[cfg(test)]
mod tests {
    use super::{
        box_height, content_width, cursor_line_col, fill_box_background, warp_prompt, wrap_offsets,
    };
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use ratatui::style::Color;

    fn wrapped_text(text: &str, width: usize) -> Vec<&str> {
        wrap_offsets(text, width)
            .into_iter()
            .map(|(s, e)| &text[s..e])
            .collect()
    }

    #[test]
    fn wrap_offsets_hard_wraps_long_unbroken_text() {
        let text = "a".repeat(100);
        assert_eq!(
            wrapped_text(&text, 40),
            vec!["a".repeat(40), "a".repeat(40), "a".repeat(20)]
        );
    }

    #[test]
    fn wrap_offsets_preserves_exact_text_across_explicit_newlines() {
        let text = "cd  foo\nls -la";
        assert_eq!(wrapped_text(text, 40), vec!["cd  foo", "ls -la"]);
    }

    #[test]
    fn wrap_offsets_empty_text_is_single_empty_line() {
        assert_eq!(wrapped_text("", 40), vec![""]);
    }

    #[test]
    fn cursor_line_col_tracks_position_across_wrapped_lines() {
        let text = "a".repeat(100);
        let offsets = wrap_offsets(&text, 40);
        assert_eq!(cursor_line_col(&offsets, &text, 0), (0, 0));
        assert_eq!(cursor_line_col(&offsets, &text, 40), (1, 0));
        assert_eq!(cursor_line_col(&offsets, &text, 45), (1, 5));
        assert_eq!(cursor_line_col(&offsets, &text, 100), (2, 20));
    }

    #[test]
    fn input_height_matches_wrap_offsets_line_count() {
        let text = "a".repeat(200);
        let width = content_width(40, " ❯ ");
        let height = box_height(&text, 40, "");
        assert_eq!(wrap_offsets(&text, width).len(), 6);
        assert_eq!(height, 6); // one row per wrapped line, capped at MAX_HEIGHT
    }

    #[test]
    fn text_one_before_the_edge_is_one_row() {
        assert_eq!(wrapped_text(&"a".repeat(9), 10).len(), 1);
    }

    #[test]
    fn text_exactly_at_the_edge_opens_an_empty_row_for_the_cursor() {
        let text = "a".repeat(10);
        assert_eq!(wrapped_text(&text, 10), vec!["a".repeat(10).as_str(), ""]);
        let offsets = wrap_offsets(&text, 10);
        assert_eq!(cursor_line_col(&offsets, &text, 10), (1, 0));
    }

    #[test]
    fn text_one_past_the_edge_wraps_and_puts_the_cursor_on_row_two() {
        let text = "a".repeat(11);
        assert_eq!(wrapped_text(&text, 10), vec!["a".repeat(10).as_str(), "a"]);
        let offsets = wrap_offsets(&text, 10);
        assert_eq!(cursor_line_col(&offsets, &text, 11), (1, 1));
    }

    #[test]
    fn two_full_rows_and_one_char_make_three_rows() {
        let text = "a".repeat(21);
        assert_eq!(wrap_offsets(&text, 10).len(), 3);
    }

    #[test]
    fn wide_character_moves_to_the_next_row_when_one_column_is_left() {
        assert_eq!(wrapped_text("abcd中", 5), vec!["abcd", "中"]);
    }

    #[test]
    fn wide_characters_fill_rows_by_their_columns() {
        assert_eq!(wrapped_text("ab中中", 5), vec!["ab中", "中"]);
    }

    #[test]
    fn emoji_counts_two_columns_at_the_edge() {
        assert_eq!(wrapped_text("abc👍", 4), vec!["abc", "👍"]);
    }

    #[test]
    fn cursor_column_after_a_wide_character_counts_two() {
        let text = "中ab";
        let offsets = wrap_offsets(text, 10);
        assert_eq!(cursor_line_col(&offsets, text, 3), (0, 2));
    }

    #[test]
    fn combining_mark_stays_with_its_base_and_takes_no_column() {
        let text = "e\u{301}xxxxx";
        assert_eq!(wrapped_text(text, 4), vec!["e\u{301}xxx", "xx"]);
    }

    #[test]
    fn content_width_leaves_the_columns_after_the_prompt() {
        assert_eq!(content_width(40, " ❯ "), 37);
        assert_eq!(content_width(2, "abc"), 1);
    }

    #[test]
    fn short_cwd_keeps_the_whole_path_in_the_prompt() {
        assert_eq!(warp_prompt("/tmp/x", 80), "/tmp/x ❯ ");
    }

    #[test]
    fn long_cwd_is_shortened_from_the_left_to_half_the_box() {
        let prompt = warp_prompt("/home/user/projects/deep/really-long-folder-name", 30);
        assert!(prompt.starts_with("…/"), "{prompt}");
        assert!(prompt.ends_with("name ❯ "), "{prompt}");
        assert!(unicode_width::UnicodeWidthStr::width(prompt.as_str()) <= 15);
    }

    #[test]
    fn box_height_grows_at_the_prompt_adjusted_edge() {
        assert_eq!(box_height(&"a".repeat(36), 40, ""), 1);
        assert_eq!(box_height(&"a".repeat(37), 40, ""), 2);
    }

    #[test]
    fn box_background_matches_the_terminal_default_of_output_cells() {
        let area = Rect::new(0, 0, 6, 2);
        let mut buf = Buffer::empty(Rect::new(0, 0, 6, 3));
        buf.set_style(
            Rect::new(0, 0, 6, 3),
            ratatui::style::Style::default().bg(Color::Rgb(1, 2, 3)),
        );
        fill_box_background(&mut buf, area);
        assert_eq!(buf[(0, 0)].bg, Color::Reset);
        assert_eq!(buf[(5, 1)].bg, Color::Reset);
        assert_eq!(
            buf[(0, 2)].bg,
            Color::Rgb(1, 2, 3),
            "rows outside the box keep their colour"
        );
    }
}
