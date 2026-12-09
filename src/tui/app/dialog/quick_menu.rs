//! Ready-prompt tabs + F5 menu for interactive sessions.
//!
//! The set comes from `domain::quick_prompts`: the prompt builder (a special
//! action item) followed by canopy's built-in prompts and the user's
//! `quick/*.md` files. The work window shows a passive vertical column of
//! single-character numbered tiles on the top-right edge of the focus
//! border; `F5` opens a menu dialog listing
//! every item by name, number (1–9) and one-line preview. Choosing a prompt
//! inserts its text into the focused agent's PTY input via bracketed paste
//! as-is — never submitting — while choosing the builder opens the prompt
//! builder dialog. The tile column never takes focus.

use anyhow::Result;
use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use ratatui::Frame;

use crate::domain::quick_prompts::{self, QuickItem};
use crate::tui::app::types::{AgentEntry, App};
use crate::tui::ui::theme::Theme;

/// Open F5 menu state: the loaded set plus the highlighted row.
pub struct QuickMenu {
    pub items: Vec<QuickItem>,
    pub selected: usize,
}

/// Which ready-prompt tile currently has the mouse pointer over it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickHover {
    Item(usize),
    Overflow,
}

/// One tile hit box from the last frame: `index` is the set index, or
/// `None` for the `+N` overflow tile (which opens the F5 menu).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuickTabHit {
    pub index: Option<usize>,
    pub row: u16,
    pub x0: u16,
    pub x1: u16,
}

const MAX_NUMBERED_TILES: usize = 9;

/// Vertical tile layout for the quick-prompt column: one 1-cell tile per
/// row, numbered `1`–`9` from the top. When the items exceed `rows` or 9,
/// the last row becomes a `+` overflow tile covering the remainder.
#[derive(Debug, PartialEq, Eq)]
pub struct TileLayout {
    /// `(set index, row offset from the column top)` per numbered tile.
    pub tiles: Vec<(usize, u16)>,
    /// Items hidden behind the trailing `+` tile; 0 when nothing overflows.
    pub hidden: usize,
}

pub fn layout_tiles(items: &[QuickItem], rows: u16) -> TileLayout {
    let capacity = rows as usize;
    if capacity == 0 || items.is_empty() {
        return TileLayout {
            tiles: Vec::new(),
            hidden: 0,
        };
    }
    if items.len() <= capacity && items.len() <= MAX_NUMBERED_TILES {
        return TileLayout {
            tiles: (0..items.len())
                .map(|index| (index, index as u16))
                .collect(),
            hidden: 0,
        };
    }
    let shown = (capacity - 1).min(MAX_NUMBERED_TILES);
    TileLayout {
        tiles: (0..shown).map(|index| (index, index as u16)).collect(),
        hidden: items.len() - shown,
    }
}

/// Single-glyph label for set index `index`: `1`–`9`, `+` past that.
fn tile_glyph(index: usize) -> char {
    if index < MAX_NUMBERED_TILES {
        (b'1' + index as u8) as char
    } else {
        '+'
    }
}

/// What choosing set index `index` does: insert text as-is, or open the
/// prompt builder. Pure so tests can assert the no-`\r` contract without a
/// live PTY: the text travels byte-identical into `paste_to_pty`.
#[derive(Debug, PartialEq, Eq)]
pub enum QuickChoice {
    InsertText(String),
    OpenBuilder,
}

pub fn choice_for(items: &[QuickItem], index: usize) -> Option<QuickChoice> {
    match items.get(index)? {
        QuickItem::Builder => Some(QuickChoice::OpenBuilder),
        item => Some(QuickChoice::InsertText(item.body()?.to_string())),
    }
}

/// Digit keys choose items 1–9 directly; anything else (including `0` and
/// items 10+) is left to arrow navigation.
pub fn digit_index(key: char, len: usize) -> Option<usize> {
    if !('1'..='9').contains(&key) {
        return None;
    }
    let index = (key as u8 - b'1') as usize;
    (index < len).then_some(index)
}

impl App {
    /// Load the set fresh from `data_dir` without opening anything.
    fn open_quick_menu_items(&mut self) {
        let items = quick_prompts::load(&self.data_dir);
        self.quick_menu = Some(QuickMenu { items, selected: 0 });
    }

    /// Open the F5 menu over the focused session, loading the set fresh so
    /// an external edit to `quick/*.md` shows up immediately. Opening the
    /// hinted action retires its hint.
    pub fn open_quick_menu(&mut self) {
        crate::tui::hints::dismiss_hint(self, "prompt_menu");
        self.quick_tab_hover = None;
        self.open_quick_menu_items();
        self.quick_menu_rect = None;
    }

