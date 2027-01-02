//! The announcement panel: the announcements waiting for the person, one at a
//! time, centered over the screen until they close it with Enter or Esc.
//!
//! Left and Right move between announcements, Up, Down, PageUp and PageDown
//! scroll a long body, `o` opens the link in the browser and `c` copies it.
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
use crate::shared::open::open_url;
use crate::tui::app::types::App;
use crate::tui::clipboard;
use crate::tui::link_copy;
use crate::tui::ui::theme::Theme;

const PANEL_WIDTH: u16 = 64;
const MIN_WIDTH: u16 = 24;
const MIN_HEIGHT: u16 = 6;
/// Lines moved by PageUp and PageDown.
const PAGE_LINES: i16 = 10;

/// Which announcement the panel shows and how far its body is scrolled.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AnnouncementView {
    pub index: usize,
    pub scroll: u16,
}

/// What `o` and `c` do with the shown announcement's link.
#[derive(Debug, PartialEq, Eq)]
enum LinkAction {
    Open,
    Copy,
}

/// Enter or Esc closes the panel; Left and Right, the scroll keys and `o`/`c`
/// work it; any other key passes through so the work underneath keeps it.
/// Returns whether the key was used.
pub(crate) fn handle_key(app: &mut App, code: KeyCode) -> bool {
    if app.announcements.is_empty() {
        return false;
    }
    if is_close_key(code) {
        let closed = close_panel(&mut app.announcements, app.db.as_ref());
        app.announcement_view = AnnouncementView::default();
        return closed;
    }
    navigate_key(app, code)
}

fn is_close_key(code: KeyCode) -> bool {
    matches!(code, KeyCode::Enter | KeyCode::Esc)
}

/// Move between announcements or scroll the body; `o` and `c` act on the link.
fn navigate_key(app: &mut App, code: KeyCode) -> bool {
    if let KeyCode::Char(key @ ('o' | 'c')) = code {
        return link_key(app, key);
    }
    let len = app.announcements.len();
    match code {
        KeyCode::Left | KeyCode::Right => {
            let delta = if code == KeyCode::Left { -1 } else { 1 };
            if move_index(&mut app.announcement_view, delta, len) {
                app.link_targets.clear_copied();
            }
        }
        KeyCode::Up => scroll_by(&mut app.announcement_view, -1),
        KeyCode::Down => scroll_by(&mut app.announcement_view, 1),
        KeyCode::PageUp => scroll_by(&mut app.announcement_view, -PAGE_LINES),
        KeyCode::PageDown => scroll_by(&mut app.announcement_view, PAGE_LINES),
        _ => return false,
    }
    true
}

/// Move to the next (`delta` 1) or previous (-1) announcement, clamped to the
/// list. A real move resets the scroll; the caller clears the copied mark so
/// it never leaks onto the next announcement's link. Reports whether it moved.
fn move_index(view: &mut AnnouncementView, delta: isize, len: usize) -> bool {
    let last = len.saturating_sub(1);
    let next = view.index.saturating_add_signed(delta).min(last);
    if next != view.index {
        *view = AnnouncementView {
            index: next,
            ..AnnouncementView::default()
        };
        return true;
    }
    false
}

/// Scroll the body by `delta` lines, never above the top. The bottom limit is
/// applied when drawing, where the wrapped height is known.
fn scroll_by(view: &mut AnnouncementView, delta: i16) {
    view.scroll = view.scroll.saturating_add_signed(delta);
}

/// The index shown: the stored one, kept inside the list.
fn shown_index(view: &AnnouncementView, len: usize) -> usize {
    view.index.min(len.saturating_sub(1))
}

fn link_action(key: char) -> Option<LinkAction> {
    match key {
        'o' => Some(LinkAction::Open),
        'c' => Some(LinkAction::Copy),
        _ => None,
    }
}

/// Act on the shown announcement's link. With no link the key is used and
/// nothing happens.
fn link_key(app: &mut App, key: char) -> bool {
    let index = shown_index(&app.announcement_view, app.announcements.len());
    if let Some(link) = app
        .announcements
        .get(index)
        .and_then(|item| item.link.as_deref())
    {
        match link_action(key) {
            Some(LinkAction::Open) => open_link(link),
            Some(LinkAction::Copy) => copy_and_mark(&mut app.link_targets, link),
            None => {}
        }
    }
    true
}

