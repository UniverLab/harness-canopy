//! Remote `prompt` frame handling. Split from `bridge.rs` for the
//! file-size gate.

use std::sync::Arc;

use super::{send, RemoteBridge};
use crate::domain::prompt_draft::PromptDraft;
use crate::sessions::catalog::{handle_compose, handle_prompt_draft};
use crate::sessions::protocol::{
    error_frame, ok_frame, spawned_frame, ERR_BAD_REQUEST, ERR_DELIVERY_FAILED, ERR_FORBIDDEN,
    ERR_INTERNAL, ERR_NOT_FOUND, ERR_SPAWN_FAILED,
};
use crate::sessions::ws::{no_such_session, validate_spawn_extensions, OutTx};
use crate::sessions::{HubSession, SessionKind, SessionStatus, SpawnRequest};

impl RemoteBridge {
    /// Answer one `prompt` frame: grant-checked, then delivered from a
    /// blocking task exactly like the local socket.
    pub(super) fn handle_prompt_text(&self, req: String, id: &str, text: String, out: &OutTx) {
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
        deliver_prompt(session, req, text, out.clone());
    }

    /// Answer one `prompt_draft` frame: the grant check runs first, so a
    /// session outside the grant still answers `not_found`, then the write
    /// check refuses a view-only grant with `forbidden`.
    pub(super) fn handle_prompt_draft_frame(
        &self,
        out: &OutTx,
        req: String,
        id: &str,
        draft: PromptDraft,
    ) {
        if !self.scope.granted(&self.state.hub, Some(&req), id, out) {
            return;
        }
        if !self.scope.writable(&self.state.hub, Some(&req), id, out) {
            return;
        }
        handle_prompt_draft(&self.state, out, req, id, draft);
    }

    /// Answer one `compose` frame for an owner peer.
    pub(super) fn handle_compose_frame(&self, out: &OutTx, req: String, draft: PromptDraft) {
        if self.owner_allowed(out, &req, "compose") {
            handle_compose(&self.state, out, req, draft);
        }
    }
}

impl RemoteBridge {
    pub(super) fn handle_spawn(
        &self,
        req: String,
        kind: &str,
        mut request: SpawnRequest,
        out: &OutTx,
    ) {
        let Some(parsed) = SessionKind::parse(kind) else {
            let _ = out.send(error_frame(
                Some(&req),
                ERR_BAD_REQUEST,
                "spawn: field 'kind' must be 'agent' or 'terminal'",
            ));
            return;
        };
        if (parsed == SessionKind::Agent && request.cli.is_empty()) || request.workdir.is_empty() {
            let _ = out.send(error_frame(
                Some(&req),
                ERR_BAD_REQUEST,
                "spawn: fields 'cli' and 'workdir' must not be empty",
            ));
            return;
        }
        request.kind = parsed;
        if let Err(message) = validate_spawn_extensions(&mut request) {
            let _ = out.send(error_frame(Some(&req), ERR_BAD_REQUEST, &message));
            return;
        }
        let hub = self.state.hub.clone();
        let out = out.clone();
        tokio::spawn(async move {
            match tokio::task::spawn_blocking(move || hub.spawn(&request)).await {
                Ok(Ok(session)) => send(&out, spawned_frame(&req, &session.id)),
                Ok(Err(error)) => send(
                    &out,
                    error_frame(Some(&req), ERR_SPAWN_FAILED, &error.to_string()),
                ),
                Err(_) => send(
                    &out,
                    error_frame(Some(&req), ERR_INTERNAL, "spawn task failed"),
                ),
            }
        });
    }
}

pub(super) fn deliver_prompt(session: Arc<HubSession>, req: String, text: String, out: OutTx) {
    tokio::spawn(async move {
        match tokio::task::spawn_blocking(move || session.prompt(&text)).await {
            Ok(Ok(())) => send(&out, ok_frame(&req)),
            Ok(Err(error)) => send(
                &out,
                error_frame(Some(&req), ERR_DELIVERY_FAILED, &error.to_string()),
            ),
            Err(_) => send(
                &out,
                error_frame(Some(&req), ERR_INTERNAL, "prompt task failed"),
            ),
        }
    });
}
