use std::cell::RefCell;
use std::time::{Duration, Instant};

use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::Terminal;

use super::link_copy::{copied_label, LinkTargets};

const LINK: &str = "https://remote.univerlab.org/pair#7K3QH-M9P2X";

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn press(column: u16, row: u16) -> MouseEvent {
    mouse(MouseEventKind::Down(MouseButton::Left), column, row)
}

fn release(column: u16, row: u16) -> MouseEvent {
    mouse(MouseEventKind::Up(MouseButton::Left), column, row)
}

/// A target whose area is narrower than the link it stands for.
fn narrow_target() -> (LinkTargets, Rect) {
    let area = Rect::new(4, 2, 10, 1);
    let mut targets = LinkTargets::default();
    targets.register(area, LINK);
    (targets, area)
}

/// Run `action` with a copy stub and return what it copied.
fn copies(
    targets: &mut LinkTargets,
    action: impl FnOnce(&mut LinkTargets, &dyn Fn(String)) -> bool,
) -> (bool, Vec<String>) {
    let copied = RefCell::new(Vec::new());
    let copy = |text: String| copied.borrow_mut().push(text);
    let used = action(targets, &copy);
    (used, copied.into_inner())
}

#[test]
fn a_click_copies_the_full_link_even_when_the_area_truncates_it() {
    let (mut targets, _) = narrow_target();
    let (used, copied) = copies(&mut targets, |targets, copy| {
        targets.handle_mouse(&press(5, 2), copy);
        targets.handle_mouse(&release(5, 2), copy)
    });
    assert!(used, "the click is used");
    assert_eq!(copied, [LINK], "the whole link, not the shown part");
}

#[test]
fn a_click_outside_every_target_copies_nothing() {
    let (mut targets, _) = narrow_target();
    let (used, copied) = copies(&mut targets, |targets, copy| {
        let down = targets.handle_mouse(&press(0, 0), copy);
        down || targets.handle_mouse(&release(0, 0), copy)
    });
    assert!(!used);
    assert!(copied.is_empty());
}

#[test]
fn a_drag_that_starts_and_ends_in_one_target_copies_it() {
    let (mut targets, _) = narrow_target();
    let (used, copied) = copies(&mut targets, |targets, copy| {
        targets.handle_mouse(&press(4, 2), copy);
        targets.handle_mouse(&mouse(MouseEventKind::Drag(MouseButton::Left), 9, 2), copy);
        targets.handle_mouse(&release(12, 2), copy)
    });
    assert!(used);
    assert_eq!(copied, [LINK]);
}

#[test]
fn a_drag_that_ends_outside_the_target_copies_nothing() {
    let (mut targets, _) = narrow_target();
    let (used, copied) = copies(&mut targets, |targets, copy| {
        targets.handle_mouse(&press(5, 2), copy);
        targets.handle_mouse(&release(5, 9), copy)
    });
    assert!(!used);
    assert!(copied.is_empty());
}

#[test]
fn a_release_without_a_press_copies_nothing() {
    let (mut targets, _) = narrow_target();
    let (used, copied) = copies(&mut targets, |targets, copy| {
        targets.handle_mouse(&release(5, 2), copy)
    });
    assert!(!used);
    assert!(copied.is_empty());
}

#[test]
fn a_move_over_a_target_hovers_it_and_a_move_away_clears_it() {
    let (mut targets, area) = narrow_target();
    let (used, _) = copies(&mut targets, |targets, copy| {
        targets.handle_mouse(&mouse(MouseEventKind::Moved, 5, 2), copy)
    });
    assert!(!used, "a move is not consumed");
    assert!(targets.is_hovered(area));

    copies(&mut targets, |targets, copy| {
        targets.handle_mouse(&mouse(MouseEventKind::Moved, 0, 0), copy)
    });
    assert!(!targets.is_hovered(area));
}

#[test]
fn hover_underlines_the_target_row() {
    let (mut targets, area) = narrow_target();
    copies(&mut targets, |targets, copy| {
        targets.handle_mouse(&mouse(MouseEventKind::Moved, 5, 2), copy)
    });
    let mut terminal = Terminal::new(TestBackend::new(30, 4)).expect("terminal");
    terminal
        .draw(|frame| targets.draw_mark(frame, area, false))
        .expect("draw");
    let buffer = terminal.backend().buffer().clone();
    let cell = &buffer[(area.x, area.y)];
    assert!(
        cell.modifier.contains(Modifier::UNDERLINED),
        "the hovered row reads as clickable"
    );
}

#[test]
fn the_copied_mark_shows_for_two_seconds_on_the_copied_target_only() {
    let (mut targets, area) = narrow_target();
    let other = Rect::new(0, 8, 10, 1);
    targets.register(other, "https://univerlab.org/other");
    copies(&mut targets, |targets, copy| {
        targets.handle_mouse(&press(5, 2), copy);
        targets.handle_mouse(&release(5, 2), copy)
    });
    let now = Instant::now();
    assert!(targets.mark_shown(area, now), "shown right after the copy");
    assert!(!targets.mark_shown(other, now), "not on another target");
    let later = now + Duration::from_secs(3);
    assert!(!targets.mark_shown(area, later), "hidden after two seconds");
}

#[test]
fn the_copied_mark_is_drawn_as_copiado_or_copied() {
    let (mut targets, area) = narrow_target();
    copies(&mut targets, |targets, copy| {
        targets.handle_mouse(&press(5, 2), copy);
        targets.handle_mouse(&release(5, 2), copy)
    });
    assert_eq!(copied_label(true), "Copiado");
    assert_eq!(copied_label(false), "Copied");
    for (spanish, label) in [(true, "Copiado"), (false, "Copied")] {
        let mut terminal = Terminal::new(TestBackend::new(30, 4)).expect("terminal");
        terminal
            .draw(|frame| targets.draw_mark(frame, area, spanish))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let text: String = buffer.content().iter().map(|cell| cell.symbol()).collect();
        assert!(text.contains(label), "{label} drawn: {text:?}");
    }
}

#[test]
fn a_target_is_registered_with_its_full_text() {
    let mut targets = LinkTargets::default();
    targets.register(Rect::new(0, 0, 3, 1), LINK);
    assert_eq!(targets.items, [(Rect::new(0, 0, 3, 1), LINK.to_string())]);
    targets.clear();
    assert!(targets.items.is_empty(), "a new frame starts empty");
}