/// Copy the link and mark its target on screen when the copy worked.
fn copy_and_mark(targets: &mut link_copy::LinkTargets, link: &str) {
    if copy_link(link, clipboard::set_text) {
        targets.mark_copied(link);
    }
}

fn open_link(link: &str) {
    if let Err(error) = open_url(link) {
        tracing::warn!("Announcement link could not be opened ({error})");
    }
}

/// Copy the link; whether it worked decides the copied mark.
fn copy_link(link: &str, copy: impl FnOnce(&str) -> bool) -> bool {
    copy(link)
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
pub(crate) fn draw(frame: &mut Frame, app: &mut App, theme: &Theme) {
    if app.announcements.is_empty() {
        return;
    }
    let screen = frame.area();
    let spanish = system_language_is_spanish();
    let paragraph = panel_paragraph(app, theme, spanish);
    // `line_count` includes the border rows, so it is the panel's full height.
    let rows = paragraph.line_count(panel_width(screen));
    let Some(area) = panel_area(screen, rows) else {
        return;
    };
    let scroll = app
        .announcement_view
        .scroll
        .min(max_scroll(rows, area.height));
    frame.render_widget(Clear, area);
    frame.render_widget(paragraph.scroll((scroll, 0)), area);
    let shown = &app.announcements[shown_index(&app.announcement_view, app.announcements.len())];
    if let Some((rect, link)) = link_rect(shown, area, scroll, spanish) {
        app.link_targets.register(rect, &link);
        app.link_targets.draw_mark(frame, rect, spanish);
    }
}

/// The most a body of `rows` rows (borders included) can scroll inside a
/// panel `height` rows tall.
fn max_scroll(rows: usize, height: u16) -> u16 {
    u16::try_from(rows.saturating_sub(usize::from(height))).unwrap_or(u16::MAX)
}

/// The panel's width on this screen: narrow, and never wider than the screen.
fn panel_width(screen: Rect) -> u16 {
    PANEL_WIDTH.min(screen.width.saturating_sub(2))
}

/// The centered rectangle for a panel `rows` rows tall, fitted to the screen
/// height. `None` when the screen is too small to hold a readable panel.
fn panel_area(screen: Rect, rows: usize) -> Option<Rect> {
    let width = panel_width(screen);
    let fits = screen.height.saturating_sub(2);
    let height = rows.max(usize::from(MIN_HEIGHT)).min(usize::from(fits));
    let Ok(height) = u16::try_from(height) else {
        return None;
    };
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

/// The bordered paragraph for the shown announcement: the header with the
/// sender and date, the position, the body and link, and the key hints.
fn panel_paragraph(app: &App, theme: &Theme, spanish: bool) -> Paragraph<'static> {
    let view = app.announcement_view;
    let total = app.announcements.len();
    let index = shown_index(&view, total);
    let item = &app.announcements[index];
    let labels = labels(spanish);
    let position = format!("{} {} {}", index + 1, labels.of, total);
    let header = if item.date.is_empty() {
        format!(" UniverLab · {position} ")
    } else {
        format!(" UniverLab · {} · {position} ", item.date)
    };
    let block = Block::default()
        .title(header)
        .title_bottom(labels.footer)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.header_color))
        .style(Style::default().bg(theme.dialog_bg).fg(theme.text_primary));
    Paragraph::new(announcement_lines(item, spanish, theme))
        .block(block)
        .wrap(Wrap { trim: true })
}

/// The title, a blank line, the body, and when present the link. The title is
/// highlighted.
fn announcement_lines(item: &Announcement, spanish: bool, theme: &Theme) -> Vec<Line<'static>> {
    let (title, body) = text_for(item, spanish);
    let title_style = Style::default()
        .fg(theme.header_color)
        .add_modifier(Modifier::BOLD);
    let mut lines = vec![
        Line::from(Span::styled(title.to_string(), title_style)),
        Line::from(""),
        Line::from(body.to_string()),
    ];
    if let Some(link) = &item.link {
        lines.push(Line::from(""));
        let link_style = Style::default().add_modifier(Modifier::UNDERLINED);
        lines.push(Line::from(Span::styled(link.clone(), link_style)));
    }
    lines
}

