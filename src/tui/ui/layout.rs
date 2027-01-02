//! Narrow-terminal layout: one full-width pane under 80 columns.
//!
//! The single decider for the layout mode — drawing, sizing and mouse code
//! all ask [`layout_mode`] (and [`narrow_pane`] while narrow) instead of
//! re-deriving the rule from raw widths.

use super::panel::panel_background_focus;
use crate::tui::app::types::{App, Focus};

/// Terminal widths below this show a single full-width pane.
pub(crate) const NARROW_LAYOUT_WIDTH: u16 = 80;

/// Which arrangement the TUI draws in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LayoutMode {
    Narrow,
    Wide,
}

/// Which pane fills the body while narrow.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum NarrowPane {
    Sidebar,
    Content,
}

/// `Narrow` for widths `1..80`; width 0 (not yet measured) counts as wide
/// so the first frame and width-agnostic tests keep the two-pane layout.
pub(crate) fn layout_mode(term_width: u16) -> LayoutMode {
    if term_width > 0 && term_width < NARROW_LAYOUT_WIDTH {
        LayoutMode::Narrow
    } else {
        LayoutMode::Wide
    }
}

/// Which pane the narrow body shows: the content once the person opened an
/// item (a focused session, an open graph, or the playground), else the
/// sidebar list they browse.
pub(crate) fn narrow_pane(app: &App) -> NarrowPane {
    match panel_background_focus(app) {
        Focus::Agent => NarrowPane::Content,
        Focus::Preview if app.narrow_content_open || app.playground_active => NarrowPane::Content,
        _ => NarrowPane::Sidebar,
    }
}
