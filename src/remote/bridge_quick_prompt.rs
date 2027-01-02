//! Remote `quick_prompt{id,name}` handling. Split from `bridge.rs` for the
//! file-size gate. The host reads the prompt's body; the browser only names
//! it.

use super::{send, RemoteBridge};
use crate::sessions::protocol::{error_frame, ERR_FORBIDDEN, ERR_NOT_FOUND};
use crate::sessions::ws::{named_quick_prompt, no_such_session, OutTx};
use crate::sessions::SessionStatus;

impl RemoteBridge {
    /// Answer one named `quick_prompt`: grant-checked, then the session must
    /// be running. The body is read and delivered hub-side.
    pub(super) fn handle_quick_prompt_named(&self, req: String, id: &str, name: &str, out: &OutTx) {
        if !self.scope.granted(&self.state.hub, Some(&req), id, out) {
            return;
        }
        if !self.scope.writable(&self.state.hub, Some(&req), id, out) {
            return;
        }
        let Some(session) = self.state.hub.get(id) else {
            send(
                out,
                error_frame(Some(&req), ERR_NOT_FOUND, &no_such_session(id)),
            );
            return;
        };
        if session.status() != SessionStatus::Running {
            send(
                out,
                error_frame(Some(&req), ERR_FORBIDDEN, "session has exited"),
            );
            return;
        }
        named_quick_prompt(session, req, name, out);
    }
}

/// Refuse a `quick_prompt` send: only the named form is served remotely.
pub(super) fn refuse_quick_prompt(out: &OutTx, req: &str) {
    let _ = out.send(error_frame(
        Some(req),
        ERR_FORBIDDEN,
        "quick prompts are not served over the remote bridge",
    ));
}
