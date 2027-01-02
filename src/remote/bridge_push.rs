//! The remote bridge's Web Push frames: the host VAPID key answer and one
//! device's subscribe/unsubscribe. Split from `bridge.rs` for the file-size gate.

use crate::sessions::protocol::{
    error_frame, ok_frame, push_key_frame, push_prefs_frame, ClientFrame, ERR_BAD_REQUEST,
    ERR_INTERNAL,
};
use crate::sessions::ws::OutTx;

use super::{owner_denied, RemoteBridge};

/// What the `push_*` frames act on: the peer's paired-device id (the
/// subscription row key) and the canopy dir holding the VAPID key.
#[derive(Clone)]
pub(crate) struct PushContext {
    pub(crate) device_id: String,
    pub(crate) data_dir: std::path::PathBuf,
}

impl RemoteBridge {
    /// Remember which paired device this peer is and where the VAPID key
    /// lives, so the `push_*` frames know whose subscription they touch.
    /// The connection calls this once when it starts serving the peer.
    pub fn set_push_context(&mut self, device_id: &str, data_dir: &std::path::Path) {
        self.push = Some(PushContext {
            device_id: device_id.to_string(),
            data_dir: data_dir.to_path_buf(),
        });
    }

    /// Answer one push frame: the key, a subscribe, or an unsubscribe.
    /// Sync frames only; delivery itself leaves on a background thread.
    pub(super) fn handle_push_frame(&self, frame: ClientFrame, out: &OutTx) {
        match frame {
            ClientFrame::PushKey { req } => self.handle_push_key(&req, out),
            ClientFrame::PushSubscribe {
                req,
                endpoint,
                p256dh,
                auth,
            } => self.handle_push_subscribe(&req, &endpoint, &p256dh, &auth, out),
            ClientFrame::PushUnsubscribe { req } => self.handle_push_unsubscribe(&req, out),
            ClientFrame::PushPrefs { req } => self.handle_push_prefs(&req, out),
            ClientFrame::PushPrefsSet { req, kinds } => {
                self.handle_push_prefs_set(&req, &kinds, out);
            }
            _ => {}
        }
    }

    /// The push context when this peer may act on it: owner devices only.
    /// A guest already got its `forbidden` answer naming the frame; a
    /// connection without one (never served) hears `internal`.
    fn push_context(&self, out: &OutTx, req: &str, frame: &str) -> Option<PushContext> {
        if !self.scope.is_owner() {
            owner_denied(out, Some(req), frame);
            return None;
        }
        match &self.push {
            Some(push) => Some(push.clone()),
            None => {
                let _ = out.send(error_frame(
                    Some(req),
                    ERR_INTERNAL,
                    "push is not available on this connection",
                ));
                None
            }
        }
    }

    /// Answer `push_key` with the host's VAPID public key.
    fn handle_push_key(&self, req: &str, out: &OutTx) {
        let Some(push) = self.push_context(out, req, "push_key") else {
            return;
        };
        match crate::remote::push_keys::VapidKey::load_or_create(&push.data_dir) {
            Ok(vapid) => {
                let _ = out.send(push_key_frame(req, &vapid.public_b64url()));
            }
            Err(err) => {
                tracing::warn!("push: could not load the VAPID key: {err:#}");
                let _ = out.send(error_frame(
                    Some(req),
                    ERR_INTERNAL,
                    "could not load the push key",
                ));
            }
        }
    }

    /// Store the device's subscription (replacing a previous one), answer
    /// `ok`, and send one `push_enabled` confirmation to that device.
    fn handle_push_subscribe(
        &self,
        req: &str,
        endpoint: &str,
        p256dh: &str,
        auth: &str,
        out: &OutTx,
    ) {
        let Some(push) = self.push_context(out, req, "push_subscribe") else {
            return;
        };
        if !crate::remote::push_send::endpoint_allowed(endpoint) {
            let _ = out.send(error_frame(
                Some(req),
                ERR_BAD_REQUEST,
                "push endpoint must be https on a known push service",
            ));
            return;
        }
        let (p256dh, auth) = match crate::remote::push_send::decode_subscription_keys(p256dh, auth)
        {
            Ok(keys) => keys,
            Err(err) => {
                let _ = out.send(error_frame(Some(req), ERR_BAD_REQUEST, &err.to_string()));
                return;
            }
        };
        let sub = crate::db::push_subscriptions::PushSubscription {
            device_id: push.device_id.clone(),
            endpoint: endpoint.to_string(),
            p256dh,
            auth,
        };
        if let Err(err) = self.state.hub.db().upsert_push_subscription(&sub) {
            tracing::warn!("push: could not store the subscription: {err:#}");
            let _ = out.send(error_frame(
                Some(req),
                ERR_INTERNAL,
                "could not store the subscription",
            ));
            return;
        }
        let _ = out.send(ok_frame(req));
        crate::remote::push_notify::notify_device_enabled(
            self.state.hub.db(),
            &push.data_dir,
            &push.device_id,
        );
    }

    /// Delete the device's subscription and answer `ok` (deleting nothing
    /// still answers `ok`: the device is unsubscribed either way).
    fn handle_push_unsubscribe(&self, req: &str, out: &OutTx) {
        let Some(push) = self.push_context(out, req, "push_unsubscribe") else {
            return;
        };
        if let Err(err) = self
            .state
            .hub
            .db()
            .delete_push_subscription(&push.device_id)
        {
            tracing::warn!("push: could not delete the subscription: {err:#}");
            let _ = out.send(error_frame(
                Some(req),
                ERR_INTERNAL,
                "could not delete the subscription",
            ));
            return;
        }
        let _ = out.send(ok_frame(req));
    }

    /// Answer `push_prefs` with the device's switch per push kind. Works
    /// whether or not the device is subscribed.
    fn handle_push_prefs(&self, req: &str, out: &OutTx) {
        let Some(push) = self.push_context(out, req, "push_prefs") else {
            return;
        };
        self.answer_push_prefs(req, &push.device_id, out, "could not read the push choices");
    }

    /// Store the given switches for the device, leaving the other kinds as
    /// they were, and answer the full `push_prefs`. Nothing is stored when
    /// the store fails; no notification is sent.
    fn handle_push_prefs_set(&self, req: &str, kinds: &[(String, bool)], out: &OutTx) {
        let Some(push) = self.push_context(out, req, "push_prefs_set") else {
            return;
        };
        if let Err(err) = self.state.hub.db().set_push_kinds(&push.device_id, kinds) {
            tracing::warn!("push: could not store the push kinds: {err:#}");
            let _ = out.send(error_frame(
                Some(req),
                ERR_INTERNAL,
                "could not store the push choices",
            ));
            return;
        }
        self.answer_push_prefs(
            req,
            &push.device_id,
            out,
            "could not store the push choices",
        );
    }

    /// Send the device's full `push_prefs` answer, or `internal` with
    /// `failure` when the choices cannot be read.
    fn answer_push_prefs(&self, req: &str, device_id: &str, out: &OutTx, failure: &str) {
        match self.state.hub.db().push_kinds_for(device_id) {
            Ok(kinds) => {
                let _ = out.send(push_prefs_frame(req, &kinds));
            }
            Err(err) => {
                tracing::warn!("push: could not read the push kinds: {err:#}");
                let _ = out.send(error_frame(Some(req), ERR_INTERNAL, failure));
            }
        }
    }
}
