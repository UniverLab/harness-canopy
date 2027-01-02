//! The held-size view: a session at the remote device's size, cropped to the
//! panel, following the cursor, with a notice naming the holder.

use super::remote_window::{crop_snapshot, draw_remote_held, notice_text, window_origin};
use crate::tui::agent::screen::VtCell;
use crate::tui::agent::ScreenSnapshot;
use crate::tui::app::types::App;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::Terminal;
use std::sync::Arc;

/// A `cols` x `rows` snapshot whose cell (row, col) reads the letter for
/// `col + row`, so a window's first column *and* first row are visible in
/// the output: the top-left cell names the window's origin.
fn lettered_snapshot(cols: u16, rows: u16, cursor: (u16, u16)) -> ScreenSnapshot {
    let cells = (0..rows)
        .map(|row| {
            (0..cols)
                .map(|col| {
                    Some(VtCell {
                        ch: char::from(b'A' + ((col + row) % 26) as u8).to_string(),
                        fg: Color::White,
                        bg: Color::Black,
                        bold: false,
                        underline: false,
                        inverse: false,
                        wide_continuation: false,
                    })
                })
                .collect()
        })
        .collect();
    ScreenSnapshot {
        cells,
        cursor_row: cursor.0,
        cursor_col: cursor.1,
        scrolled: false,
    }
}

fn test_app() -> App {
    let path = crate::test_support::temp_db_path();
    let db = Arc::new(crate::db::Database::new(&path).unwrap());
    let data_dir = tempfile::tempdir().unwrap();
    App::new(
        db,
        data_dir.path(),
        &crate::domain::canopy_config::CanopyConfig::default(),
    )
    .unwrap()
}

/// Draw `snap` as a held size into a `width` x `height` panel.
fn draw_held(
    snap: &ScreenSnapshot,
    name: Option<&str>,
    width: u16,
    height: u16,
) -> Terminal<TestBackend> {
    let app = test_app();
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| {
            let area = Rect::new(0, 0, width, height);
            draw_remote_held(frame, area, snap, name, &app, true);
        })
        .unwrap();
    terminal
}

fn row_text(terminal: &Terminal<TestBackend>, y: u16) -> String {
    let buffer = terminal.backend().buffer();
    (0..buffer.area.width)
        .map(|x| buffer[(x, y)].symbol().to_string())
        .collect()
}

#[test]
fn window_follows_the_cursor_to_the_far_right() {
    // 120 columns in a 65-column panel, cursor on the last column.
    let origin = window_origin(119, 120, 65);
    assert_eq!(origin, 55, "the window ends just past the cursor");
    assert!((119 - origin) < 65, "the cursor cell is inside the window");
}

#[test]
fn window_follows_the_cursor_to_the_bottom() {
    assert_eq!(window_origin(29, 30, 19), 11);
    assert_eq!(window_origin(0, 30, 19), 0, "the top stays at the top");
}

#[test]
fn a_screen_that_fits_is_never_offset() {
    assert_eq!(window_origin(10, 40, 65), 0);
    assert_eq!(window_origin(3, 30, 20), 0);
}

#[test]
fn crop_moves_the_cursor_with_the_window() {
    let snap = lettered_snapshot(120, 30, (29, 119));
    let window = crop_snapshot(&snap, 55, 11, 65, 19);
    assert_eq!(window.cells.len(), 19);
    assert_eq!(window.cells[0].len(), 65);
    assert_eq!((window.cursor_row, window.cursor_col), (18, 64));
    let first = window.cells[0][0].as_ref().expect("cell");
    assert_eq!(
        first.ch, "O",
        "row 11, column 55 is the window's first cell"
    );
}

#[test]
fn a_wider_remote_size_is_drawn_whole_and_the_window_follows_the_cursor() {
    let snap = lettered_snapshot(120, 30, (29, 119));
    let mut terminal = draw_held(&snap, Some("laptop"), 65, 20);

    // Row 0 is snapshot row 11, column 55 onward: no wrapped line, and
    // the window followed the cursor down as well as right.
    let first_row = row_text(&terminal, 0);
    assert!(
        first_row.starts_with("OPQRSTU"),
        "row 0 starts at row 11, column 55: {first_row:?}"
    );
    let second_row = row_text(&terminal, 1);
    assert!(
        second_row.starts_with("PQRSTUV"),
        "row 1 is snapshot row 12: {second_row:?}"
    );
    // The bottom row is the notice; the screen rows sit above it.
    let notice = row_text(&terminal, 19);
    assert!(notice.contains("size held by laptop"), "{notice:?}");
    // The cursor (row 29, col 119) lands at window cell (18, 64).
    let cursor = terminal.get_cursor_position().expect("cursor");
    assert_eq!((cursor.x, cursor.y), (64, 18));
}

#[test]
fn a_narrower_remote_size_leaves_the_rest_of_the_panel_blank() {
    let snap = lettered_snapshot(40, 20, (0, 0));
    let terminal = draw_held(&snap, None, 65, 20);
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(0, 0)].symbol(), "A");
    assert_eq!(buffer[(39, 0)].symbol(), "N", "column 39 is the last one");
    assert_eq!(buffer[(50, 0)].symbol(), " ", "past the PTY's columns");
    assert_eq!(buffer[(50, 10)].symbol(), " ");
    // The screen above is intact, and the last row still names the holder.
    assert_eq!(row_text(&terminal, 0).chars().count(), 65);
    assert!(row_text(&terminal, 0).starts_with("ABCDEF"));
    let notice = row_text(&terminal, 19);
    assert!(
        notice.contains("size held by a remote device"),
        "{notice:?}"
    );
}

#[test]
fn the_notice_names_the_holder_or_falls_back_to_a_generic_name() {
    assert!(notice_text(Some("laptop")).contains("size held by laptop"));
    assert!(notice_text(None).contains("size held by a remote device"));
    assert!(notice_text(Some("laptop")).contains("type here to take it back"));
}

#[test]
fn a_local_size_renders_exactly_like_a_plain_snapshot() {
    use crate::tui::agent::InteractiveAgent;
    let mut app = test_app();
    let mut agent = InteractiveAgent::spawn_terminal(
        "cat",
        "/tmp",
        80,
        24,
        Some("local-renders-plain"),
        &[],
        Color::White,
    )
    .expect("spawn cat as a stand-in session");
    agent.warp_mode = false;
    agent
        .vt
        .lock()
        .unwrap()
        .process(b"hello remote\r\nsecond line\r\n");
    app.terminal_agents.push(agent);

    // The focused panel while the TUI owns the size ...
    let mut panel = Terminal::new(TestBackend::new(65, 20)).unwrap();
    panel
        .draw(|frame| {
            let area = Rect::new(0, 0, 65, 20);
            super::draw_focused_terminal_panel(frame, area, &mut app, 0);
        })
        .unwrap();
    // ... must match a plain snapshot render cell for cell.
    let snap = app.terminal_agents[0].screen_snapshot().expect("snapshot");
    let mut plain = Terminal::new(TestBackend::new(65, 20)).unwrap();
    plain
        .draw(|frame| {
            let area = Rect::new(0, 0, 65, 20);
            super::render_snapshot(frame, area, &snap, &app, false, true, None);
        })
        .unwrap();
    assert_eq!(
        panel.backend().buffer(),
        plain.backend().buffer(),
        "local size renders exactly as before"
    );
    assert!(row_text(&panel, 0).starts_with("hello remote"));
    assert!(
        !row_text(&panel, 19).contains("size held by"),
        "no notice when the size is local"
    );
    app.terminal_agents[0].kill();
}
