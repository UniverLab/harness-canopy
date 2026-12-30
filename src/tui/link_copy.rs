//! Click-to-copy targets for links and short codes shown in TUI dialogs.
//!
//! A call site registers the full text and the area it draws it in; this
//! module owns the hover underline, the click and drag that copy the full text
//! through `clipboard::copy_text_in_background`, and the «Copiado» mark shown
//! next to the copied target for two seconds.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

/// How long the copied mark stays on screen.
const MARK_DURATION: Duration = Duration::from_secs(2);

/// The registered targets of the current frame, plus the mouse state that
/// acts on them.
#[derive(Debug, Default)]
pub(crate) struct LinkTargets {
    /// Area and full text of each target drawn this frame.
    pub(crate) items: Vec<(Rect, String)>,
    /// Index into `items` of the target under the pointer.
    hover: Option<usize>,
    /// Index into `items` where the left button went down.
    drag_start: Option<usize>,
    /// Area of the last copied target and when it was copied.
    copied: Option<(Rect, Instant)>,
}

impl LinkTargets {
    /// Forget the targets of the previous frame; called at the start of a draw.
    pub(crate) fn clear(&mut self) {
        self.items.clear();
    }

    /// Forget a copied mark, so it never leaks onto a target that later
    /// reuses the same area (for example the next announcement's link).
    pub(crate) fn clear_copied(&mut self) {
        self.copied = None;
    }

    /// Register `text` as drawn in `area`. The full text is copied, never the
    /// truncated text on screen.
    pub(crate) fn register(&mut self, area: Rect, text: &str) {
        self.items.push((area, text.to_string()));
    }

    /// Mark the registered target whose full text is `text` as just copied.
    pub(crate) fn mark_copied(&mut self, text: &str) {
        if let Some((area, _)) = self.items.iter().find(|(_, shown)| shown == text) {
            self.copied = Some((*area, Instant::now()));
        }
    }

    fn index_at(&self, column: u16, row: u16) -> Option<usize> {
        self.items
            .iter()
            .position(|(area, _)| contains(*area, column, row))
    }

    /// Handle a mouse event over the registered targets. Hover is tracked on
    /// every move; a left press and release inside the same target copies its
    /// full text through `copy`. Returns whether the event was used.
    pub(crate) fn handle_mouse(&mut self, mouse: &MouseEvent, copy: &dyn Fn(String)) -> bool {
        match mouse.kind {
            MouseEventKind::Moved => {
                self.hover = self.index_at(mouse.column, mouse.row);
                false
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.drag_start = self.index_at(mouse.column, mouse.row);
                self.drag_start.is_some()
            }
            MouseEventKind::Up(MouseButton::Left) => self.finish_drag(mouse, copy),
            _ => false,
        }
    }

    /// Copy when the release lands in the target where the press began.
    fn finish_drag(&mut self, mouse: &MouseEvent, copy: &dyn Fn(String)) -> bool {
        let start = self.drag_start.take();
        let end = self.index_at(mouse.column, mouse.row);
        let (Some(start), Some(end)) = (start, end) else {
            return false;
        };
        if start != end {
            return false;
        }
        let (area, text) = &self.items[start];
        self.copied = Some((*area, Instant::now()));
        copy(text.clone());
        true
    }

    /// Whether the copied mark is showing for `area` at `now`.
    pub(crate) fn mark_shown(&self, area: Rect, now: Instant) -> bool {
        self.copied.is_some_and(|(copied_area, at)| {
            copied_area == area && now.saturating_duration_since(at) < MARK_DURATION
        })
    }

    pub(crate) fn is_hovered(&self, area: Rect) -> bool {
        self.hover
            .and_then(|index| self.items.get(index))
            .is_some_and(|(hovered, _)| *hovered == area)
    }

    /// Draw the hover underline on `area` and, while the copied mark is
    /// showing, «Copiado» (or «Copied») right-aligned on its first row.
    pub(crate) fn draw_mark(&self, frame: &mut Frame, area: Rect, spanish: bool) {
        if self.is_hovered(area) {
            frame
                .buffer_mut()
                .set_style(area, Style::default().add_modifier(Modifier::UNDERLINED));
        }
        if self.mark_shown(area, Instant::now()) {
            draw_label(frame, area, copied_label(spanish));
        }
    }
}

/// The copied mark in the system language.
pub(crate) fn copied_label(spanish: bool) -> &'static str {
    if spanish {
        "Copiado"
    } else {
        "Copied"
    }
}

fn draw_label(frame: &mut Frame, area: Rect, label: &str) {
    let width = u16::try_from(label.chars().count()).unwrap_or(u16::MAX);
    if area.width < width || area.height == 0 {
        return;
    }
    let label_area = Rect::new(area.right() - width, area.y, width, 1);
    let style = Style::default().add_modifier(Modifier::ITALIC);
    let text = Line::from(Span::styled(label.to_string(), style));
    frame.render_widget(Paragraph::new(text), label_area);
}

fn contains(area: Rect, column: u16, row: u16) -> bool {
    column >= area.x && column < area.right() && row >= area.y && row < area.bottom()
}
