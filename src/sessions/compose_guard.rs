//! Typing state for hub sessions: tracks whether the user is composing a
//! prompt so automated deliveries can wait instead of clobbering the line.

use std::time::{Duration, Instant};

/// Keystroke recency window: a session counts as composing this long after
/// its last keystroke, even with a clean line.
pub(crate) const COMPOSE_RECENCY_WINDOW: Duration = Duration::from_secs(2);

/// Outcome of an idle-gated delivery attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// The prompt was written to the PTY.
    Delivered,
    /// The user is composing; nothing was written, the send stays queued.
    Held,
}

/// Per-session typing state: the last keystroke time plus whether the
/// current line holds unsubmitted input. Starts empty so a fresh session is
/// never composing.
#[derive(Debug)]
pub(crate) struct ComposeState {
    last: Option<Instant>,
    line_len: u16,
    prev_lone_esc: bool,
}

impl ComposeState {
    pub(crate) fn new() -> Self {
        Self {
            last: None,
            line_len: 0,
            prev_lone_esc: false,
        }
    }

    /// Fold one batch of user keystrokes into the state. Cursor and report
    /// sequences (CSI, SS3, bracketed-paste markers) are ignored; everything
    /// else counts as activity. Printable bytes (UTF-8 multibyte included)
    /// dirty the line, DEL/backspace undoes one byte, submit/clear bytes
    /// clean it. Two consecutive lone ESC keystrokes (Esc Esc) clear it.
    pub(crate) fn observe(&mut self, data: &[u8]) {
        let mut rest = data;
        let mut prev_lone_esc = self.prev_lone_esc;
        while let Some((step, kind)) = next_keystroke(rest) {
            if kind != Keystroke::Ignored {
                self.last = Some(Instant::now());
            }
            let is_lone_esc = matches!(kind, Keystroke::LoneEsc);
            if is_lone_esc && prev_lone_esc {
                self.line_len = 0;
                prev_lone_esc = false;
            } else {
                match kind {
                    Keystroke::Dirties => {
                        self.line_len = self.line_len.saturating_add(1);
                    }
                    Keystroke::Backspace => {
                        self.line_len = self.line_len.saturating_sub(1);
                    }
                    Keystroke::Clears => {
                        self.line_len = 0;
                    }
                    Keystroke::Ignored | Keystroke::Activity | Keystroke::LoneEsc => {}
                }
                prev_lone_esc = is_lone_esc;
            }
            rest = &rest[step..];
        }
        self.prev_lone_esc = prev_lone_esc;
    }

    /// Conservative composing check: a dirty line always holds, and so does
    /// any keystroke inside the recency window.
    pub(crate) fn is_composing(&self) -> bool {
        self.line_len > 0
            || self
                .last
                .is_some_and(|at| at.elapsed() < COMPOSE_RECENCY_WINDOW)
    }

    /// Whether the current line holds input the user has not sent. Unlike
    /// [`Self::is_composing`] there is no recency window: text left unsent
    /// for any length of time still counts.
    pub(crate) fn has_unsent_input(&self) -> bool {
        self.line_len > 0
    }

    /// The instant of the most recent keystroke seen by this state.
    pub(crate) fn last_keystroke(&self) -> Option<Instant> {
        self.last
    }
}

/// What one input byte (or escape sequence) means for the composing state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keystroke {
    /// Cursor/report sequences: neither activity nor dirt.
    Ignored,
    /// Other control bytes: activity, line unchanged.
    Activity,
    /// A lone ESC byte: activity, but two in a row clear the line.
    LoneEsc,
    /// Enter, Ctrl-C, Ctrl-U: the line is submitted or cleared.
    Clears,
    /// Printable bytes: the line holds unsubmitted input.
    Dirties,
    /// DEL/backspace: removes one byte from the line.
    Backspace,
}

/// Split the next keystroke off `data`: its byte length plus classification.
fn next_keystroke(data: &[u8]) -> Option<(usize, Keystroke)> {
    let first = *data.first()?;
    if first != 0x1b {
        return Some((1, classify_byte(first)));
    }
    match escape_len(data) {
        Some(len) => Some((len, Keystroke::Ignored)),
        // ESC CR is how modified Enter keys (Shift/Ctrl/Alt+Enter) reach the
        // PTY in raw mode; it inserts a newline and keeps the line dirty.
        None if data.get(1) == Some(&0x0d) => Some((2, Keystroke::Dirties)),
        None => Some((1, Keystroke::LoneEsc)),
    }
}

