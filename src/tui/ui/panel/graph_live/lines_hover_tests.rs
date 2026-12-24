//! Border styling of the hover preview: an unselected box lifts its border
//! to the primary text colour, while a selected box keeps its own border.

use super::node_style;
use crate::tui::ui::theme::Theme;

#[test]
fn hovered_unselected_box_border_lifts_to_primary_text() {
    let theme = Theme::classic();
    let (plain, _, _) = node_style(false, false, false, &theme);
    let (hovered, _, _) = node_style(false, false, true, &theme);
    assert_eq!(hovered.fg, Some(theme.text_primary));
    assert_ne!(plain.fg, Some(theme.text_primary));
}

#[test]
fn hovering_the_selected_box_keeps_its_selected_border() {
    let theme = Theme::classic();
    let (selected, _, _) = node_style(true, true, false, &theme);
    let (hovered, _, _) = node_style(true, true, true, &theme);
    assert_eq!(hovered, selected);
}
