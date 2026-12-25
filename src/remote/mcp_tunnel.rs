//! Remote MCP phase 1: answering one `mcp_req` tunneled from
//! `remote.univerlab.org` by forwarding it to this daemon's local `/mcp`.
//!
//! Order of checks for every request: the token (hash row, not revoked, not
//! expired), the inbound size cap, the method and scope allowlist
//! ([`super::mcp_scope`]), the in-flight cap, then the forward under a
//! timeout. The reply body is redacted and size-checked before it leaves.
//! The scopes come from the local token row, never from the relay frame.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{Semaphore, SemaphorePermit};

use super::mcp_scope;
use super::mcp_token_sync::{WIRE_HOST, WIRE_OAUTH};
use super::workspace;
use crate::daemon::bridge::{
    close_daemon_session_with_token, forward_request_with_token, DaemonReply,
};
use crate::daemon::handler_seeds_skills::redact_sensitive_value;
use crate::db::remote_mcp_tokens::{RemoteMcpToken, ORIGIN_CLI, ORIGIN_OAUTH};
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::sessions::auth::token_path;

/// The refusal for an OAuth call while `remote.mcp_oauth` is empty.
pub const OAUTH_OFF: &str =
    "OAuth access is off on this computer; turn it on with: canopy remote mcp oauth read,orchestrate";

/// Largest inbound `body` the tunnel forwards: 256 KiB.
pub const MAX_INBOUND_BYTES: usize = 256 * 1024;
/// Largest outbound `body` the tunnel returns: 512 KiB.
pub const MAX_OUTBOUND_BYTES: usize = 512 * 1024;
/// Wall-clock budget for one forwarded call.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Remote MCP calls allowed in flight at once. A call over the cap is refused
/// at once, not queued.
pub const MAX_IN_FLIGHT: usize = 10;

/// A refusal with the HTTP-style status the relay reports to the caller.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub status: u16,
    pub body: Value,
}

impl Refusal {
    fn new(status: u16, error: &str) -> Self {
        Self {
            status,
            body: json!({ "error": error }),
        }
    }
}

/// Process-wide cap shared by every Remote MCP caller on this host.
fn in_flight() -> &'static Semaphore {
    static IN_FLIGHT: OnceLock<Semaphore> = OnceLock::new();
    IN_FLIGHT.get_or_init(|| Semaphore::new(MAX_IN_FLIGHT))
}

/// Take one in-flight slot, or `None` when the cap is reached.
pub fn try_claim(sem: &Semaphore) -> Option<SemaphorePermit<'_>> {
    sem.try_acquire().ok()
}

