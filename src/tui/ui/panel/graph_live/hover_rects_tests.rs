//! On-screen placement of the diagram boxes used by the hover hit-test: a
//! box follows the scroll, and is clipped to the body rows it sits in.

use super::lines::BoxRect;
use super::render::screen_box_rect;
use ratatui::layout::Rect;

fn box_at(x: usize, y: usize, width: usize, height: usize) -> BoxRect {
    ("b".to_string(), x, y, width, height)
}

#[test]
fn a_box_moves_up_by_the_scroll_offset() {
    let body = Rect::new(4, 10, 40, 20);
    let at_top = screen_box_rect(&box_at(2, 5, 16, 3), body, 1, 0, 0).expect("visible");
    let scrolled = screen_box_rect(&box_at(2, 5, 16, 3), body, 1, 3, 0).expect("visible");
    assert_eq!(at_top, Rect::new(6, 16, 16, 3));
    assert_eq!(scrolled, Rect::new(6, 13, 16, 3));
}

#[test]
fn a_box_scrolled_above_the_body_is_gone() {
    let body = Rect::new(0, 10, 40, 20);
    assert_eq!(screen_box_rect(&box_at(0, 5, 16, 3), body, 0, 12, 0), None);
}

#[test]
fn a_box_half_scrolled_out_is_clipped_to_the_body() {
    let body = Rect::new(0, 10, 40, 20);
    let clipped = screen_box_rect(&box_at(0, 5, 16, 3), body, 0, 6, 0).expect("partly visible");
    assert_eq!(clipped, Rect::new(0, 10, 16, 2));
}
