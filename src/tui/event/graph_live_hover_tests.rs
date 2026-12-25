use super::*;
use crate::tui::event::graph_live_panel_mouse_tests::app_on_graph_live_view;
use ratatui::crossterm::event::{Event, KeyModifiers, MouseEvent};

fn moved(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Moved,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

/// A live graph view with one diagram box `b` drawn at columns 10..26 and
/// rows 5..8, as the last frame would have left it.
fn app_with_box_b() -> App {
    let mut app = app_on_graph_live_view();
    app.graph_box_rects = vec![("b".to_string(), Rect::new(10, 5, 16, 3))];
    app
}

#[test]
fn moving_onto_a_box_hovers_its_key() {
    let mut app = app_with_box_b();
    handle_graph_hover_move(&mut app, &moved(12, 6));
    assert_eq!(app.graph_hover_key.as_deref(), Some("b"));
}

#[test]
fn moving_within_the_same_box_keeps_the_hover_and_asks_no_redraw() {
    let mut app = app_with_box_b();
    handle_graph_hover_move(&mut app, &moved(12, 6));
    let redraw =
        super::super::dispatch_for_redraw(&mut app, Event::Mouse(moved(13, 6))).expect("move");
    assert_eq!(app.graph_hover_key.as_deref(), Some("b"));
    assert!(!redraw, "a move inside the same box must not redraw");
}

#[test]
fn a_move_onto_a_box_asks_for_a_redraw() {
    let mut app = app_with_box_b();
    let redraw =
        super::super::dispatch_for_redraw(&mut app, Event::Mouse(moved(12, 6))).expect("move");
    assert!(redraw);
    assert_eq!(app.graph_hover_key.as_deref(), Some("b"));
}

#[test]
fn moving_to_empty_space_clears_the_hover() {
    let mut app = app_with_box_b();
    handle_graph_hover_move(&mut app, &moved(12, 6));
    handle_graph_hover_move(&mut app, &moved(60, 2));
    assert_eq!(app.graph_hover_key, None);
}

#[test]
fn hover_is_cleared_when_another_view_holds_the_focus() {
    let mut app = app_with_box_b();
    handle_graph_hover_move(&mut app, &moved(12, 6));
    app.focus = Focus::Home;
    handle_graph_hover_move(&mut app, &moved(12, 6));
    assert_eq!(app.graph_hover_key, None);
}

#[test]
fn hovering_leaves_follow_selection_and_scroll_alone() {
    let mut app = app_with_box_b();
    app.graph_live_follow = false;
    app.graph_live_selected_node = Some("c".to_string());
    app.graph_live_view_scroll = 3;
    handle_graph_hover_move(&mut app, &moved(12, 6));
    assert!(!app.graph_live_follow);
    assert_eq!(app.graph_live_selected_node.as_deref(), Some("c"));
    assert_eq!(app.graph_live_view_scroll, 3);
}
