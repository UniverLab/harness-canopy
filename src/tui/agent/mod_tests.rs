use super::{
    decode_osc52_payload, preserve_rows_on_shrink, ClipboardForwarder, InteractiveAgent,
    VT_SCROLLBACK_LINES,
};
use base64::Engine as _;
use chrono::Utc;

/// A parser wired the way `InteractiveAgent` builds its `vt` (see the
/// `new_with_callbacks` call in `InteractiveAgent::new`).
fn agent_parser(rows: u16) -> vt100::Parser<ClipboardForwarder> {
    vt100::Parser::new_with_callbacks(rows, 80, super::VT_SCROLLBACK_LINES, ClipboardForwarder)
}

/// Number of rows currently held in the parser's scrollback deque.
/// `Screen::scrollback()` reports the *scroll position*, so read it back at
/// its clamped maximum, then restore the live view.
fn scrollback_len(parser: &mut vt100::Parser<ClipboardForwarder>) -> usize {
    parser.screen_mut().set_scrollback(usize::MAX);
    let len = parser.screen().scrollback();
    parser.screen_mut().set_scrollback(0);
    len
}

#[test]
fn decodes_padded_osc52_payload() {
    let encoded = base64::engine::general_purpose::STANDARD.encode("hello world");
    assert_eq!(
        decode_osc52_payload(encoded.as_bytes()).as_deref(),
        Some("hello world")
    );
}

#[test]
fn decodes_unpadded_osc52_payload() {
    // Some emitters strip the `=` padding; we must still decode it.
    let unpadded = base64::engine::general_purpose::STANDARD_NO_PAD.encode("multi\nline");
    assert!(!unpadded.ends_with('='));
    assert_eq!(
        decode_osc52_payload(unpadded.as_bytes()).as_deref(),
        Some("multi\nline")
    );
}

#[test]
fn rejects_non_base64_payload() {
    assert_eq!(decode_osc52_payload(b"!!! not base64 !!!"), None);
}

// T1: shrinking the virtual screen must move the rows that fall off into
// scrollback instead of letting `set_size` truncate them.
#[test]
fn shrink_preserves_content_in_scrollback() {
    let mut parser = agent_parser(10);
    for i in 0..10 {
        parser.process(format!("line{i}\r\n").as_bytes());
    }
    // Writing the 10th line's newline already pushed `line0` back.
    assert_eq!(scrollback_len(&mut parser), 1);

    // The shrink routine, then the resize it guards.
    preserve_rows_on_shrink(&mut parser, 10, 7);
    parser.screen_mut().set_size(7, 80);

    // The 3 rows that left the visible screen joined `line0` in scrollback
    // rather than being lost: 1 + 3 = 4.
    assert_eq!(scrollback_len(&mut parser), 4);
    parser.screen_mut().set_scrollback(usize::MAX);
    let scrolled_back = parser.screen().contents();
    for line in ["line1", "line2", "line3"] {
        assert!(
            scrolled_back.contains(line),
            "{line} was dropped instead of scrolled back: {scrolled_back:?}"
        );
    }
    // The newest line was at the bottom of the screen and must survive.
    parser.screen_mut().set_scrollback(0);
    assert!(parser.screen().contents().contains("line9"));
}

// T2: the reported case — a shrink then a regrow (input box grows, then
// collapses on submit). The last line written before the shrink must still
// be on screen and the pushed-off rows must stay reachable by scrolling.
#[test]
fn shrink_then_regrow_preserves_last_line() {
    let mut parser = agent_parser(10);
    for i in 0..10 {
        parser.process(format!("line{i}\r\n").as_bytes());
    }

    preserve_rows_on_shrink(&mut parser, 10, 7);
    parser.screen_mut().set_size(7, 80);
    preserve_rows_on_shrink(&mut parser, 7, 10); // regrow: no-op
    parser.screen_mut().set_size(10, 80);

    let contents = parser.screen().contents();
    assert!(
        contents.contains("line9"),
        "last pre-shrink line was destroyed by the shrink: {contents:?}"
    );
    assert!(
        contents
            .lines()
            .next_back()
            .is_some_and(|l| !l.trim().is_empty()),
        "screen bottom collapsed to a band of blanks: {contents:?}"
    );
    // The rows the shrink pushed off are still in scrollback.
    parser.screen_mut().set_scrollback(usize::MAX);
    assert!(parser.screen().contents().contains("line1"));
}

// T3: a grow-only resize must not feed any scroll sequence to the parser.
#[test]
fn grow_only_resize_emits_no_scroll() {
    let mut parser = agent_parser(10);
    for i in 0..10 {
        parser.process(format!("line{i}\r\n").as_bytes());
    }
    let before = scrollback_len(&mut parser);

    preserve_rows_on_shrink(&mut parser, 10, 15);
    parser.screen_mut().set_size(15, 80);

    assert_eq!(
        scrollback_len(&mut parser),
        before,
        "a grow moved rows into scrollback"
    );
}

