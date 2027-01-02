//! Drawing a session whose size a remote device holds. The PTY keeps the
//! device's columns and rows, so the snapshot is that size; the panel shows
//! the window of it that fits, following the cursor, and says who holds the
//! size on its last row. Output is never reinterpreted at another width.

use crate::tui::agent::screen::VtCell;
use crate::tui::agent::ScreenSnapshot;
use crate::tui::app::types::App;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

/// Name shown when the holding device has no label.
const UNNAMED_DEVICE: &str = "a remote device";

/// First visible column (or row) of a `full`-long screen shown in a
/// `view`-long window, so that `cursor` is inside it. A screen that fits is
/// never offset; otherwise the window ends just past the cursor, clamped so
/// it never runs off the far edge.
pub(crate) fn window_origin(cursor: u16, full: u16, view: u16) -> u16 {
    if full <= view {
        return 0;
    }
    let past_cursor = (cursor + 1).saturating_sub(view);
    past_cursor.min(full - view)
}

/// Copy a `w` x `h` window of `snap` starting at (`x`, `y`). Cells past the
/// snapshot's edge are blank; the cursor moves with the window.
pub(crate) fn crop_snapshot(
    snap: &ScreenSnapshot,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
) -> ScreenSnapshot {
    let cells = (y..y.saturating_add(h))
        .map(|row| {
            let source = snap.cells.get(row as usize);
            (x..x.saturating_add(w))
                .map(|col| {
                    source
                        .and_then(|cells| cells.get(col as usize))
                        .and_then(|cell| cell.as_ref())
                        .map(copy_cell)
                })
                .collect()
        })
        .collect();
    ScreenSnapshot {
        cells,
        cursor_row: snap.cursor_row.saturating_sub(y),
        cursor_col: snap.cursor_col.saturating_sub(x),
        scrolled: snap.scrolled,
    }
}

/// `VtCell` is not `Clone`; copy every field.
fn copy_cell(cell: &VtCell) -> VtCell {
    VtCell {
        ch: cell.ch.clone(),
        fg: cell.fg,
        bg: cell.bg,
        bold: cell.bold,
        underline: cell.underline,
        inverse: cell.inverse,
        wide_continuation: cell.wide_continuation,
    }
}

/// The notice on the panel's last row: who holds the size and how to take
/// it back.
pub(crate) fn notice_text(name: Option<&str>) -> String {
    format!(
        " size held by {} \u{b7} type here to take it back",
        name.unwrap_or(UNNAMED_DEVICE)
    )
}

/// Draw a session at the PTY's own size, showing the window of it that fits
/// `area` above a one-line notice naming the holder. The window follows the
/// cursor; a scrolled screen shows its top. `show_cursor` places the cursor
/// inside the window.
pub(crate) fn draw_remote_held(
    frame: &mut Frame,
    area: Rect,
    snap: &ScreenSnapshot,
    name: Option<&str>,
    app: &App,
    show_cursor: bool,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let view_h = area.height.saturating_sub(1);
    let full_cols = snap.cells.first().map_or(0, Vec::len) as u16;
    let full_rows = snap.cells.len() as u16;
    let x = window_origin(snap.cursor_col, full_cols, area.width);
    let y = if snap.scrolled {
        0
    } else {
        window_origin(snap.cursor_row, full_rows, view_h)
    };
    let window = crop_snapshot(snap, x, y, area.width, view_h);
    let view = Rect::new(area.x, area.y, area.width, view_h);
    super::render_snapshot(frame, view, &window, app, false, show_cursor, None);

    let notice_area = Rect::new(area.x, area.y + view_h, area.width, 1);
    let notice = Paragraph::new(notice_text(name))
        .style(Style::default().fg(Color::Black).bg(Color::Yellow));
    frame.render_widget(notice, notice_area);
}