/// Where the shown link lands in the panel `area` after `scroll` rows, clipped
/// to the inner rows. `None` without a link or when scrolled out of view.
fn link_rect(
    item: &Announcement,
    area: Rect,
    scroll: u16,
    spanish: bool,
) -> Option<(Rect, String)> {
    let link = item.link.clone()?;
    let width = area.width.saturating_sub(2);
    let (title, body) = text_for(item, spanish);
    let above = vec![
        Line::from(title.to_string()),
        Line::from(""),
        Line::from(body.to_string()),
        Line::from(""),
    ];
    let above_rows = Paragraph::new(above)
        .wrap(Wrap { trim: true })
        .line_count(width);
    let link_rows = Paragraph::new(Line::from(link.clone()))
        .wrap(Wrap { trim: true })
        .line_count(width);
    let first = i32::from(area.y) + 1 + i32::try_from(above_rows).ok()? - i32::from(scroll);
    let top = first.max(i32::from(area.y) + 1);
    let bottom = (first + i32::try_from(link_rows).ok()?).min(i32::from(area.bottom()) - 1);
    if bottom <= top {
        return None;
    }
    let rect = Rect::new(
        area.x.saturating_add(1),
        u16::try_from(top).ok()?,
        width,
        u16::try_from(bottom - top).ok()?,
    );
    Some((rect, link))
}

/// The title and body to show: the Spanish fields when the system language is
/// Spanish and the feed sent them, otherwise the English ones.
fn text_for(item: &Announcement, spanish: bool) -> (&str, &str) {
    if spanish {
        (
            item.title_es.as_deref().unwrap_or(&item.title),
            item.body_es.as_deref().unwrap_or(&item.body),
        )
    } else {
        (&item.title, &item.body)
    }
}

/// Whether the system language is Spanish, read from the locale variables.
pub(crate) fn system_language_is_spanish() -> bool {
    let lc_all = std::env::var("LC_ALL").ok();
    let lc_messages = std::env::var("LC_MESSAGES").ok();
    let lang = std::env::var("LANG").ok();
    inbox::spanish_locale([lc_all.as_deref(), lc_messages.as_deref(), lang.as_deref()])
}

/// The panel's fixed words, in the system language.
struct Labels {
    /// Between the position and the total: "1 de 3", "1 of 3".
    of: &'static str,
    /// The key hints along the bottom border.
    footer: &'static str,
}

