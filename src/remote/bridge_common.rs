//! Shared bridge helpers split from `bridge.rs` for the file-size gate:
//! the `spawn` request builder and the small frame-send / owner-refusal
//! helpers every bridge arm uses.

use crate::sessions::protocol::{error_frame, SpawnExt, ERR_FORBIDDEN};
use crate::sessions::ws::OutTx;
use crate::sessions::{SessionKind, SpawnRequest};

/// Hard limit for one outbound JSON frame on a data channel.
pub const MAX_FRAME_BYTES: usize = 16 * 1024;
/// Raw bytes per chunk: 12 KiB minus headroom, so that base64 plus the
/// envelope stays under [`MAX_FRAME_BYTES`] (12 KiB raw encodes to 16 KiB).
pub const CHUNK_BYTES: usize = MAX_FRAME_BYTES * 3 / 4 - 256;

/// The hub request a remote `spawn` frame describes. The kind is parsed
/// from the frame and fixed on the request by
/// [`crate::remote::RemoteBridge::handle_spawn`], which refuses anything
/// but `agent` and `terminal`.
pub(super) fn spawn_request(
    cli: String,
    model: Option<String>,
    workdir: String,
    name: Option<String>,
    prompt: Option<String>,
    ext: SpawnExt,
) -> SpawnRequest {
    SpawnRequest {
        kind: SessionKind::Agent,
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
    }
}

pub(super) fn send(out: &OutTx, frame: String) {
    let _ = out.send(frame);
}

/// Refuse an owner-only frame, naming it in `resize`'s wording.
pub(super) fn owner_denied(out: &OutTx, req: Option<&str>, frame: &str) {
    let _ = out.send(error_frame(
        req,
        ERR_FORBIDDEN,
        &format!("{frame} is only available to the host owner's devices"),
    ));
}