    /// Apply set index `index`: insert the prompt text at the focused
    /// agent's PTY input cursor (as-is, no submit), or open the builder.
    /// The menu is closed either way. Loads the set on demand so a tab
    /// click works with no menu open.
    pub fn choose_quick_item(&mut self, index: usize) {
        crate::tui::hints::dismiss_hint(self, "prompt_menu");
        self.quick_tab_hover = None;
        if self.quick_menu.is_none() {
            self.open_quick_menu_items();
        }
        let choice = self
            .quick_menu
            .as_ref()
            .and_then(|menu| choice_for(&menu.items, index));
        self.quick_menu = None;
        self.quick_menu_rect = None;
        match choice {
            Some(QuickChoice::InsertText(text)) => self.insert_quick_text(&text),
            Some(QuickChoice::OpenBuilder) => self.open_simple_prompt_dialog(None),
            None => {}
        }
    }

    fn insert_quick_text(&mut self, text: &str) {
        let target = match self.selected_agent() {
            Some(AgentEntry::Interactive(index)) => Some((*index, false)),
            Some(AgentEntry::Terminal(index)) => Some((*index, true)),
            _ => None,
        };
        let Some((index, is_terminal)) = target else {
            return;
        };
        let agent = if is_terminal {
            self.terminal_agents.get(index)
        } else {
            self.interactive_agents.get(index)
        };
        if let Some(agent) = agent {
            let _ = agent.paste_to_pty(text);
        }
    }
}

/// Keys while the F5 menu is open: digits choose 1–9 directly, `Up`/`Down`
/// move (wrapping, so items 10+ are reachable) with `Enter` to confirm,
/// `Esc` closes. Nothing else is bound.
pub fn handle_quick_menu_key(app: &mut App, code: KeyCode) -> Result<()> {
    let Some(selected) = app.quick_menu.as_ref().map(|menu| menu.selected) else {
        return Ok(());
    };
    let len = app.quick_menu.as_ref().map_or(0, |menu| menu.items.len());
    match code {
        KeyCode::Esc => {
            app.quick_menu = None;
            app.quick_menu_rect = None;
        }
        KeyCode::Up => {
            if len > 0 {
                if let Some(menu) = app.quick_menu.as_mut() {
                    menu.selected = selected.checked_sub(1).unwrap_or(len - 1);
                }
            }
        }
        KeyCode::Down => {
            if len > 0 {
                if let Some(menu) = app.quick_menu.as_mut() {
                    menu.selected = (selected + 1) % len;
                }
            }
        }
        KeyCode::Enter => {
            app.choose_quick_item(selected);
        }
        KeyCode::Char(key) => {
            if let Some(index) = digit_index(key, len) {
                app.choose_quick_item(index);
            }
        }
        _ => {}
    }
    Ok(())
}

/// Mouse while the menu is open (modal: every click is swallowed) or on the
/// tab strip: a row click chooses that item, a `+N` click opens the menu.
/// Returns true when the event was consumed.
pub fn handle_quick_menu_mouse(app: &mut App, mouse: &MouseEvent) -> bool {
    if app.quick_menu.is_some() {
        app.quick_tab_hover = None;
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
            if let Some(index) = menu_row_at(app, mouse.row) {
                app.choose_quick_item(index);
            }
        }
        return true;
    }
    if app.hub_open {
        app.quick_tab_hover = None;
        return false;
    }
    let hit = app
        .quick_tab_click_map
        .iter()
        .find(|hit| mouse.row == hit.row && mouse.column >= hit.x0 && mouse.column < hit.x1)
        .copied();
    match mouse.kind {
        MouseEventKind::Moved => {
            app.quick_tab_hover = hit.map(|h| match h.index {
                Some(i) => QuickHover::Item(i),
                None => QuickHover::Overflow,
            });
            if app.quick_tab_hover.is_some() {
                app.hovered_row = None;
                true
            } else {
                false
            }
        }
        MouseEventKind::Down(MouseButton::Left) => match hit {
            Some(QuickTabHit { index: Some(i), .. }) => {
                app.choose_quick_item(i);
                true
            }
            Some(QuickTabHit { index: None, .. }) => {
                app.open_quick_menu();
                true
            }
            None => false,
        },
        _ => false,
    }
}

