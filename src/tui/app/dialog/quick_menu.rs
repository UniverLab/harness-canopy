//! Ready-prompt tiles + F5 menu for interactive sessions.
//!
//! The set comes from `domain::quick_prompts`: canopy's built-in prompts
//! and the user's `quick/*.md` files. The work window shows a passive
//! vertical column of single-character letter tiles on the top-right edge
//! of the focus border; `F5` opens a menu dialog listing
//! every item by name, letter and one-line preview. Choosing a prompt
//! sends it as one submitted message. A harness session refuses it (with a
//! status-line note) while its input holds unsent text; a plain terminal
//! session gets the text inserted without submitting. The tile column never
//! takes focus.

use anyhow::Result;
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph};
use ratatui::Frame;

use crate::domain::quick_prompt_keys::assign_hotkeys;
use crate::domain::quick_prompts::{self, QuickItem};
use crate::sessions::ws::{ERR_UNSENT_INPUT, UNSENT_INPUT_MESSAGE};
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

const MAX_TILES: usize = 9;

/// Vertical tile layout for the quick-prompt column: one 1-cell tile per
/// row, lettered from the top. When the items exceed `rows` or 9,
/// the last row becomes a `+` overflow tile covering the remainder.
#[derive(Debug, PartialEq, Eq)]
pub struct TileLayout {
    /// `(set index, row offset from the column top)` per tile.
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
    if items.len() <= capacity && items.len() <= MAX_TILES {
        return TileLayout {
            tiles: (0..items.len())
                .map(|index| (index, index as u16))
                .collect(),
            hidden: 0,
        };
    }
    let shown = (capacity - 1).min(MAX_TILES);
    TileLayout {
        tiles: (0..shown).map(|index| (index, index as u16)).collect(),
        hidden: items.len() - shown,
    }
}

/// Hotkey letters for the set, in set order (see
/// `domain::quick_prompt_keys::assign_hotkeys`).
pub fn hotkeys_for(items: &[QuickItem]) -> Vec<Option<char>> {
    let names: Vec<&str> = items.iter().map(QuickItem::name).collect();
    assign_hotkeys(&names)
}

/// Single-glyph label for one tile: the item's hotkey letter in upper case,
/// or `•` when the item holds no letter.
fn tile_glyph(key: Option<char>) -> char {
    key.map(|letter| letter.to_ascii_uppercase()).unwrap_or('•')
}

/// What choosing set index `index` does: deliver the prompt text as-is.
/// Pure so tests can assert the text without a live session.
#[derive(Debug, PartialEq, Eq)]
pub enum QuickChoice {
    Text(String),
}

pub fn choice_for(items: &[QuickItem], index: usize) -> Option<QuickChoice> {
    let item = items.get(index)?;
    Some(QuickChoice::Text(item.body()?.to_string()))
}

/// Set index of the item holding `key` (matched case-insensitively), or
/// `None` when no item holds that letter.
pub fn index_for_hotkey(items: &[QuickItem], key: char) -> Option<usize> {
    let wanted = key.to_ascii_lowercase();
    hotkeys_for(items)
        .iter()
        .position(|held| *held == Some(wanted))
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

    /// Apply set index `index`: deliver the prompt text to the focused
    /// agent (see [`Self::insert_quick_text`]). The menu is closed
    /// either way. Loads the set on demand so a tile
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
        if let Some(QuickChoice::Text(text)) = choice {
            self.insert_quick_text(&text);
        }
    }

    /// Harness sessions get the prompt as one submitted message through the
    /// hub; the hub refuses it while input is unsent, and that refusal comes
    /// back as an error frame (see [`Self::note_quick_refusal`]). A plain
    /// terminal gets the text inserted without submitting.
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
            if is_terminal {
                let _ = agent.paste_to_pty(text);
            } else {
                agent.stream.quick_prompt(text);
            }
        }
    }

    /// Show every hub refusal the harness streams have received since the
    /// last frame, so a held quick prompt is visible on the status line.
    pub(crate) fn deliver_quick_refusals(&mut self) {
        let codes: Vec<String> = self
            .interactive_agents
            .iter()
            .flat_map(|agent| {
                agent
                    .refusals
                    .lock()
                    .map(|mut pending| std::mem::take(&mut *pending))
                    .unwrap_or_default()
            })
            .collect();
        for code in codes {
            self.note_quick_refusal(&code);
        }
    }

    /// Show the hub's refusal of a quick prompt on the status line. Other
    /// error codes are not this path's concern and are ignored.
    pub fn note_quick_refusal(&mut self, code: &str) {
        if code == ERR_UNSENT_INPUT {
            self.set_status_message(true, UNSENT_INPUT_MESSAGE);
        }
    }
}

/// Keys while the F5 menu is open: the item's letter chooses it (exactly
/// as `Enter` on it does), `Up`/`Down` move (wrapping) with `Enter` to
/// confirm, `Esc` closes. A letter chooses only with no modifiers or
/// exactly `Shift` (matched case-insensitively); with `Control` or `Alt`
/// set the key does nothing. Nothing else is bound.
pub fn handle_quick_menu_key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) -> Result<()> {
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
        KeyCode::Char(key)
            if modifiers == KeyModifiers::empty() || modifiers == KeyModifiers::SHIFT =>
        {
            if let Some(index) = app
                .quick_menu
                .as_ref()
                .and_then(|menu| index_for_hotkey(&menu.items, key))
            {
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
    let keys = hotkeys_for(&items);
    let style = Style::default().fg(theme.accent_fg).bg(theme.header_color);
    let mut hits = Vec::new();
    for (index, row_offset) in &layout.tiles {
        let y = outer_area.y + row_offset;
        frame.render_widget(
            Paragraph::new(tile_glyph(keys[*index]).to_string()).style(style),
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

/// F5 menu dialog: every set item by letter, name and one-line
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

    let keys = hotkeys_for(&items);
    let mut rows = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if rows.len() as u16 >= inner.height.saturating_sub(1) {
            break;
        }
        let glyph = tile_glyph(keys[index]);
        let max_preview = inner
            .width
            .saturating_sub(item.name().chars().count() as u16 + 8)
            as usize;
        let line = format!("  {glyph} {} — {} ", item.name(), item.preview(max_preview));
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
        Span::styled("letter ", Style::default().fg(theme.dim_text)),
        Span::styled("choose  ", Style::default().fg(Color::White)),
        Span::styled("↑↓+Enter ", Style::default().fg(theme.dim_text)),
        Span::styled("pick  ", Style::default().fg(Color::White)),
        Span::styled("Esc ", Style::default().fg(theme.dim_text)),
        Span::styled("close", Style::default().fg(Color::White)),
    ]);
    rows.push(hint);
    frame.render_widget(Paragraph::new(rows), inner);
    app.quick_menu_rect = Some(Rect::new(inner.x, inner.y, inner.width, shown as u16));
}

#[cfg(test)]
mod tests;
