//! The `remote` MCP tool — the hub's Remote tab, served from the daemon.
//!
//! Every action answers with the same [`crate::remote::panel`] JSON the CLI
//! prints: the status view (sign-in, the relay switch, the relay phase, the
//! live and paired devices), pairing-code creation, the on/off switch and
//! revokes. Relay phase, live peers and code creation live in this process,
//! so the TUI must ask here instead of reading files itself.

use crate::daemon::actions::{action_params, resource_action_object, ActionSpec, ToolSpec};
use rmcp::model::CallToolResult;
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;
use serde_json::json;

use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::handler_formatting::build_json_result;
use crate::daemon::helpers::{data_dir, error_result};
use crate::daemon::params::*;
use crate::daemon::params_extract::Parameters;
use crate::remote::{live, panel};
use axum::http::request::Parts;

pub(crate) static REMOTE: ToolSpec = ToolSpec {
    name: "remote",
    actions: &[
        ActionSpec {
            name: "status",
            required: &[],
            optional: &[],
        },
        ActionSpec {
            name: "disconnect",
            required: &["device_id"],
            optional: &[],
        },
        ActionSpec {
            name: "trust_remove",
            required: &["login"],
            optional: &[],
        },
        ActionSpec {
            name: "notify",
            required: &["title", "body", "kind"],
            optional: &[],
        },
    ],
};

// ── Typed input schema (FR1) ─────────────────────────────────────────

resource_action_object!(
    RemoteObject,
    REMOTE,
    [
        ("disconnect", RemoteDisconnectParams),
        ("trust_remove", RemoteTrustRemoveParams),
        ("notify", RemoteNotifyParams),
    ]
);

#[tool_router(router = tool_router_remote, vis = "pub(crate)")]
impl TaskTriggerHandler {
    #[tool(
        name = "remote",
        description = "Remote control of this hub from the browser. Pass `action` plus the parameters listed for it. \
        Actions (required params; optional params): \
        `status` (required: none; optional: none) — sign-in state, whether remote is enabled, the relay URL, the relay phase (connected, connecting, token rejected: sign in again, relay rejected: see remote status, off), the live device ids and every paired device with its live flag. \
        `disconnect` (required: device_id; optional: none) — disconnect a paired device: close its live peer at once, keeping the pairing so it may reconnect. \
        `trust_remove` (required: login; optional: none) — forget a GitHub profile and kick its live guest peers at once. \
        `notify` (required: title, body, kind; optional: none) — tell the owner something they must know outside this session: a decision only they can take (`needs_you`), a review that is ready (`review_ready`), or a long job that finished (`finished`). Never routine progress. `title` 1 to 80 characters, `body` 1 to 200, plain text. Rate limit 6 per session per 10 minutes. Graph nodes cannot use it. Answers `{sent, devices}`. \
        Pairing, trusting, revoking and switching remote on are not agent actions: use the CLI or the TUI."
    )]
    pub(crate) async fn remote(
        &self,
        Parameters(params): Parameters<RemoteObject>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let mut params = params.into_value();
        RemoteObject::coerce(&mut params);
        let action = REMOTE.validate(&params)?;
        let spec = REMOTE.action(action).expect("validated action");
        match action {
            "status" => self.remote_status_impl(),
            "disconnect" => {
                let params: RemoteDisconnectParams = action_params(&params, spec)?;
                self.remote_disconnect_impl(params.device_id.trim())
            }
            "trust_remove" => {
                let params: RemoteTrustRemoveParams = action_params(&params, spec)?;
                self.remote_trust_remove_impl(params.login.trim())
            }
            "notify" => {
                let params: RemoteNotifyParams = action_params(&params, spec)?;
                self.remote_notify_impl(&params, parts.as_ref())
            }
            _ => unreachable!("validated action"),
        }
    }
}

impl TaskTriggerHandler {
    fn remote_status_impl(&self) -> Result<CallToolResult, McpError> {
        let dir = data_dir()?;
        let live = live::shared();
        match panel::status_view(&dir, &self.db, &live) {
            Ok(view) => to_json(&view),
            Err(error) => Ok(error_result(&format!("remote status: {error:#}"))),
        }
    }

    pub(crate) fn remote_revoke_impl(&self, device_id: &str) -> Result<CallToolResult, McpError> {
        match panel::revoke(&self.db, device_id) {
            Ok(true) => {
                // Close the live peer at once so the reply reflects it; the
                // peer shares its connection token with the registry, so one
                // cancel ends both. The reaper drains the queued id right
                // after for every other holder.
                let live = live::shared();
                let closed = u8::from(live.live_devices().iter().any(|id| id == device_id));
                live.peers().close_revoked(device_id);
                to_json(&json!({ "revoked": device_id, "closed": closed }))
            }
            Ok(false) => Ok(error_result(&format!(
                "no paired device with id {device_id}"
            ))),
            Err(error) => Ok(error_result(&format!("remote revoke: {error:#}"))),
        }
    }

