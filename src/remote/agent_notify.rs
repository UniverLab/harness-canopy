//! The text and the rate limit of the `remote` action `notify`: an agent in
//! an interactive session tells the owner something they must know outside
//! the session.
//!
//! Text is plain: control characters become spaces, bidirectional controls
//! are dropped and runs of spaces collapse. The limiter keeps, in memory, the
//! times of the last accepted calls of each session: at most
//! [`MAX_PER_WINDOW`] in any [`WINDOW`].

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Notification kind of an agent message, also its push kind.
pub const KIND_AGENT_MESSAGE: &str = "agent_message";
/// Accepted calls one session may make in one window.
pub const MAX_PER_WINDOW: usize = 6;
/// The sliding window of the rate limit.
pub const WINDOW: Duration = Duration::from_secs(600);

/// Whether `c` is a bidirectional control that is removed from text.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Plain text: bidi controls removed, every other control character (Cc,
/// newline and tab included) one space, runs of spaces collapsed to one,
/// the ends trimmed. Nothing else is altered.
pub fn sanitise(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = false;
    for c in text.chars().filter(|c| !is_bidi_control(*c)) {
        let c = if c.is_control() { ' ' } else { c };
        if c == ' ' {
            if last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        out.push(c);
    }
    out.trim_matches(' ').to_string()
}

/// The label that opens a composed body, for a kind of the tool's three.
pub fn label(kind: &str) -> Option<&'static str> {
    match kind {
        "needs_you" => Some("Needs you"),
        "review_ready" => Some("Review ready"),
        "finished" => Some("Finished"),
        _ => None,
    }
}

/// The stored body: `<label> · <title>: <body>`.
pub fn compose_body(label: &str, title: &str, body: &str) -> String {
    format!("{label} · {title}: {body}")
}

/// The accepted calls of one session within the window, oldest first.
#[derive(Debug, Default)]
pub struct RateWindow {
    stamps: VecDeque<Instant>,
}

impl RateWindow {
    /// Forget the calls that have left the window at `now`.
    pub fn prune(&mut self, now: Instant) {
        while let Some(front) = self.stamps.front() {
            if now.duration_since(*front) < WINDOW {
                break;
            }
            self.stamps.pop_front();
        }
    }

    /// Whether no accepted call is in the window.
    pub fn is_empty(&self) -> bool {
        self.stamps.is_empty()
    }

    /// Accept a call at `now`, or refuse it with the whole minutes (at
    /// least 1, rounded up) until the oldest accepted call leaves the
    /// window. A refused call is not recorded.
    pub fn check(&mut self, now: Instant) -> Result<(), u64> {
        self.prune(now);
        if self.stamps.len() < MAX_PER_WINDOW {
            self.stamps.push_back(now);
            return Ok(());
        }
        let oldest = self.stamps.front().copied().unwrap_or(now);
        let left = WINDOW.saturating_sub(now.duration_since(oldest));
        let secs = left.as_secs_f64().ceil() as u64;
        Err(secs.div_ceil(60).max(1))
    }
}

fn windows() -> &'static Mutex<HashMap<String, RateWindow>> {
    static WINDOWS: OnceLock<Mutex<HashMap<String, RateWindow>>> = OnceLock::new();
    WINDOWS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Admit one call of `session_id` at `now` through the process-wide limit.
/// `Err` carries the minutes to wait, as [`RateWindow::check`].
pub fn admit(session_id: &str, now: Instant) -> Result<(), u64> {
    let mut map = windows().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, window| {
        window.prune(now);
        !window.is_empty()
    });
    map.entry(session_id.to_string()).or_default().check(now)
}
