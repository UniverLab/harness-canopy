//! The plain-text rules and the rate limit of `remote` `notify`: control and
//! bidi characters, collapsed spaces, six calls per session in ten minutes,
//! and the composed body. Pure functions and in-memory state only.

use std::time::{Duration, Instant};

use super::agent_notify::{admit, compose_body, label, sanitise, RateWindow, WINDOW};

#[test]
fn control_characters_become_one_space_each() {
    assert_eq!(sanitise("a\nb\tc"), "a b c");
    assert_eq!(sanitise("a\u{0007}b"), "a b");
    assert_eq!(sanitise("a\r\n\r\nb"), "a b");
}

#[test]
fn bidi_controls_are_removed_not_replaced() {
    assert_eq!(sanitise("ab\u{202E}cd"), "abcd");
    assert_eq!(sanitise("\u{200E}x\u{200F}"), "x");
    assert_eq!(sanitise("p\u{2066}q\u{2069}r"), "pqr");
    assert_eq!(sanitise("p\u{202A}q\u{202C}r"), "pqr");
}

#[test]
fn runs_of_spaces_collapse_and_ends_are_trimmed() {
    assert_eq!(sanitise("  a    b  "), "a b");
    assert_eq!(sanitise("a \u{202E} b"), "a b");
    assert_eq!(sanitise("\n\t  "), "");
}

#[test]
fn other_text_is_left_alone() {
    assert_eq!(sanitise("café · ñandú 日本"), "café · ñandú 日本");
    assert_eq!(sanitise("a\u{00A0}b"), "a\u{00A0}b");
}

#[test]
fn the_three_kinds_have_their_labels() {
    assert_eq!(label("needs_you"), Some("Needs you"));
    assert_eq!(label("review_ready"), Some("Review ready"));
    assert_eq!(label("finished"), Some("Finished"));
    assert_eq!(label("progress"), None);
}

#[test]
fn the_composed_body_has_the_documented_shape() {
    assert_eq!(
        compose_body("Finished", "Build", "all green"),
        "Finished · Build: all green"
    );
}

#[test]
fn the_longest_composed_body_is_300_characters_or_fewer() {
    let title = "t".repeat(80);
    let body = "b".repeat(200);
    let composed = compose_body("Review ready", &title, &body);
    assert!(composed.chars().count() <= 300);
    assert!(composed.ends_with(&body), "the body is stored whole");
}

#[test]
fn six_calls_pass_and_the_seventh_waits_ten_minutes() {
    let mut window = RateWindow::default();
    let t0 = Instant::now();
    for _ in 0..6 {
        assert_eq!(window.check(t0), Ok(()));
    }
    assert_eq!(window.check(t0), Err(10));
}

#[test]
fn the_wait_rounds_up_to_whole_minutes() {
    let mut window = RateWindow::default();
    let t0 = Instant::now();
    for _ in 0..6 {
        window.check(t0).expect("accepted");
    }
    // 61 s in: 539 s left, which is 9 whole minutes rounded up.
    assert_eq!(window.check(t0 + Duration::from_secs(61)), Err(9));
    // Under a second left still reads as one minute.
    assert_eq!(
        window.check(t0 + WINDOW - Duration::from_millis(500)),
        Err(1)
    );
}

#[test]
fn a_call_after_the_window_passes_is_accepted_again() {
    let mut window = RateWindow::default();
    let t0 = Instant::now();
    for _ in 0..6 {
        window.check(t0).expect("accepted");
    }
    assert!(window.check(t0 + Duration::from_secs(1)).is_err());
    assert_eq!(window.check(t0 + Duration::from_secs(601)), Ok(()));
}

#[test]
fn refused_calls_do_not_count_against_the_window() {
    let mut window = RateWindow::default();
    let t0 = Instant::now();
    for _ in 0..6 {
        window.check(t0).expect("accepted");
    }
    for _ in 0..5 {
        assert!(window.check(t0 + Duration::from_secs(10)).is_err());
    }
    // Only the six accepted calls at t0 are in the window; once they leave,
    // the window is empty again.
    assert_eq!(window.check(t0 + Duration::from_secs(601)), Ok(()));
    assert_eq!(window.check(t0 + Duration::from_secs(601)), Ok(()));
}

#[test]
fn the_process_wide_limit_is_per_session() {
    let t0 = Instant::now();
    let session = "agent-notify-test-per-session-0001";
    for _ in 0..6 {
        assert_eq!(admit(session, t0), Ok(()));
    }
    assert_eq!(admit(session, t0), Err(10));
    assert_eq!(admit("agent-notify-test-per-session-0002", t0), Ok(()));
}