/// Build the `mcp_res` frame for one `mcp_req`. Never fails: every outcome,
/// including refusals, is a frame the relay can hand back to the caller.
pub async fn answer(db: &Database, data_dir: &Path, frame: &Value) -> Value {
    let req_id = frame
        .get("req_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let outcome = serve(db, data_dir, frame, in_flight()).await;
    let (status, body) = match outcome {
        Ok(body) => (200, body),
        Err(refusal) => (refusal.status, redact_sensitive_value(&refusal.body)),
    };
    json!({ "type": "mcp_res", "req_id": req_id, "status": status, "body": body })
}

/// One frame, end to end, against the in-flight cap `slots`.
pub(crate) async fn serve(
    db: &Database,
    data_dir: &Path,
    frame: &Value,
    slots: &Semaphore,
) -> Result<Value, Refusal> {
    let token = authorize(db, frame)?;
    let body = frame.get("body").cloned().unwrap_or(Value::Null);
    if serde_json::to_vec(&body).map_or(true, |bytes| bytes.len() > MAX_INBOUND_BYTES) {
        return Err(Refusal::new(413, "request body exceeds 256 KiB"));
    }
    let granted = granted_scopes(&token, data_dir, &body)?;
    check_call(&granted, &body)?;
    let permit =
        try_claim(slots).ok_or_else(|| Refusal::new(429, "too many in-flight remote MCP calls"))?;
    let reply = if workspace::handler::is_workspace_call(&body) {
        // `exec` waits on a shell for up to its timeout: keep that blocking
        // work off the async runtime's worker threads.
        let (db, dir, token_id) = (db.clone(), data_dir.to_path_buf(), token.token_id.clone());
        tokio::task::spawn_blocking(move || workspace::handler::reply(&db, &dir, &token_id, &body))
            .await
            .map_err(|_| Refusal::new(500, "workspace call failed"))
    } else {
        forward(data_dir, &body)
            .await
            .map(|reply| workspace::handler::advertise(&body, &granted, reply))
    };
    drop(permit);
    finish(&reply?)
}

/// The outbound gate: redact every string leaf, then enforce the 512 KiB cap
/// on what actually leaves the host.
pub(crate) fn finish(reply: &Value) -> Result<Value, Refusal> {
    let reply = redact_sensitive_value(reply);
    let size = serde_json::to_vec(&reply).map_or(usize::MAX, |bytes| bytes.len());
    if size > MAX_OUTBOUND_BYTES {
        return Err(Refusal::new(502, "response exceeds 512 KiB"));
    }
    Ok(reply)
}

/// The scopes this call may use. A host token has its own scopes and ignores
/// `remote.mcp_oauth`. An OAuth grant gets its scopes that the setting also
/// lists, counting only `read` and `orchestrate` on both sides; with no valid
/// scope in the setting every call is refused, with a JSON-RPC error.
pub(crate) fn granted_scopes(
    token: &RemoteMcpToken,
    data_dir: &Path,
    body: &Value,
) -> Result<Vec<String>, Refusal> {
    let granted = mcp_scope::parse_scopes(&token.scopes);
    if token.origin != ORIGIN_OAUTH {
        return Ok(granted);
    }
    let setting = mcp_scope::valid_oauth_setting(&CanopyConfig::load(data_dir).remote.mcp_oauth);
    if setting.is_empty() {
        let id = body.get("id").cloned().unwrap_or(Value::Null);
        return Err(jsonrpc_refusal(403, &id, -32603, OAUTH_OFF));
    }
    Ok(mcp_scope::oauth_allowed(&granted, &setting))
}

/// The live row for the frame's `origin` and `token_id`: `host` names a token
/// created on this computer, `oauth` a relay grant. Present, not revoked, not
/// expired. Anything else, including a missing or unknown origin, is a 401
/// with no detail about which check failed.
pub(crate) fn authorize(db: &Database, frame: &Value) -> Result<RemoteMcpToken, Refusal> {
    let unauthorized = || Refusal::new(401, "invalid remote MCP token");
    let token_id = frame
        .get("token_id")
        .and_then(Value::as_str)
        .ok_or_else(unauthorized)?;
    let origin = match frame.get("origin").and_then(Value::as_str) {
        Some(WIRE_HOST) => ORIGIN_CLI,
        Some(WIRE_OAUTH) => ORIGIN_OAUTH,
        _ => return Err(unauthorized()),
    };
    let token = db
        .get_remote_mcp_token_by_origin(origin, token_id)
        .ok()
        .flatten()
        .ok_or_else(unauthorized)?;
    if token.revoked_at.is_some() || is_expired(&token, chrono::Utc::now()) {
        return Err(unauthorized());
    }
    Ok(token)
}

/// Whether a token's `expires_at` has passed. An unparsable stamp counts as
/// expired: the tunnel fails closed.
pub(crate) fn is_expired(token: &RemoteMcpToken, now: chrono::DateTime<chrono::Utc>) -> bool {
    match token.expires_at.as_deref() {
        None => false,
        Some(stamp) => chrono::DateTime::parse_from_rfc3339(stamp)
            .map_or(true, |expires| now >= expires.with_timezone(&chrono::Utc)),
    }
}

/// The method and scope check for one JSON-RPC body. A `tools/call` is
/// checked by its tool name and `action`; `initialize` and `tools/list` by
/// their method name.
pub(crate) fn check_call(granted: &[String], body: &Value) -> Result<(), Refusal> {
    let id = body.get("id").cloned().unwrap_or(Value::Null);
    let method = body
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !mcp_scope::ALLOWED_METHODS.contains(&method) {
        return Err(jsonrpc_refusal(
            400,
            &id,
            -32601,
            "method not allowed over Remote MCP",
        ));
    }
    let (tool, action) = if method == "tools/call" {
        let params = body.get("params").unwrap_or(&Value::Null);
        let tool = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let action = params
            .get("arguments")
            .and_then(|args| args.get("action"))
            .and_then(Value::as_str);
        (tool, action)
    } else {
        (method, None)
    };
    mcp_scope::check_scope(granted, tool, action)
        .map_err(|message| jsonrpc_refusal(403, &id, -32603, &message))
}

fn jsonrpc_refusal(status: u16, id: &Value, code: i64, message: &str) -> Refusal {
    Refusal {
        status,
        body: json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message },
        }),
    }
}

/// The shared HTTP client. Its timeout is the per-request budget.
fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap_or_default()
    })
}

/// Agent id the tunnel announces to the daemon: the calls are Remote callers,
/// not a local agent.
const TUNNEL_AGENT_ID: &str = "remote-mcp";
/// Protocol version the tunnel's own handshake asks for.
const PROTOCOL_VERSION: &str = "2025-06-18";

