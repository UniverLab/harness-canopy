//! `quick_prompt` frames: one quick prompt delivered as a single message,
//! refused while the session holds input the user has not sent. The local
//! socket answers the text form with [`ERR_UNSENT_INPUT`]; the remote bridge
//! serves the named form (`quick_prompts` and `quick_prompt{name}`) and
//! answers [`ERR_COMPOSING`].

use std::sync::Arc;

use serde_json::{json, Value};

use crate::domain::{prompts, quick_prompts};
use crate::sessions::compose_guard::Delivery;
use crate::sessions::protocol::{
    error_frame, ok_frame, ERR_DELIVERY_FAILED, ERR_FORBIDDEN, ERR_INTERNAL, ERR_NOT_FOUND,
};
use crate::sessions::{HubSession, SessionStatus};

use super::{no_such_session, OutTx, SessionsState};

/// Error code of a refused quick prompt: the session holds unsent input.
pub const ERR_UNSENT_INPUT: &str = "unsent_input";

/// Message sent with [`ERR_UNSENT_INPUT`]; the TUI shows it on its status line.
pub const UNSENT_INPUT_MESSAGE: &str = "finish or clear the current prompt first";

/// Error code of a refused named quick prompt on the remote bridge.
pub const ERR_COMPOSING: &str = "composing";

/// Message sent with [`ERR_COMPOSING`].
pub const COMPOSING_MESSAGE: &str = "the session holds unsent input";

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

/// `quick_prompts{req,items}`: the built-in and user quick prompts in F5
/// menu order, with names and descriptions only — bodies stay on the host.
pub(crate) fn quick_prompts_frame(req: &str) -> String {
    let items: Vec<Value> = quick_prompts::load(&prompts::canopy_dir())
        .iter()
        .map(|item| json!({"name": item.name(), "description": item.description()}))
        .collect();
    json!({"t": "quick_prompts", "req": req, "items": items}).to_string()
}

/// Deliver the named quick prompt to `session`: unknown names answer
/// `not_found`; otherwise the body is submitted off the executor and the
/// answer is `ok`, `composing` (unsent input, nothing written) or an error.
/// The caller has already checked the grant and that the session runs.
pub(crate) fn named_quick_prompt(session: Arc<HubSession>, req: String, name: &str, out: &OutTx) {
    let body = quick_prompts::find(&prompts::canopy_dir(), name)
        .and_then(|item| item.body().map(str::to_string));
    let Some(body) = body else {
        let _ = out.send(error_frame(
            Some(&req),
            ERR_NOT_FOUND,
            &format!("no such quick prompt '{name}'"),
        ));
        return;
    };
    let out = out.clone();
    tokio::spawn(async move {
        let outcome = tokio::task::spawn_blocking(move || session.quick_prompt_if_clear(&body));
        let frame = match outcome.await {
            Ok(Ok(Delivery::Delivered)) => ok_frame(&req),
            Ok(Ok(Delivery::Held)) => error_frame(Some(&req), ERR_COMPOSING, COMPOSING_MESSAGE),
            Ok(Err(e)) => error_frame(Some(&req), ERR_DELIVERY_FAILED, &e.to_string()),
            Err(_) => error_frame(Some(&req), ERR_INTERNAL, "quick prompt task failed"),
        };
        let _ = out.send(frame);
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

    #[test]
    fn composing_code_is_stable() {
        assert_eq!(ERR_COMPOSING, "composing");
    }
}