#[test]
fn ct15_ordinary_lines_survive_el_then_exit() {
    let mut parser = agent_parser(24);
    for i in 1..=5 {
        parser.process(format!("ordinary line {i}\r\n").as_bytes());
    }
    // The installer's progress bar: every frame carriage-returns,
    // erases the previous frame with ESC[K, and writes the new one with
    // no newline. Frame 2's EL erases frame 1 — a legitimate request
    // that must keep working. The final frame stays on screen, exactly
    // as in a system terminal (only a later EL could remove it).
    parser.process(b"\r\x1b[K  progress 10%\r");
    parser.process(b"\x1b[K  progress 42%\r\n");
    parser.process(b"error: boom\r\nexit status 1\r\n$ ");

    let contents = parser.screen().contents();
    for line in [
        "ordinary line 1",
        "ordinary line 2",
        "ordinary line 3",
        "ordinary line 4",
        "ordinary line 5",
        "error: boom",
        "exit status 1",
    ] {
        assert!(
            contents.contains(line),
            "output was lost: {line:?}: {contents:?}"
        );
    }
    // The program deliberately erased frame 1 — it stays erased. The
    // fix restores what canopy destroyed, never what the program
    // deliberately overwrote. The final frame remains, as it would in
    // a system terminal.
    assert!(
        !contents.contains("progress 10%"),
        "ESC[K must keep erasing what the program overwrote: {contents:?}"
    );
    assert!(
        contents.contains("progress 42%"),
        "the final progress frame must stay visible like in a system terminal: {contents:?}"
    );
}

#[test]
fn ct15_shrink_of_mostly_blank_screen_preserves_newest() {
    let mut parser = agent_parser(21);
    for i in 0..10 {
        parser.process(format!("real line {i}\r\n").as_bytes());
    }
    parser.process(b"$ ");
    preserve_rows_on_shrink(&mut parser, 21, 8);
    parser.screen_mut().set_size(8, 80);

    assert!(parser.screen().contents().contains("real line 9"));
    parser.screen_mut().set_scrollback(usize::MAX);
    assert!(parser.screen().contents().contains("real line 0"));
}

#[test]
fn ct15_shrink_that_still_fits_scrolls_nothing() {
    let mut parser = agent_parser(21);
    for i in 0..10 {
        parser.process(format!("real line {i}\r\n").as_bytes());
    }
    parser.process(b"$ ");
    preserve_rows_on_shrink(&mut parser, 21, 16);
    parser.screen_mut().set_size(16, 80);
    assert_eq!(scrollback_len(&mut parser), 0);
    let live = parser.screen().contents();
    assert!(live.contains("real line 9") && live.contains("real line 0"));
}

// ── process_pty_chunk tests ────────────────────────────────────────
// The function is private but has three distinct branches that must be
// covered: (1) kitty keyboard push detection, (2) activity suppression
// window (output inside window does not update last_output_at),
// (3) normal activity stamping (output outside window updates last_output_at).

#[test]
fn process_pty_chunk_feeds_vt_parser() {
    use crate::tui::agent::ClipboardForwarder;
    use std::sync::{Arc, Mutex};
    use vt100::Parser;

    let vt = Arc::new(Mutex::new(Parser::new_with_callbacks(
        24,
        80,
        VT_SCROLLBACK_LINES,
        ClipboardForwarder,
    )));
    let kitty_flags = Arc::new(Mutex::new(None));
    let last_output = Arc::new(Mutex::new(Utc::now()));
    let suppressed_until = Arc::new(Mutex::new(Utc::now()));

    // Feed some plain text - should go to parser
    InteractiveAgent::process_pty_chunk(
        b"hello\r\n",
        &vt,
        &kitty_flags,
        &last_output,
        &suppressed_until,
    );

    let parser = vt.lock().unwrap();
    let contents = parser.screen().contents();
    assert!(contents.contains("hello"));
}

#[test]
fn process_pty_chunk_detects_kitty_keyboard_push() {
    use crate::tui::agent::ClipboardForwarder;
    use std::sync::{Arc, Mutex};
    use vt100::Parser;

    let vt = Arc::new(Mutex::new(Parser::new_with_callbacks(
        24,
        80,
        VT_SCROLLBACK_LINES,
        ClipboardForwarder,
    )));
    let kitty_flags = Arc::new(Mutex::new(None));
    let last_output = Arc::new(Mutex::new(Utc::now()));
    let suppressed_until = Arc::new(Mutex::new(Utc::now()));

    // CSI > 1 u  — Kitty keyboard protocol push with flags=1
    InteractiveAgent::process_pty_chunk(
        b"\x1b[>1u",
        &vt,
        &kitty_flags,
        &last_output,
        &suppressed_until,
    );

    let flags = kitty_flags.lock().unwrap();
    assert_eq!(*flags, Some(1));
}