/// Forward one body to this daemon's `/mcp` with the daemon token, under the
/// 30 s budget.
async fn forward(data_dir: &Path, body: &Value) -> Result<Value, Refusal> {
    let token = std::fs::read_to_string(token_path(data_dir))
        .map(|raw| raw.trim().to_string())
        .ok()
        .filter(|raw| !raw.is_empty())
        .ok_or_else(|| Refusal::new(503, "daemon token unavailable"))?;
    let endpoint = format!(
        "http://127.0.0.1:{}/mcp",
        crate::daemon::cli::configured_port(data_dir)
    );
    forward_to(&endpoint, &token, body).await
}

/// Run one caller body against the MCP endpoint at `endpoint`: the handshake
/// (`initialize`, `notifications/initialized`), the call under the session,
/// then the session is closed. A caller's own `initialize` is answered by the
/// handshake's result. Any daemon refusal is a 502; a timeout is a 504.
/// Every request carries the daemon token as the daemon auth header, set by
/// `bridge_auth::with_daemon_auth` inside `forward_request_with_token`.
pub(crate) async fn forward_to(
    endpoint: &str,
    token: &str,
    body: &Value,
) -> Result<Value, Refusal> {
    let deadline = tokio::time::Instant::now() + REQUEST_TIMEOUT;
    exchange(endpoint, Some(token.to_string()), body, deadline).await
}

/// The handshake, the call and the session close. The handshake and the call
/// share one `deadline`; the close runs whatever the outcome, so a timed-out
/// call never leaves its daemon session open.
async fn exchange(
    endpoint: &str,
    token: Option<String>,
    body: &Value,
    deadline: tokio::time::Instant,
) -> Result<Value, Refusal> {
    let client = client();
    let first = within(
        deadline,
        relay_step(client, endpoint, &handshake_line(body), None, token.clone()),
    )
    .await?;
    let session = first
        .session_id
        .clone()
        .ok_or_else(|| Refusal::new(502, "local MCP handler returned no session"))?;
    let outcome = within(
        deadline,
        run_under_session(client, endpoint, &session, token.clone(), body, first),
    )
    .await;
    close_daemon_session_with_token(client, endpoint, Some(&session), token).await;
    outcome
}

/// `fut` under the shared deadline; running out of budget is a 504.
async fn within<T>(
    deadline: tokio::time::Instant,
    fut: impl std::future::Future<Output = Result<T, Refusal>>,
) -> Result<T, Refusal> {
    tokio::time::timeout_at(deadline, fut)
        .await
        .unwrap_or_else(|_| Err(Refusal::new(504, "remote MCP call timed out")))
}

/// The `initialize` line to open the session with: the caller's own when it
/// sent one, else a neutral one the tunnel makes up.
fn handshake_line(body: &Value) -> String {
    if body.get("method").and_then(Value::as_str) == Some("initialize") {
        return body.to_string();
    }
    json!({
        "jsonrpc": "2.0",
        "id": "canopy-remote-init",
        "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "canopy-remote", "version": env!("CARGO_PKG_VERSION") },
        },
    })
    .to_string()
}

/// The session's second step and the caller's call. For a caller's own
/// `initialize`, the first reply is the answer and nothing more is sent.
async fn run_under_session(
    client: &reqwest::Client,
    endpoint: &str,
    session: &str,
    token: Option<String>,
    body: &Value,
    first: DaemonReply,
) -> Result<Value, Refusal> {
    if body.get("method").and_then(Value::as_str) == Some("initialize") {
        return pick_reply(&first.messages, body);
    }
    let initialized = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    relay_step(
        client,
        endpoint,
        &initialized.to_string(),
        Some(session),
        token.clone(),
    )
    .await?;
    let reply = relay_step(client, endpoint, &body.to_string(), Some(session), token).await?;
    pick_reply(&reply.messages, body)
}

/// One POST to the daemon; any failure is a 502 refusal.
async fn relay_step(
    client: &reqwest::Client,
    endpoint: &str,
    line: &str,
    session: Option<&str>,
    token: Option<String>,
) -> Result<DaemonReply, Refusal> {
    forward_request_with_token(client, endpoint, TUNNEL_AGENT_ID, line, session, token)
        .await
        .map_err(|_| Refusal::new(502, "local MCP handler refused or unreachable"))
}

/// The JSON-RPC message answering `body`: the one whose `id` matches, else the
/// first that parses. A reply with no message at all is a 502.
fn pick_reply(messages: &[String], body: &Value) -> Result<Value, Refusal> {
    let id = body.get("id").cloned().unwrap_or(Value::Null);
    let parsed: Vec<Value> = messages
        .iter()
        .filter_map(|message| serde_json::from_str::<Value>(message).ok())
        .collect();
    parsed
        .iter()
        .find(|message| message.get("id") == Some(&id))
        .or_else(|| parsed.first())
        .cloned()
        .ok_or_else(|| Refusal::new(502, "local MCP handler sent no reply"))
}