fn menu_row_at(app: &App, row: u16) -> Option<usize> {
    let menu = app.quick_menu.as_ref()?;
    let rect = app.quick_menu_rect?;
    let index = row.checked_sub(rect.y)? as usize;
    (index < menu.items.len()).then_some(index)
}

/// Vertical column of single-character tiles flush against the right edge
/// of `outer_area` — the focus panel's inner rect, whose right edge is the
/// border column, so the tiles sit on the top-right border outside the
/// focus content. Never takes focus: it only renders and records hit
/// boxes. Skipped cleanly when no column exists right of the focus content
/// (or when the column would intrude on the right panel face).
pub fn draw_quick_tiles(frame: &mut Frame, outer_area: Rect, app: &mut App, theme: &Theme) {
    let x = outer_area.right();
    let right_limit = app.last_sync_area.map_or(frame.area().right(), |sync| {
        sync.x.min(frame.area().right())
    });
    let visible_rows = outer_area
        .height
        .min(frame.area().bottom().saturating_sub(outer_area.y));
    let items = quick_prompts::load(&app.data_dir);
    let layout = layout_tiles(&items, visible_rows);
    if x >= right_limit || (layout.tiles.is_empty() && layout.hidden == 0) {
        app.quick_tab_click_map.clear();
        return;
    }
    let style = Style::default().fg(theme.accent_fg).bg(theme.header_color);
    let mut hits = Vec::new();
    for (index, row_offset) in &layout.tiles {
        let y = outer_area.y + row_offset;
        frame.render_widget(
            Paragraph::new(tile_glyph(*index).to_string()).style(style),
            Rect::new(x, y, 1, 1),
        );
        hits.push(QuickTabHit {
            index: Some(*index),
            row: y,
            x0: x,
            x1: x + 1,
        });
    }
    if layout.hidden > 0 {
        let y = outer_area.y + layout.tiles.len() as u16;
        frame.render_widget(Paragraph::new("+").style(style), Rect::new(x, y, 1, 1));
        hits.push(QuickTabHit {
            index: None,
            row: y,
            x0: x,
            x1: x + 1,
        });
    }
    app.quick_tab_click_map = hits;
    if !app.hub_open && app.quick_menu.is_none() {
        super::quick_hover::draw_quick_hover(frame, app, &items, theme);
    }
}