fn labels(spanish: bool) -> Labels {
    if spanish {
        Labels {
            of: "de",
            footer: " ←→ · ↑↓ · o abrir enlace · c copiar · Enter cierra ",
        }
    } else {
        Labels {
            of: "of",
            footer: " ←→ · ↑↓ · o open link · c copy · Enter closes ",
        }
    }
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

    fn item(id: &str) -> Announcement {
        Announcement::sanitized(id, &format!("Title {id}"), "body")
    }

    fn view(index: usize, scroll: u16) -> AnnouncementView {
        AnnouncementView { index, scroll }
    }

    #[test]
    fn panel_is_centered_and_fits_its_content() {
        let screen = Rect::new(0, 0, 120, 40);
        let area = panel_area(screen, 10).expect("panel fits");
        let left = area.x;
        let right = screen.width - area.x - area.width;
        assert!(left.abs_diff(right) <= 1, "centered horizontally");
        assert_eq!(area.height, 10, "the box is as tall as its content");
        assert!(area.y > 0 && area.y + area.height < screen.height);
    }

    #[test]
    fn a_long_body_grows_the_panel_up_to_the_screen_height() {
        let screen = Rect::new(0, 0, 120, 40);
        assert_eq!(panel_area(screen, 100).unwrap().height, 38);
        assert_eq!(panel_area(screen, 0).unwrap().height, MIN_HEIGHT);
    }

    #[test]
    fn panel_is_not_drawn_on_a_screen_too_small_to_read() {
        assert!(panel_area(Rect::new(0, 0, 20, 40), 3).is_none());
        assert!(panel_area(Rect::new(0, 0, 120, 7), 3).is_none());
    }

    #[test]
    fn a_body_longer_than_the_box_scrolls_to_its_last_row() {
        assert_eq!(max_scroll(30, 10), 20);
        assert_eq!(max_scroll(5, 10), 0);
    }

    #[test]
    fn only_enter_and_esc_close_the_panel() {
        assert!(is_close_key(KeyCode::Enter));
        assert!(is_close_key(KeyCode::Esc));
        assert!(!is_close_key(KeyCode::Char('q')));
    }

    #[test]
    fn left_and_right_move_between_announcements_and_clamp() {
        let mut v = view(0, 5);
        move_index(&mut v, -1, 3);
        assert_eq!(v, view(0, 5), "already first: nothing moves");

        move_index(&mut v, 1, 3);
        assert_eq!(v, view(1, 0), "a move resets the scroll");
        move_index(&mut v, 1, 3);
        move_index(&mut v, 1, 3);
        assert_eq!(v.index, 2, "clamped at the last announcement");
    }

    #[test]
    fn up_and_down_scroll_and_never_pass_the_top() {
        let mut v = AnnouncementView::default();
        scroll_by(&mut v, -1);
        assert_eq!(v.scroll, 0);
        scroll_by(&mut v, PAGE_LINES);
        assert_eq!(v.scroll, 10);
        scroll_by(&mut v, -PAGE_LINES);
        scroll_by(&mut v, -PAGE_LINES);
        assert_eq!(v.scroll, 0);
    }

    #[test]
    fn a_stale_index_reads_as_the_last_announcement() {
        assert_eq!(shown_index(&view(7, 0), 3), 2);
        assert_eq!(shown_index(&view(0, 0), 0), 0);
    }

    #[test]
    fn o_and_c_map_to_open_and_copy_and_other_keys_to_nothing() {
        assert_eq!(link_action('o'), Some(LinkAction::Open));
        assert_eq!(link_action('c'), Some(LinkAction::Copy));
        assert_eq!(link_action('x'), None);
    }

    #[test]
    fn a_successful_copy_marks_the_link_copied() {
        assert!(copy_link("https://univerlab.org/a", |_| true));
    }

    #[test]
    fn the_shown_link_is_a_click_target_on_its_own_row() {
        let mut linked = item("a");
        linked.link = Some("https://univerlab.org/a".to_string());
        let area = Rect::new(0, 0, 40, 10);
        let (rect, text) = link_rect(&linked, area, 0, false).expect("link row visible");
        assert_eq!(text, "https://univerlab.org/a");
        assert_eq!((rect.x, rect.width), (1, 38));
        assert_eq!(rect.y, 5, "below the title, a blank, the body and a blank");
        assert!(link_rect(&item("b"), area, 0, false).is_none(), "no link");
        assert!(
            link_rect(&linked, area, 20, false).is_none(),
            "scrolled away"
        );
    }

    #[test]
    fn a_failed_copy_leaves_no_copied_mark() {
        assert!(!copy_link("https://univerlab.org/a", |_| false));
    }

    #[test]
    fn moving_to_another_announcement_clears_the_copied_mark() {
        let (_dir, db) = test_db();
        let data_dir = tempdir().unwrap();
        let mut app = App::new(
            std::sync::Arc::new(db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .unwrap();
        let mut first = item("a");
        first.link = Some("https://univerlab.org/a".to_string());
        let mut second = item("b");
        second.link = Some("https://univerlab.org/b".to_string());
        app.announcements = vec![first, second];
        let area = Rect::new(0, 0, 40, 10);
        app.link_targets.register(area, "https://univerlab.org/a");
        app.link_targets.mark_copied("https://univerlab.org/a");
        assert!(app.link_targets.mark_shown(area, std::time::Instant::now()));
        assert!(navigate_key(&mut app, KeyCode::Right));
        assert_eq!(app.announcement_view.index, 1);
        assert!(
            !app.link_targets.mark_shown(area, std::time::Instant::now()),
            "the next announcement shows no mark for a copy it never made"
        );
    }

    #[test]
    fn spanish_fields_are_used_only_when_the_language_is_spanish() {
        let mut both = item("a");
        both.title_es = Some("Hola".to_string());
        both.body_es = Some("Cuerpo".to_string());
        assert_eq!(text_for(&both, true), ("Hola", "Cuerpo"));
        assert_eq!(text_for(&both, false), ("Title a", "body"));
    }

    #[test]
    fn a_missing_spanish_field_falls_back_to_the_english_one() {
        let mut partly = item("a");
        partly.body_es = Some("Cuerpo".to_string());
        assert_eq!(text_for(&partly, true), ("Title a", "Cuerpo"));
    }

    #[test]
    fn position_and_hints_follow_the_language() {
        assert_eq!(labels(true).of, "de");
        assert_eq!(labels(false).of, "of");
        assert_eq!(link_copy::copied_label(true), "Copiado");
        assert_eq!(link_copy::copied_label(false), "Copied");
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