#[test]
fn process_pty_chunk_respects_activity_suppression() {
    use crate::tui::agent::ClipboardForwarder;
    use chrono::Utc;
    use std::sync::{Arc, Mutex};
    use vt100::Parser;

    let vt = Arc::new(Mutex::new(Parser::new_with_callbacks(
        24,
        80,
        VT_SCROLLBACK_LINES,
        ClipboardForwarder,
    )));
    let kitty_flags = Arc::new(Mutex::new(None));
    let last_output = Arc::new(Mutex::new(Utc::now()));
    // Suppression window in the future — output now should be suppressed
    let suppressed_until = Arc::new(Mutex::new(Utc::now() + chrono::Duration::seconds(10)));

    let before = *last_output.lock().unwrap();
    InteractiveAgent::process_pty_chunk(
        b"output\r\n",
        &vt,
        &kitty_flags,
        &last_output,
        &suppressed_until,
    );

    // last_output_at should NOT be updated because we're inside the suppression window
    let after = *last_output.lock().unwrap();
    assert_eq!(after, before);
}

#[test]
fn process_pty_chunk_updates_last_output_when_not_suppressed() {
    use crate::tui::agent::ClipboardForwarder;
    use chrono::Utc;
    use std::sync::{Arc, Mutex};
    use vt100::Parser;

    let vt = Arc::new(Mutex::new(Parser::new_with_callbacks(
        24,
        80,
        VT_SCROLLBACK_LINES,
        ClipboardForwarder,
    )));
    let kitty_flags = Arc::new(Mutex::new(None));
    let last_output = Arc::new(Mutex::new(Utc::now()));
    // Suppression window in the past — output now should update last_output_at
    let suppressed_until = Arc::new(Mutex::new(Utc::now() - chrono::Duration::seconds(10)));

    let before = *last_output.lock().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(10));
    InteractiveAgent::process_pty_chunk(
        b"output\r\n",
        &vt,
        &kitty_flags,
        &last_output,
        &suppressed_until,
    );

    let after = *last_output.lock().unwrap();
    assert!(after > before);
}

// ── inline-TUI scroll-region scrollback ─────────────────────────────
// Reproduces Muse Code's pattern: pin an input box at the bottom with
// a top-anchored scroll region (1..N-2), write a numbered line at the
// region's bottom, newline, reset the region, repeat.

/// Byte stream mimicking an inline TUI: per line, set region
/// `top..=bottom` (1-based, as the terminal sees them), move to the
/// region's bottom row, write `line {i}`, newline, reset the region.
fn muse_stream(rows: u16, count: usize, top: u16, bottom: u16) -> Vec<u8> {
    let mut stream = Vec::new();
    for i in 1..=count {
        stream.extend_from_slice(format!("\x1b[{top};{bottom}r").as_bytes());
        stream.extend_from_slice(format!("\x1b[{bottom};1H").as_bytes());
        stream.extend_from_slice(format!("line {i}").as_bytes());
        stream.extend_from_slice(b"\r\n");
        stream.extend_from_slice(b"\x1b[r");
    }
    let _ = rows;
    stream
}

/// Every numbered line must be reachable by paging from the newest row
/// back to the oldest. Pre-patch the region scrolls saved nothing.
#[test]
fn inline_tui_region_top_saves_every_line() {
    use std::collections::HashSet;
    let rows = 10u16;
    let count = 3 * rows as usize;
    let mut parser = agent_parser(rows);
    parser.process(&muse_stream(rows, count, 1, rows - 2));
    let max = scrollback_len(&mut parser);
    assert!(max > 0, "top-anchored region scroll saved nothing");
    let mut found = HashSet::new();
    let mut s = max;
    loop {
        parser.screen_mut().set_scrollback(s);
        for line in parser.screen().contents().lines() {
            found.insert(line.trim().to_string());
        }
        if s == 0 {
            break;
        }
        s = s.saturating_sub(rows as usize);
    }
    parser.screen_mut().set_scrollback(0);
    for i in 1..=count {
        assert!(
            found.contains(&format!("line {i}")),
            "line {i} unreachable by scrolling (checked {max} back)"
        );
    }
}

/// A region whose top is not row 0 keeps upstream behaviour: nothing
/// is saved, matching xterm.
#[test]
fn region_not_top_anchored_saves_nothing() {
    let rows = 10u16;
    let mut parser = agent_parser(rows);
    parser.process(&muse_stream(rows, 3 * rows as usize, 2, rows - 2));
    assert_eq!(scrollback_len(&mut parser), 0);
}

/// A full-screen scroll with no region still saves as before.
#[test]
fn plain_scroll_no_region_still_saves() {
    let rows = 10u16;
    let count = 3 * rows as usize;
    let mut parser = agent_parser(rows);
    for i in 1..=count {
        parser.process(format!("line {i}\r\n").as_bytes());
    }
    assert_eq!(scrollback_len(&mut parser), count - rows as usize + 1);
}
