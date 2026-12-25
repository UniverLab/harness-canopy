//! The remote bridge's `kill` frame: the owner's kill of one session, run on
//! a blocking thread. Split from `bridge.rs` for the file-size gate.

use crate::sessions::protocol::{error_frame, ok_frame, ERR_INTERNAL, ERR_NOT_FOUND};
use crate::sessions::ws::OutTx;
use crate::sessions::SessionHub;

/// Kill one session off the async executor and answer `req` on `out`.
pub(super) fn deliver_kill(hub: SessionHub, req: String, id: String, out: OutTx) {
    tokio::spawn(async move {
        let kill_id = id.clone();
        let frame = match tokio::task::spawn_blocking(move || hub.kill(&kill_id)).await {
            Ok(Some(_)) => ok_frame(&req),
            Ok(None) => error_frame(
                Some(&req),
                ERR_NOT_FOUND,
                &format!("no such session '{id}'"),
            ),
            Err(_) => error_frame(Some(&req), ERR_INTERNAL, "kill task failed"),
        };
        let _ = out.send(frame);
    });
}