/// F5 menu dialog: every set item by number (1–9), name and one-line
/// preview. Rendered centered over the session; the used rows are stored
/// for mouse hit-testing.
pub fn draw_quick_menu(frame: &mut Frame, app: &mut App, theme: &Theme) {
    let Some((items, selected)) = app
        .quick_menu
        .as_ref()
        .map(|menu| (menu.items.clone(), menu.selected))
    else {
        return;
    };
    let box_height = (items.len() as u16 + 6).clamp(8, 22);
    let area = crate::tui::ui::centered_rect(60, box_height, frame.area());
    frame.render_widget(Clear, area);
    let block = Block::default()
        .title(" Quick prompts (F5) ")
        .borders(crate::tui::ui::dialog_borders_for(theme))
        .border_style(Style::default().fg(theme.header_color))
        .style(Style::default().bg(theme.dialog_bg));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut rows = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if rows.len() as u16 >= inner.height.saturating_sub(1) {
            break;
        }
        let number = if index < 9 {
            format!("{} ", index + 1)
        } else {
            "  ".to_string()
        };
        let max_preview = inner
            .width
            .saturating_sub(number.chars().count() as u16 + item.name().chars().count() as u16 + 6)
            as usize;
        let line = format!("  {number}{} — {} ", item.name(), item.preview(max_preview));
        let style = if index == selected {
            Style::default()
                .fg(Color::Black)
                .bg(theme.header_color)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        rows.push(Line::from(vec![Span::styled(line, style)]));
    }
    let shown = rows.len();
    let hint = Line::from(vec![
        Span::styled("1-9 ", Style::default().fg(theme.dim_text)),
        Span::styled("choose  ", Style::default().fg(Color::White)),
        Span::styled("↑↓+Enter ", Style::default().fg(theme.dim_text)),
        Span::styled("10+  ", Style::default().fg(Color::White)),
        Span::styled("Esc ", Style::default().fg(theme.dim_text)),
        Span::styled("close", Style::default().fg(Color::White)),
    ]);
    rows.push(hint);
    frame.render_widget(Paragraph::new(rows), inner);
    app.quick_menu_rect = Some(Rect::new(inner.x, inner.y, inner.width, shown as u16));
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::sync::{Arc, Mutex};

    fn test_app() -> (App, tempfile::TempDir) {
        let path = crate::test_support::temp_db_path();
        let db = Arc::new(crate::db::Database::new(&path).expect("create test db"));
        let data_dir = tempfile::tempdir().expect("create data dir");
        let app = App::new(
            db,
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .expect("create app");
        (app, data_dir)
    }

    fn write_quick_files(data_dir: &std::path::Path, names: &[&str]) {
        let quick = crate::domain::prompts::quick_dir(data_dir);
        std::fs::create_dir_all(&quick).unwrap();
        for name in names {
            std::fs::write(
                quick.join(format!("{name}.md")),
                format!("body of {name}\n"),
            )
            .unwrap();
        }
    }

    fn attach_cat_session(app: &mut App) {
        let workdir = app.current_workdir().to_string_lossy().to_string();
        let agent = crate::tui::agent::InteractiveAgent::spawn_terminal(
            "cat",
            &workdir,
            80,
            24,
            Some("session-under-test"),
            &[],
            ratatui::style::Color::Reset,
        )
        .expect("spawn cat as a stand-in harness session");
        app.interactive_agents.push(agent);
        app.agents.push(AgentEntry::Interactive(0));
        app.selected = 0;
        app.interactive_agents[0].test_sink = Some(Arc::new(Mutex::new(Vec::new())));
    }

    fn render_menu_text(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = Theme::classic();
        terminal
            .draw(|frame| draw_quick_menu(frame, app, &theme))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut text = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    fn prompt_item(name: &str) -> QuickItem {
        QuickItem::Prompt {
            name: name.to_string(),
            description: "b".to_string(),
            body: "b".to_string(),
        }
    }

    fn draw_tiles(app: &mut App, outer: Rect, width: u16, height: u16) -> ratatui::buffer::Buffer {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        let theme = Theme::classic();
        terminal
            .draw(|frame| draw_quick_tiles(frame, outer, app, &theme))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn layout_tiles_one_per_row_when_they_fit() {
        let items = vec![QuickItem::Builder, prompt_item("context")];
        let layout = layout_tiles(&items, 5);
        assert_eq!(layout.tiles, vec![(0, 0), (1, 1)]);
        assert_eq!(layout.hidden, 0);
    }

    #[test]
    fn layout_tiles_overflow_takes_the_last_row() {
        let items = vec![
            QuickItem::Builder,
            prompt_item("context"),
            prompt_item("save"),
            prompt_item("tutor"),
        ];
        // Three rows for four items: rows 0-1 are numbered tiles, the last
        // row is the "+2" overflow tile.
        let layout = layout_tiles(&items, 3);
        assert_eq!(layout.tiles, vec![(0, 0), (1, 1)]);
        assert_eq!(layout.hidden, 2);
    }

    #[test]
    fn layout_tiles_empty_without_rows_or_items() {
        let items = vec![QuickItem::Builder];
        assert_eq!(
            layout_tiles(&items, 0),
            TileLayout {
                tiles: Vec::new(),
                hidden: 0,
            }
        );
        assert_eq!(
            layout_tiles(&[], 5),
            TileLayout {
                tiles: Vec::new(),
                hidden: 0,
            }
        );
    }

    #[test]
    fn layout_tiles_caps_single_digit_tiles_at_nine() {
        let items: Vec<QuickItem> = std::iter::once(QuickItem::Builder)
            .chain((1..=10).map(|n| prompt_item(&format!("p{n}"))))
            .collect();
        let layout = layout_tiles(&items, 20);
        let expected: Vec<(usize, u16)> = (0..9).map(|i| (i, i as u16)).collect();
        assert_eq!(layout.tiles, expected);
        assert_eq!(layout.hidden, 2);
    }

    #[test]
    fn tiles_sit_outside_focus_rect() {
        let (mut app, _data) = test_app();
        let outer = Rect::new(0, 1, 20, 5);
        draw_tiles(&mut app, outer, 40, 10);
        assert_eq!(app.quick_tab_click_map.len(), 5);
        for (i, hit) in app.quick_tab_click_map.iter().enumerate() {
            assert_eq!(hit.x0, 20, "tile must sit right of the focus rect");
            assert_eq!(hit.x1, 21);
            assert_eq!(hit.row, outer.y + i as u16);
        }
    }

    #[test]
    fn each_tile_is_single_char_with_background_fill() {
        let (mut app, _data) = test_app();
        let outer = Rect::new(0, 0, 20, 5);
        let buffer = draw_tiles(&mut app, outer, 40, 10);
        let theme = Theme::classic();
        assert_eq!(app.quick_tab_click_map.len(), 5);
        let expected = ["1", "2", "3", "4", "+"];
        for (hit, want) in app.quick_tab_click_map.iter().zip(expected) {
            assert_eq!(hit.x1 - hit.x0, 1, "every tile is one cell wide");
            let cell = &buffer[(hit.x0, hit.row)];
            assert_eq!(cell.symbol(), want);
            assert_eq!(cell.fg, theme.accent_fg, "tile uses accent foreground");
            assert_eq!(cell.bg, theme.header_color, "tile has a solid fill");
        }
    }

    #[test]
    fn narrow_viewport_hides_tiles_without_panic() {
        let (mut app, _data) = test_app();
        app.quick_tab_click_map.push(QuickTabHit {
            index: Some(0),
            row: 0,
            x0: 0,
            x1: 1,
        });
        // outer.right() == frame width: no column exists beside the border.
        let outer = Rect::new(10, 0, 20, 5);
        let buffer = draw_tiles(&mut app, outer, 30, 10);
        assert!(app.quick_tab_click_map.is_empty());
        for y in outer.y..outer.bottom() {
            for x in outer.x..outer.right() {
                assert_eq!(buffer[(x, y)].symbol(), " ");
            }
        }
    }

    #[test]
    fn clicking_overflow_and_numbered_tiles_dispatches_actions() {
        use ratatui::crossterm::event::KeyModifiers;
        let (mut app, _data) = test_app();
        attach_cat_session(&mut app);
        let outer = Rect::new(0, 0, 20, 5);
        draw_tiles(&mut app, outer, 40, 10);
        let overflow = *app.quick_tab_click_map.last().unwrap();
        assert_eq!(overflow.index, None);
        let click_at = |column, row| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::empty(),
        };
        assert!(handle_quick_menu_mouse(
            &mut app,
            &click_at(overflow.x0, overflow.row)
        ));
        assert!(app.quick_menu.is_some());

        // Close menu and click tile 2 (index 1) to paste its prompt.
        app.quick_menu = None;
        let second = app.quick_tab_click_map[1];
        assert_eq!(second.index, Some(1));
        assert!(handle_quick_menu_mouse(
            &mut app,
            &click_at(second.x0, second.row)
        ));
        let sink = app.interactive_agents[0]
            .test_sink
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .clone();
        assert!(!sink.is_empty());
        assert!(!sink.contains(&b'\r'));
    }

    #[test]
    fn focus_mode_ui_renders_tiles_on_right_border_and_clears_on_preview() {
        let (mut app, _data) = test_app();
        attach_cat_session(&mut app);
        app.focus = crate::tui::app::types::Focus::Agent;
        app.theme = Theme::classic();

        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| crate::tui::ui::draw(frame, &mut app))
            .unwrap();

        let buffer = terminal.backend().buffer().clone();
        assert!(!app.quick_tab_click_map.is_empty());
        let pty_right = app.last_panel_x + app.last_panel_inner.0;
        for (i, hit) in app.quick_tab_click_map.iter().enumerate() {
            assert!(
                hit.x0 >= pty_right,
                "tile x0={} must sit outside PTY inner right={pty_right}",
                hit.x0
            );
            assert_eq!(hit.row, app.last_panel_y + i as u16);
            assert_eq!(buffer[(hit.x0, hit.row)].bg, app.theme.header_color);
        }

        // Switching to Preview must clear quick_tab_click_map.
        app.focus = crate::tui::app::types::Focus::Preview;
        terminal
            .draw(|frame| crate::tui::ui::draw(frame, &mut app))
            .unwrap();
        assert!(app.quick_tab_click_map.is_empty());
    }

    #[test]
    fn tiles_skip_when_right_panel_abuts_outer_area() {
        let (mut app, _data) = test_app();
        app.last_sync_area = Some(Rect::new(20, 0, 15, 10));
        let outer = Rect::new(0, 0, 20, 5);
        draw_tiles(&mut app, outer, 40, 10);
        assert!(
            app.quick_tab_click_map.is_empty(),
            "tiles must not overwrite the right activity/sync panel"
        );
    }

    #[test]
    fn digits_choose_one_through_nine_directly() {
        assert_eq!(digit_index('1', 12), Some(0));
        assert_eq!(digit_index('9', 12), Some(8));
        assert_eq!(digit_index('9', 3), None);
        assert_eq!(digit_index('0', 12), None);
        assert_eq!(digit_index('a', 12), None);
    }

    #[test]
    fn arrows_wrap_past_item_nine_and_enter_confirms() {
        let (mut app, _data) = test_app();
        app.open_quick_menu();
        let len = app.quick_menu.as_ref().unwrap().items.len();
        assert!(len >= 6);
        handle_quick_menu_key(&mut app, KeyCode::Up).unwrap();
        assert_eq!(app.quick_menu.as_ref().unwrap().selected, len - 1);
        handle_quick_menu_key(&mut app, KeyCode::Down).unwrap();
        assert_eq!(app.quick_menu.as_ref().unwrap().selected, 0);
        // Enter on the highlighted row (the builder) opens the dialog.
        handle_quick_menu_key(&mut app, KeyCode::Enter).unwrap();
        assert!(app.quick_menu.is_none());
        assert!(app.simple_prompt_dialog.is_some());
    }

    #[test]
    fn tenth_item_is_reached_with_arrows_and_enter_not_digits() {
        let (mut app, data_dir) = test_app();
        write_quick_files(data_dir.path(), &["zeta", "alpha", "m1", "m2", "m3"]);
        attach_cat_session(&mut app);
        app.open_quick_menu();
        let items = app.quick_menu.as_ref().unwrap().items.clone();
        // Builder + 7 builtins + 5 user files, extras sorted after builtins.
        assert_eq!(items.len(), 13);
        assert_eq!(items[9].name(), "m1");
        // Digits stop at item 9: nothing selects the 10th item directly.
        assert_eq!(digit_index('9', items.len()), Some(8));
        for _ in 0..9 {
            handle_quick_menu_key(&mut app, KeyCode::Down).unwrap();
        }
        assert_eq!(app.quick_menu.as_ref().unwrap().selected, 9);
        handle_quick_menu_key(&mut app, KeyCode::Enter).unwrap();
        assert!(app.quick_menu.is_none());
        let sink = app.interactive_agents[0]
            .test_sink
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .clone();
        let body = items[9].body().unwrap().as_bytes().to_vec();
        assert_eq!(sink, body);
        assert!(
            !sink.contains(&b'\r'),
            "choosing a prompt must never submit: {sink:?}"
        );
    }

    #[test]
    fn menu_lists_names_numbers_and_previews() {
        let (mut app, data_dir) = test_app();
        write_quick_files(data_dir.path(), &["zeta"]);
        app.open_quick_menu();
        let text = render_menu_text(&mut app, 80, 24);
        assert!(
            text.contains("1 Builder"),
            "menu numbers the builder: {text}"
        );
        assert!(
            text.contains("Open the interactive prompt"),
            "menu shows the builder preview (truncated to fit): {text}"
        );
        assert!(text.contains("2 context"), "menu numbers builtins: {text}");
        assert!(text.contains("zeta"), "menu lists user files: {text}");
        assert!(
            text.contains("body of zeta"),
            "menu previews bodies: {text}"
        );
    }

    #[test]
    fn choosing_a_prompt_writes_its_text_without_submit() {
        let (mut app, _data) = test_app();
        attach_cat_session(&mut app);
        app.open_quick_menu();
        let body = app.quick_menu.as_ref().unwrap().items[1]
            .body()
            .unwrap()
            .to_string();
        assert!(!body.is_empty());
        app.choose_quick_item(1);

        let sink = app.interactive_agents[0]
            .test_sink
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .clone();
        assert_eq!(sink, body.as_bytes());
        assert!(
            !sink.contains(&b'\r'),
            "choosing a prompt must never submit: {sink:?}"
        );
        assert!(app.quick_menu.is_none());
    }

    #[test]
    fn choosing_the_builder_opens_the_builder_dialog() {
        let (mut app, _data) = test_app();
        attach_cat_session(&mut app);
        app.open_quick_menu();
        app.choose_quick_item(0);
        assert!(app.quick_menu.is_none());
        assert!(app.simple_prompt_dialog.is_some());
    }

    #[test]
    fn choice_for_maps_builder_and_prompts() {
        let items = vec![
            QuickItem::Builder,
            QuickItem::Prompt {
                name: "x".to_string(),
                description: "desc".to_string(),
                body: "exact body".to_string(),
            },
        ];
        assert_eq!(choice_for(&items, 0), Some(QuickChoice::OpenBuilder));
        assert_eq!(
            choice_for(&items, 1),
            Some(QuickChoice::InsertText("exact body".to_string()))
        );
        assert_eq!(choice_for(&items, 7), None);
    }
}