/// Classify a non-ESC byte: submit/clear bytes clean the line, backspace
/// shortens it, other controls are activity only, and everything else
/// (printable ASCII, every UTF-8 multibyte byte) dirties it.
fn classify_byte(byte: u8) -> Keystroke {
    match byte {
        0x0d | 0x0a | 0x03 | 0x15 => Keystroke::Clears,
        0x7f => Keystroke::Backspace,
        0x00..=0x1f => Keystroke::Activity,
        _ => Keystroke::Dirties,
    }
}

/// Length of the CSI/SS3 sequence starting at `data[0] == ESC`, or `None`
/// for a lone or truncated ESC. Bracketed-paste markers are plain CSI
/// sequences, so they are ignored while the pasted bytes between them
/// classify normally.
fn escape_len(data: &[u8]) -> Option<usize> {
    let second = *data.get(1)?;
    if second == b'O' {
        return if data.len() >= 3 { Some(3) } else { None };
    }
    if second != b'[' {
        return None;
    }
    let mut end = 2;
    while let Some(byte) = data.get(end) {
        match byte {
            0x40..=0x7e => return Some(end + 1),
            0x20..=0x3f => end += 1,
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_state_is_never_composing() {
        assert!(!ComposeState::new().is_composing());
    }

    #[test]
    fn printable_bytes_dirty_the_line() {
        let mut state = ComposeState::new();
        state.observe(b"abc");
        assert_eq!(state.line_len, 3);
        assert!(state.is_composing());
    }

    #[test]
    fn multibyte_text_dirties_the_line() {
        let mut state = ComposeState::new();
        state.observe("héllo世".as_bytes());
        assert!(state.line_len > 0);
    }

    #[test]
    fn del_empties_typed_line() {
        let mut state = ComposeState::new();
        state.observe(b"abc");
        state.observe(&[0x7f, 0x7f, 0x7f]);
        assert_eq!(state.line_len, 0);
    }

    #[test]
    fn submit_bytes_clear_the_line() {
        for byte in [0x0d, 0x0a, 0x03, 0x15] {
            let mut state = ComposeState::new();
            state.observe(b"abc");
            state.observe(&[byte]);
            assert_eq!(state.line_len, 0, "byte {byte:#x} must clear the line");
        }
    }

    #[test]
    fn backspace_empties_line_is_clean() {
        let mut state = ComposeState::new();
        state.observe(b"abc");
        state.observe(&[0x7f, 0x7f, 0x7f]);
        assert_eq!(state.line_len, 0);
        // Recent keystroke keeps composing true within the recency window.
        assert!(state.is_composing());
    }

    #[test]
    fn esc_cr_keeps_dirty() {
        let mut state = ComposeState::new();
        state.observe(b"abc");
        state.observe(b"\x1b\r");
        assert!(state.line_len > 0);
        assert!(state.is_composing());
    }

    #[test]
    fn esc_esc_clears() {
        let mut state = ComposeState::new();
        state.observe(b"abc");
        state.observe(b"\x1b\x1b");
        assert_eq!(state.line_len, 0);
        // Recent keystroke keeps composing true within the recency window.
        assert!(state.is_composing());
    }

    #[test]
    fn cursor_and_report_sequences_are_ignored() {
        let mut state = ComposeState::new();
        state.observe(b"\x1b[A\x1b[B\x1bOC\x1bOD\x1b[I\x1b[O\x1b[<0;10;20M\x1b[200~\x1b[201~");
        assert!(state.last.is_none());
        assert!(!state.is_composing());
    }

    #[test]
    fn pasted_text_between_markers_counts() {
        let mut state = ComposeState::new();
        state.observe(b"\x1b[200~hi\x1b[201~");
        assert!(state.line_len > 0);
    }

    #[test]
    fn typed_byte_is_unsent_input() {
        let mut state = ComposeState::new();
        state.observe(b"a");
        assert!(state.has_unsent_input());
    }

    #[test]
    fn enter_leaves_no_unsent_input() {
        let mut state = ComposeState::new();
        state.observe(b"abc\r");
        assert!(!state.has_unsent_input());
    }

    #[test]
    fn backspace_to_empty_leaves_no_unsent_input() {
        let mut state = ComposeState::new();
        state.observe(b"ab");
        state.observe(&[0x7f, 0x7f]);
        assert!(!state.has_unsent_input());
    }

    #[test]
    fn recent_keystroke_on_empty_line_is_not_unsent_input() {
        let mut state = ComposeState::new();
        state.observe(&[0x01]);
        assert!(state.is_composing());
        assert!(!state.has_unsent_input());
    }

    #[test]
    fn other_control_bytes_are_activity_only() {
        let mut state = ComposeState::new();
        state.observe(&[0x01]);
        assert_eq!(state.line_len, 0);
        assert!(state.is_composing());
    }
}