    fn remote_disconnect_impl(&self, device_id: &str) -> Result<CallToolResult, McpError> {
        match panel::disconnect(&self.db, device_id) {
            Ok(true) => to_json(&json!({ "disconnected": device_id })),
            Ok(false) => Ok(error_result(&format!(
                "no paired device with id {device_id}"
            ))),
            Err(error) => Ok(error_result(&format!("remote disconnect: {error:#}"))),
        }
    }

    pub(crate) fn remote_trust_set_permission_impl(
        &self,
        login: &str,
        session: Option<&str>,
        write: bool,
    ) -> Result<CallToolResult, McpError> {
        match panel::trust_set_permission(&self.db, login, session, write) {
            Ok(profile) => to_json(&profile),
            Err(error) => Ok(error_result(&format!(
                "remote trust_set_permission: {error:#}"
            ))),
        }
    }

    pub(crate) fn remote_trust_add_impl(
        &self,
        login: &str,
        all_sessions: bool,
        sessions: &[String],
        upload: bool,
        writes: Option<&panel::WriteSpec>,
    ) -> Result<CallToolResult, McpError> {
        match panel::trust_add(&self.db, login, all_sessions, sessions, upload, writes) {
            Ok(profile) => to_json(&profile),
            Err(error) => Ok(error_result(&format!("remote trust_add: {error:#}"))),
        }
    }

    pub(crate) fn remote_trust_remove_impl(&self, login: &str) -> Result<CallToolResult, McpError> {
        match panel::trust_remove(&self.db, login) {
            Ok(true) => {
                // Close live guest peers at once so the reply reflects it;
                // the reaper drains the queued login right after for every
                // other holder, and the 5 s sweep covers direct row edits.
                let closed = live::shared().peers().close_guests_of(login);
                to_json(&json!({ "removed": login, "closed": closed }))
            }
            Ok(false) => Ok(error_result(&format!("no trusted profile for '{login}'"))),
            Err(error) => Ok(error_result(&format!("remote trust_remove: {error:#}"))),
        }
    }
}

pub(crate) fn remote_tunnel_forward_impl(port: u16) -> Result<CallToolResult, McpError> {
    let listening = crate::remote::tunnel::loopback_listening(port);
    match crate::remote::tunnel::host_forward_open(port, listening, std::time::Instant::now()) {
        Ok(()) => {
            tracing::info!("tunnel: open port={port} via=cli");
            to_json(&json!({ "forwarded": port }))
        }
        Err(error) => Ok(error_result(&format!(
            "port {port} refused ({})",
            error.code()
        ))),
    }
}

pub(crate) fn remote_tunnel_list_impl() -> Result<CallToolResult, McpError> {
    to_json(&json!({ "forwards": crate::remote::tunnel::host_forward_list() }))
}

pub(crate) fn remote_tunnel_close_impl(port: u16) -> Result<CallToolResult, McpError> {
    let closed = crate::remote::tunnel::host_forward_close(port);
    if closed {
        tracing::info!("tunnel: close port={port} reason=close via=cli");
    }
    to_json(&json!({ "closed": closed, "port": port }))
}

pub(crate) fn remote_pair_impl() -> Result<CallToolResult, McpError> {
    let dir = data_dir()?;
    // The one guard for every pair caller (CLI, TUI, direct admin route):
    // a refusal writes no pairing row and keeps the exact fix text.
    if let Err(error) = panel::ensure_pairable(&dir, &live::shared()) {
        return Ok(error_result(&format!("{error:#}")));
    }
    match panel::create_pairing(&dir) {
        Ok(pair) => to_json(&pair),
        Err(error) => Ok(error_result(&format!("remote pair: {error:#}"))),
    }
}

pub(crate) fn remote_set_enabled_impl(enabled: bool) -> Result<CallToolResult, McpError> {
    let dir = data_dir()?;
    match panel::set_enabled(&dir, enabled) {
        Ok(()) => {
            if !enabled {
                // Close every live peer at once so the reply reflects it;
                // the reaper repeats the pass within a second.
                let live = live::shared();
                let ids = live.live_devices();
                for id in &ids {
                    live.peers().close(id);
                }
                to_json(&json!({ "enabled": false, "closed": ids.len() }))
            } else {
                to_json(&json!({ "enabled": true }))
            }
        }
        Err(error) => Ok(error_result(&format!("remote set_enabled: {error:#}"))),
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<CallToolResult, McpError> {
    let value = serde_json::to_value(value).map_err(|error| {
        McpError::internal_error(format!("remote: could not serialize: {error}"), None)
    })?;
    Ok(build_json_result(&value))
}
