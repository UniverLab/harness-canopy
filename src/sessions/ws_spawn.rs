//! Local-socket `spawn` dispatch and remote-only tunnel rejections. Split
//! from `ws.rs` for the file-size gate.

use std::sync::Arc;

use super::{handle_spawn, OutTx, SessionKind, SessionsState, SpawnRequest};
use crate::sessions::protocol::{error_frame, ClientFrame, ERR_BAD_REQUEST, ERR_FORBIDDEN};

/// `spawn`: parse the kind, then launch through `handle_spawn`. Other
/// frames never reach this arm; it lives apart so `handle_client_text`
/// stays within the function-size gate.
pub(crate) fn handle_spawn_frame(state: &Arc<SessionsState>, out_tx: &OutTx, frame: ClientFrame) {
    let ClientFrame::Spawn {
        req,
        kind,
        cli,
        model,
        workdir,
        name,
        prompt,
        ext,
    } = frame
    else {
        return;
    };
    let Some(kind) = SessionKind::parse(&kind) else {
        let _ = out_tx.send(error_frame(
            Some(&req),
            ERR_BAD_REQUEST,
            "spawn: field 'kind' must be 'agent' or 'terminal'",
        ));
        return;
    };
    handle_spawn(
        state,
        out_tx,
        req,
        SpawnRequest {
            kind,
            cli,
            model,
            workdir,
            name,
            prompt,
            interactive_args: ext.interactive_args,
            fallback_args: ext.fallback_args,
            model_flag: ext.model_flag,
            id: ext.id,
            harness_conversation_id: ext.harness_conversation_id,
            accent: ext.accent,
            yolo: ext.yolo,
            preserve_args: ext.preserve_args,
        },
    );
}

/// The tunnel lives on the remote data channel only: the local socket
/// refuses its frames with `forbidden`, echoing `req`.
pub(crate) fn reject_tunnel_frame(out_tx: &OutTx, req: &str, frame: &str) {
    let _ = out_tx.send(error_frame(
        Some(req),
        ERR_FORBIDDEN,
        &format!("{frame} is remote-only"),
    ));
}
