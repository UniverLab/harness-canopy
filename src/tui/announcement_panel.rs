//! The announcement panel: the announcements waiting for the person, shown as
//! one list centered over the screen until they close it with Enter or Esc.
//!
//! The list arrives through the snapshot worker, so the draw path never reads
//! the database. Closing the panel is the one write, made on the key press.

use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::application::ports::StateRepository;
use crate::domain::announcement_inbox::{self as inbox, Announcement};
use crate::tui::app::types::App;
use crate::tui::ui::theme::Theme;

const PANEL_WIDTH: u16 = 64;
const MIN_WIDTH: u16 = 24;
const MIN_HEIGHT: u16 = 6;

/// Enter or Esc closes the panel; any other key passes through so the work
/// underneath keeps every key. Returns whether the key was used.
pub(crate) fn handle_key(app: &mut App, code: KeyCode) -> bool {
    is_close_key(code) && close_panel(&mut app.announcements, app.db.as_ref())
}

fn is_close_key(code: KeyCode) -> bool {
    matches!(code, KeyCode::Enter | KeyCode::Esc)
}

/// Remove the listed announcements from the stored pending list and empty the
/// panel. Returns false, consuming nothing, when no announcement is listed.
fn close_panel(items: &mut Vec<Announcement>, store: &dyn StateRepository) -> bool {
    if items.is_empty() {
        return false;
    }
    let shown: Vec<String> = items.iter().map(|item| item.id.clone()).collect();
    if let Err(error) = inbox::dismiss(store, &shown) {
        tracing::warn!("Announcements could not be cleared ({error}); they may show again");
    }
    items.clear();
    true
}

/// Draw the centered panel over the screen when announcements are waiting.
pub(crate) fn draw(frame: &mut Frame, app: &App, theme: &Theme) {
    if app.announcements.is_empty() {
        return;
    }
    let Some(area) = panel_area(frame.area()) else {
        return;
    };
    frame.render_widget(Clear, area);
    let block = Block::default()
        .title(" Announcements · Enter closes ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.header_color))
        .style(Style::default().bg(theme.dialog_bg).fg(theme.text_primary));
    let paragraph = Paragraph::new(announcement_lines(&app.announcements, theme))
        .block(block)
        .wrap(Wrap { trim: true });
    frame.render_widget(paragraph, area);
}

/// The centered rectangle for the panel: narrow, and at most half the screen
/// tall. `None` when the screen is too small to hold a readable panel.
fn panel_area(screen: Rect) -> Option<Rect> {
    let width = PANEL_WIDTH.min(screen.width.saturating_sub(2));
    let height = (screen.height / 2)
        .max(MIN_HEIGHT)
        .min(screen.height.saturating_sub(2));
    if width < MIN_WIDTH || height < MIN_HEIGHT {
        return None;
    }
    Some(Rect::new(
        screen.x + (screen.width - width) / 2,
        screen.y + (screen.height - height) / 2,
        width,
        height,
    ))
}

/// Title, body and a blank separator for each announcement, oldest first.
fn announcement_lines(items: &[Announcement], theme: &Theme) -> Vec<Line<'static>> {
    let title_style = Style::default()
        .fg(theme.header_color)
        .add_modifier(Modifier::BOLD);
    items
        .iter()
        .flat_map(|item| {
            [
                Line::from(Span::styled(item.title.clone(), title_style)),
                Line::from(item.body.clone()),
                Line::from(""),
            ]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use tempfile::tempdir;

    fn test_db() -> (tempfile::TempDir, Database) {
        let dir = tempdir().unwrap();
        let db = Database::new(&dir.path().join("test.db")).unwrap();
        (dir, db)
    }

    #[test]
    fn panel_is_centered_and_inside_the_screen() {
        let screen = Rect::new(0, 0, 120, 40);
        let area = panel_area(screen).expect("panel fits");
        let left = area.x;
        let right = screen.width - area.x - area.width;
        assert!(left.abs_diff(right) <= 1, "centered horizontally");
        assert!(area.y > 0 && area.y + area.height < screen.height);
        assert!(area.height <= screen.height / 2, "at most half the height");
    }

    #[test]
    fn panel_is_not_drawn_on_a_screen_too_small_to_read() {
        assert!(panel_area(Rect::new(0, 0, 20, 40)).is_none());
        assert!(panel_area(Rect::new(0, 0, 120, 7)).is_none());
    }

    #[test]
    fn only_enter_and_esc_close_the_panel() {
        assert!(is_close_key(KeyCode::Enter));
        assert!(is_close_key(KeyCode::Esc));
        assert!(!is_close_key(KeyCode::Char('q')));
    }

    #[test]
    fn closing_empties_the_panel_and_the_stored_list() {
        let (_dir, db) = test_db();
        let mut items = vec![
            Announcement::sanitized("a", "A", "first"),
            Announcement::sanitized("b", "B", "second"),
        ];
        inbox::save(&db, &items).unwrap();

        assert!(close_panel(&mut items, &db));

        assert!(items.is_empty());
        assert!(inbox::load(&db).is_empty());
    }

    #[test]
    fn closing_an_empty_panel_consumes_nothing() {
        let (_dir, db) = test_db();
        let mut items: Vec<Announcement> = Vec::new();
        assert!(!close_panel(&mut items, &db));
    }
}
