//! Outbound frame size caps for remote peer data channels.
//!
//! Moved out of [`super::connection`] so the connection module stays under
//! the file size gate; re-exported there so existing callers keep working.

use crate::sessions::protocol::error_frame;

/// Receive cap when the offer carries no usable `a=max-message-size`
/// (RFC 8841 §6: absent means 64 KiB).
const DEFAULT_REMOTE_MAX_FRAME: usize = 64 * 1024;

/// Largest frame the data channel carries for a peer that negotiated at
/// least this much. Chrome advertises `a=max-message-size:262144` and
/// closes the channel on a bigger message, so one oversized answer used to
/// end the whole peer; a peer that negotiated less gets its own smaller cap
/// instead (see [`super::connection::PeerSession::max_frame`]).
pub(crate) const MAX_CHANNEL_FRAME: usize = 256 * 1024;

/// The largest frame a peer accepts, from its offer SDP: the minimum of
/// every `a=max-message-size` it advertises (a zero advertises no limit and
/// is skipped), or the 64 KiB RFC default when it advertises nothing usable.
/// Never above [`MAX_CHANNEL_FRAME`]: the const stays the ceiling.
///
/// Why the SDP and not the SCTP association's negotiated max: the
/// association reconciles the remote advertisement with this stack's own
/// 64 KiB ceiling, so its minimum would cap a desktop peer that accepts the
/// full const. Our sends are bounded by what the remote receives — its own
/// advertisement — and Chrome advertises the full 256 KiB.
pub(crate) fn peer_frame_cap(offer_sdp: &str) -> usize {
    let mut cap = DEFAULT_REMOTE_MAX_FRAME;
    let mut seen = false;
    for line in offer_sdp.lines() {
        let Some(value) = line.trim().strip_prefix("a=max-message-size:") else {
            continue;
        };
        let Ok(advertised) = value.trim().parse::<usize>() else {
            continue;
        };
        if advertised == 0 {
            continue;
        }
        cap = if seen {
            cap.min(advertised)
        } else {
            advertised
        };
        seen = true;
    }
    MAX_CHANNEL_FRAME.min(cap)
}

/// The frame to send for `frame`: itself when it fits `max_frame`,
/// otherwise an `error` answering the same `req` so the device stops
/// waiting for it.
pub(super) fn fitting_frame(frame: String, max_frame: usize) -> String {
    if frame.len() <= max_frame {
        return frame;
    }
    let parsed: Option<serde_json::Value> = serde_json::from_str(&frame).ok();
    let field = |key: &str| {
        parsed
            .as_ref()
            .and_then(|value| value.get(key))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let kind = field("t").unwrap_or_else(|| "?".to_string());
    tracing::warn!(
        "remote: dropping a {} byte `{kind}` frame over the {max_frame} byte channel limit",
        frame.len()
    );
    error_frame(
        field("req").as_deref(),
        "frame_too_large",
        &format!("the host's `{kind}` answer is too large for the data channel"),
    )
}
