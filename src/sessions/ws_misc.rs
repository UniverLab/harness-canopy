//! Miscellaneous local-socket arms split from `ws.rs` for the file-size
//! gate: the non-session frames, host-metrics refusal, shelf listing and
//! the shared `no such session` message.

use std::sync::Arc;

use crate::sessions::dir_list::handle_dir_list;
use crate::sessions::protocol::{
    error_frame, http_err_frame, reject_push_frame, sessions_frame, ClientFrame, SessionItem,
    ERR_FORBIDDEN,
};
use crate::sessions::protocol_resume::{handle_resumable_list, handle_session_resume};

use super::ws_spawn;
use super::{OutTx, SessionsState};

pub(super) fn handle_misc_client_frame(
    state: &Arc<SessionsState>,
    out_tx: &OutTx,
    frame: ClientFrame,
) {
    match frame {
        ClientFrame::ResumableList { req } => handle_resumable_list(state, out_tx, req),
        ClientFrame::SessionResume { req, id } => handle_session_resume(state, out_tx, req, id),
        ClientFrame::DirList { req, path } => handle_dir_list(state, out_tx, req, path),
        ClientFrame::HostMetrics { req } => reject_host_metrics(out_tx, Some(&req)),
        ClientFrame::HostMetricsWatch { .. } | ClientFrame::HostMetricsUnwatch => {
            reject_host_metrics(out_tx, None);
        }
        frame @ (ClientFrame::ToastDismiss { .. } | ClientFrame::ToastSnooze { .. }) => {
            let reply = crate::sessions::ws_toast::handle(state.hub.db(), frame);
            let _ = out_tx.send(reply);
        }
        ClientFrame::PushKey { req } => reject_push_frame(out_tx, &req, "push_key"),
        ClientFrame::PushSubscribe { req, .. } => reject_push_frame(out_tx, &req, "push_subscribe"),
        ClientFrame::PushUnsubscribe { req } => reject_push_frame(out_tx, &req, "push_unsubscribe"),
        ClientFrame::PushPrefs { req } => reject_push_frame(out_tx, &req, "push_prefs"),
        ClientFrame::PushPrefsSet { req, .. } => reject_push_frame(out_tx, &req, "push_prefs_set"),
        ClientFrame::NotificationsList { req, .. } => {
            reject_push_frame(out_tx, &req, "notifications_list");
        }
        ClientFrame::NotificationsRead { req, .. } => {
            reject_push_frame(out_tx, &req, "notifications_read");
        }
        ClientFrame::TunnelPorts { req } => {
            ws_spawn::reject_tunnel_frame(out_tx, &req, "tunnel_ports");
        }
        ClientFrame::TunnelOpen { req, .. } => {
            ws_spawn::reject_tunnel_frame(out_tx, &req, "tunnel_open");
        }
        ClientFrame::TunnelClose { req, .. } => {
            ws_spawn::reject_tunnel_frame(out_tx, &req, "tunnel_close");
        }
        ClientFrame::HttpReq(data) => {
            let _ = out_tx.send(http_err_frame(&data.id, ERR_FORBIDDEN));
        }
        ClientFrame::HttpCancel { .. } => {}
        _ => {}
    }
}

/// Host metrics are remote-only: the local socket refuses them with
/// `error{code:"forbidden"}`, echoing `req` when the frame carried one.
fn reject_host_metrics(out_tx: &OutTx, req: Option<&str>) {
    let _ = out_tx.send(error_frame(
        req,
        ERR_FORBIDDEN,
        "host metrics are remote-only",
    ));
}

pub(super) fn handle_list(state: &Arc<SessionsState>, out_tx: &OutTx, req: &str) {
    let mut items: Vec<SessionItem> = state.hub.list().iter().map(|s| s.item()).collect();
    items.sort_by(|a, b| a.id.cmp(&b.id));
    let _ = out_tx.send(sessions_frame(req, &items));
}

pub(crate) fn no_such_session(id: &str) -> String {
    format!("no such session '{id}'")
}
