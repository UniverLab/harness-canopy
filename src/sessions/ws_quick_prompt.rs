//! `quick_prompt` frames: one quick prompt delivered as a single submitted
//! message, refused with [`ERR_UNSENT_INPUT`] while the session holds input
//! the user has not sent.

use std::sync::Arc;

use crate::sessions::compose_guard::Delivery;
use crate::sessions::protocol::{
    error_frame, ok_frame, ERR_DELIVERY_FAILED, ERR_FORBIDDEN, ERR_INTERNAL, ERR_NOT_FOUND,
};
use crate::sessions::SessionStatus;

use super::{no_such_session, OutTx, SessionsState};

/// Error code of a refused quick prompt: the session holds unsent input.
pub const ERR_UNSENT_INPUT: &str = "unsent_input";

/// Message sent with [`ERR_UNSENT_INPUT`]; the TUI shows it on its status line.
pub const UNSENT_INPUT_MESSAGE: &str = "finish or clear the current prompt first";

/// Handle a `quick_prompt{req,id,text}` frame: look the session up, then
/// deliver off the executor and answer with `ok`, `unsent_input` or an error.
pub(super) fn handle_quick_prompt(
    state: &Arc<SessionsState>,
    out_tx: &OutTx,
    req: String,
    id: &str,
    text: String,
) {
    let Some(session) = state.hub.get(id) else {
        let _ = out_tx.send(error_frame(Some(&req), ERR_NOT_FOUND, &no_such_session(id)));
        return;
    };
    if session.status() != SessionStatus::Running {
        let _ = out_tx.send(error_frame(Some(&req), ERR_FORBIDDEN, "session has exited"));
        return;
    }
    // The paste path sleeps between paste and submit; keep it off the executor.
    let out_tx = out_tx.clone();
    tokio::spawn(async move {
        let outcome = tokio::task::spawn_blocking(move || session.quick_prompt_if_clear(&text));
        let frame = match outcome.await {
            Ok(Ok(Delivery::Delivered)) => ok_frame(&req),
            Ok(Ok(Delivery::Held)) => {
                error_frame(Some(&req), ERR_UNSENT_INPUT, UNSENT_INPUT_MESSAGE)
            }
            Ok(Err(e)) => error_frame(Some(&req), ERR_DELIVERY_FAILED, &e.to_string()),
            Err(_) => error_frame(Some(&req), ERR_INTERNAL, "quick prompt task failed"),
        };
        let _ = out_tx.send(frame);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refusal_code_is_stable() {
        assert_eq!(ERR_UNSENT_INPUT, "unsent_input");
        assert!(UNSENT_INPUT_MESSAGE.contains("finish or clear"));
    }
}
