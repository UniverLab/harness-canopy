//! The token-authenticated admin route for the privileged `remote`
//! actions (audit finding F-01, second part): pairing, the switch, revokes,
//! trust adds and the three tunnel forward actions.
//!
//! Agents calling the MCP `remote` tool can no longer pair a device, trust
//! a guest, revoke a device or switch remote access on: those actions moved
//! here, behind the same daemon-token gate as `/mcp` plus an explicit
//! `"confirm": true` in the body. The CLI and the TUI are the only callers,
//! and both ask a human first. The route unwraps the MCP envelope — callers
//! never see a `CallToolResult`.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;
use serde_json::{json, Value};

use crate::daemon::handler::HandlerDeps;
use crate::daemon::handler_remote::{
    remote_pair_impl, remote_set_enabled_impl, remote_tunnel_close_impl,
    remote_tunnel_forward_impl, remote_tunnel_list_impl,
};
use crate::daemon::params::{
    RemoteRevokeParams, RemoteSetEnabledParams, RemoteTrustAddParams,
    RemoteTrustSetPermissionParams, RemoteTunnelCloseParams, RemoteTunnelForwardParams,
};
use crate::daemon::TaskTriggerHandler;
use crate::remote::panel::WriteSpec;

/// The `POST /admin/remote` method router, ungated: the caller wraps it
/// with `mcp_auth::authed_mcp_route` (the bearer-token gate, 401 shape
/// unchanged) and supplies `HandlerDeps` as state.
pub(crate) fn admin_remote_method_router() -> axum::routing::MethodRouter<HandlerDeps> {
    axum::routing::post(admin_remote_handler)
}

/// The token-gated `/admin/remote` router, ready to merge: the same
/// bearer-token gate as `/mcp` and nothing else; `/mcp` and
/// `/sessions/ws` are untouched. The handler builds per request from the
/// same deps the `/mcp` session factory closes over.
pub(crate) fn admin_remote_router<S>(
    data_dir: &std::path::Path,
    deps: &HandlerDeps,
) -> axum::Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let authed = super::mcp_auth::authed_mcp_route(admin_remote_method_router(), data_dir);
    axum::Router::new().route("/admin/remote", authed.with_state(deps.clone()))
}

/// One parsed `POST /admin/remote` call: the action plus its parameters.
/// `confirm` stays on the raw body — `set_enabled` with `enabled: false`
/// only reduces access, so it is the one call that needs no confirm.
struct AdminRemoteCall {
    action: String,
    enabled: Option<bool>,
    device_id: Option<String>,
    login: Option<String>,
    all_sessions: Option<bool>,
    sessions: Vec<String>,
    upload: bool,
    writes: Option<WriteSpec>,
    session: Option<String>,
    write: bool,
    port: Option<u16>,
}

/// The `400` answer for a request error: `{"error": <message>}`.
fn bad_request(message: impl Into<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(json!({ "error": message.into() })),
    )
        .into_response()
}

/// The `422` answer for a tool-level refusal (unknown device id, a panel
/// failure): `{"error": "<its text>"}`.
fn unprocessable(text: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        axum::Json(json!({ "error": text })),
    )
        .into_response()
}

/// The `500` answer for an MCP error or an unparsable result envelope.
fn server_error(message: impl Into<String>) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        axum::Json(json!({ "error": message.into() })),
    )
        .into_response()
}

/// Parse the request body into one call. Anything malformed — a body that
/// is not JSON, a missing or unknown action, missing or mistyped params —
/// is a `400`; the message names the problem. Params deserialize through
/// the same typed structs the MCP tool used, so the shapes stay identical.
fn parse_call(body: &[u8]) -> Result<(AdminRemoteCall, bool), String> {
    let value: Value = serde_json::from_slice(body).map_err(|_| "malformed body".to_string())?;
    let action = value
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing action".to_string())?;
    if !matches!(
        action,
        "pair"
            | "set_enabled"
            | "revoke"
            | "trust_add"
            | "trust_set_permission"
            | "tunnel_forward"
            | "tunnel_list"
            | "tunnel_close"
    ) {
        return Err(format!("unknown action: {action}"));
    }
    let mut call = AdminRemoteCall {
        action: action.to_string(),
        enabled: None,
        device_id: None,
        login: None,
        all_sessions: None,
        sessions: Vec::new(),
        upload: false,
        writes: None,
        session: None,
        write: false,
        port: None,
    };
    match action {
        "set_enabled" => {
            let params: RemoteSetEnabledParams = typed_param(&value, action)?;
            call.enabled = Some(params.enabled);
        }
        "revoke" => {
            let params: RemoteRevokeParams = typed_param(&value, action)?;
            call.device_id = Some(params.device_id);
        }
        "trust_add" => {
            let params: RemoteTrustAddParams = typed_param(&value, action)?;
            call.login = Some(params.login);
            call.all_sessions = Some(params.all_sessions);
            call.sessions = params.sessions.unwrap_or_default();
            call.upload = params.upload.unwrap_or(false);
            call.writes = write_spec(params.write, params.write_sessions);
        }
        "trust_set_permission" => {
            let params: RemoteTrustSetPermissionParams = typed_param(&value, action)?;
            call.login = Some(params.login);
            call.session = params
                .session
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty());
            call.write = params.write;
        }
        "tunnel_forward" => {
            let params: RemoteTunnelForwardParams = typed_param(&value, action)?;
            call.port = Some(params.port);
        }
        "tunnel_close" => {
            let params: RemoteTunnelCloseParams = typed_param(&value, action)?;
            call.port = Some(params.port);
        }
        _ => {}
    }
    let confirm = value
        .get("confirm")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok((call, confirm))
}

/// The write permissions a `trust_add` names: `None` when neither field is
/// sent (the stored permissions stay), else the spec the panel applies.
fn write_spec(write: Option<bool>, sessions: Option<Vec<String>>) -> Option<WriteSpec> {
    if write.is_none() && sessions.is_none() {
        return None;
    }
    Some(WriteSpec {
        all: write.unwrap_or(false),
        sessions: sessions.unwrap_or_default(),
    })
}

/// Deserialize the action's params through its typed struct (`action` and
/// `confirm` are ignored as unknown fields). A missing or mistyped param
/// is a `400` naming the action.
fn typed_param<T: serde::de::DeserializeOwned>(value: &Value, action: &str) -> Result<T, String> {
    serde_json::from_value(value.clone())
        .map_err(|error| format!("missing {action} param: {error}"))
}

/// Dispatch one confirmed call through the widened `remote_*`
/// implementations. The handler is built the way `build_mcp_router`'s
/// session factory builds it.
fn dispatch(deps: &HandlerDeps, call: &AdminRemoteCall) -> Result<CallToolResult, McpError> {
    match call.action.as_str() {
        "pair" => remote_pair_impl(),
        "set_enabled" => remote_set_enabled_impl(call.enabled.unwrap_or(false)),
        "tunnel_forward" => remote_tunnel_forward_impl(call.port.unwrap_or(0)),
        "tunnel_list" => remote_tunnel_list_impl(),
        "tunnel_close" => remote_tunnel_close_impl(call.port.unwrap_or(0)),
        "revoke" => {
            let handler = TaskTriggerHandler::with_deps(deps.clone());
            handler.remote_revoke_impl(call.device_id.as_deref().unwrap_or_default().trim())
        }
        "trust_set_permission" => {
            let handler = TaskTriggerHandler::with_deps(deps.clone());
            handler.remote_trust_set_permission_impl(
                call.login.as_deref().unwrap_or_default().trim(),
                call.session.as_deref(),
                call.write,
            )
        }
        "trust_add" => {
            let handler = TaskTriggerHandler::with_deps(deps.clone());
            handler.remote_trust_add_impl(
                call.login.as_deref().unwrap_or_default().trim(),
                call.all_sessions.unwrap_or(false),
                &call.sessions,
                call.upload,
                call.writes.as_ref(),
            )
        }
        _ => unreachable!("parse_call only admits the admin actions"),
    }
}

/// The text of a tool result: the single text block, or `None` when the
/// envelope holds anything else.
fn result_text(result: &CallToolResult) -> Option<String> {
    if result.content.len() == 1 {
        result.content[0].as_text().map(|text| text.text.clone())
    } else {
        None
    }
}

/// Unwrap the MCP envelope into the HTTP contract: a clean result answers
/// `200` with the JSON parsed from its single text block; a tool-level
/// refusal answers `422`; an unparsable block is a `500`.
fn answer(result: Result<CallToolResult, McpError>) -> Response {
    match result {
        Err(error) => server_error(error.message.to_string()),
        Ok(result) if result.is_error == Some(true) => match result_text(&result) {
            Some(text) => unprocessable(&text),
            None => server_error("unreadable result"),
        },
        Ok(result) => match result_text(&result) {
            Some(text) => match serde_json::from_str::<Value>(&text) {
                Ok(body) => (StatusCode::OK, axum::Json(body)).into_response(),
                Err(_) => server_error("unreadable result"),
            },
            None => server_error("unreadable result"),
        },
    }
}

/// `POST /admin/remote` with `{"action": ..., <params>, "confirm": true}`.
/// Confirm is required for every action except `set_enabled` with
/// `enabled: false` and read-only `tunnel_list` (checked before anything
/// runs); anything else wrong with the request is a `400`. Any other method
/// answers `405` — the router only mounts `POST`.
async fn admin_remote_handler(
    State(deps): State<HandlerDeps>,
    body: axum::body::Bytes,
) -> Response {
    let (call, confirm) = match parse_call(&body) {
        Ok(parsed) => parsed,
        Err(message) => return bad_request(message),
    };
    let needs_confirm = !((call.action == "set_enabled" && call.enabled == Some(false))
        || call.action == "tunnel_list");
    if needs_confirm && !confirm {
        return bad_request("confirm required");
    }
    answer(dispatch(&deps, &call))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::test_support::HomeEnvGuard;

    const TEST_TOKEN: &str = "test-admin-token";

    /// One live `/admin/remote` server behind the real token gate, with
    /// `$HOME` pointed at a temp dir for the whole test. The guard and the
    /// temp dirs stay alive with the server.
    struct AdminServer {
        url: String,
        _home_guard: HomeEnvGuard,
        home: tempfile::TempDir,
        _gate: tempfile::TempDir,
        _scratch: tempfile::TempDir,
        db: Arc<crate::db::Database>,
    }

    fn test_deps(db: &Arc<crate::db::Database>, scratch: &std::path::Path) -> HandlerDeps {
        use crate::application::notification_service::{
            DefaultNotificationService, NotificationService,
        };
        let notif: Arc<dyn NotificationService> = Arc::new(DefaultNotificationService);
        let executor = Arc::new(crate::executor::Executor::new(
            Arc::clone(db),
            Arc::clone(&notif),
        ));
        let graph_engine = Arc::new(crate::graph_engine::GraphEngine::new(
            Arc::clone(db),
            Arc::clone(&notif),
        ));
        let watcher_engine = Arc::new(crate::watchers::WatcherEngine::new(
            Arc::clone(db),
            Arc::clone(&executor),
            Arc::clone(&graph_engine),
        ));
        let ingestion = Arc::new(crate::rag::ingestion::IngestionManager::new(
            Arc::clone(db),
            scratch.to_path_buf(),
        ));
        let dynamic_skills = Arc::new(crate::dynamic_skills::SkillStore::new(
            scratch.join("skills"),
            Vec::new(),
            15,
        ));
        HandlerDeps {
            db: Arc::clone(db),
            executor,
            watcher_engine,
            scheduler_notify: Arc::new(tokio::sync::Notify::new()),
            scheduled_prompt_notify: Arc::new(tokio::sync::Notify::new()),
            graph_engine,
            notification_service: notif,
            ingestion,
            dynamic_skills,
            shelf: crate::sessions::shelf::ShelfStore::for_test(db),
            hub: None,
            held_sends: None,
            start_time: std::time::Instant::now(),
            port: 0,
        }
    }

    async fn spawn_admin() -> AdminServer {
        let home = tempfile::tempdir().expect("home dir");
        let home_guard = HomeEnvGuard::set(home.path());
        let gate = tempfile::tempdir().expect("gate dir");
        std::fs::write(
            gate.path().join(crate::sessions::auth::TOKEN_FILE_NAME),
            TEST_TOKEN,
        )
        .expect("token file");
        let scratch = tempfile::tempdir().expect("db dir");
        let db =
            Arc::new(crate::db::Database::new(&scratch.path().join("test.db")).expect("test db"));
        let deps = test_deps(&db, scratch.path());
        let authed =
            crate::daemon::mcp_auth::authed_mcp_route(admin_remote_method_router(), gate.path());
        let router = axum::Router::new().route("/admin/remote", authed.with_state(deps));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!(
            "http://127.0.0.1:{}/admin/remote",
            listener.local_addr().expect("port").port()
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        AdminServer {
            url,
            _home_guard: home_guard,
            home,
            _gate: gate,
            _scratch: scratch,
            db,
        }
    }

    async fn post(
        server: &AdminServer,
        token: Option<&str>,
        body: &serde_json::Value,
    ) -> reqwest::Response {
        let mut request = reqwest::Client::new().post(&server.url).json(body);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        request.send().await.expect("post admin")
    }

    async fn error_body(response: reqwest::Response) -> (u16, serde_json::Value) {
        let status = response.status().as_u16();
        let body = response
            .json::<serde_json::Value>()
            .await
            .expect("json body");
        (status, body)
    }

    fn pair_device(db: &Arc<crate::db::Database>, label: &str) -> String {
        crate::remote::devices::RemoteDevices::new(db.as_ref().clone())
            .pair(
                format!("test spki for {label}").into_bytes(),
                label,
                "octocat",
                "2026-01-01T00:00:00Z",
            )
            .expect("pair the device")
            .id
    }

    #[tokio::test]
    async fn no_token_answers_401() {
        let server = spawn_admin().await;
        let response = post(
            &server,
            None,
            &serde_json::json!({ "action": "pair", "confirm": true }),
        )
        .await;
        assert_eq!(response.status().as_u16(), 401);
    }

    #[tokio::test]
    async fn wrong_token_answers_401() {
        let server = spawn_admin().await;
        let response = post(
            &server,
            Some("wrong-token"),
            &serde_json::json!({ "action": "pair", "confirm": true }),
        )
        .await;
        assert_eq!(response.status().as_u16(), 401);
    }

    #[tokio::test]
    async fn every_privileged_action_needs_confirm() {
        let server = spawn_admin().await;
        for body in [
            serde_json::json!({ "action": "pair" }),
            serde_json::json!({ "action": "set_enabled", "enabled": true }),
            serde_json::json!({ "action": "revoke", "device_id": "bfcba2b742a807bb" }),
            serde_json::json!({ "action": "trust_add", "login": "octocat", "all_sessions": true }),
            serde_json::json!({ "action": "tunnel_forward", "port": 18081 }),
            serde_json::json!({ "action": "tunnel_close", "port": 18081 }),
        ] {
            let (status, body) = error_body(post(&server, Some(TEST_TOKEN), &body).await).await;
            assert_eq!(status, 400, "{body}");
            assert_eq!(
                body.get("error").and_then(Value::as_str),
                Some("confirm required")
            );
        }
    }

    #[tokio::test]
    async fn set_enabled_false_needs_no_confirm() {
        let server = spawn_admin().await;
        let response = post(
            &server,
            Some(TEST_TOKEN),
            &serde_json::json!({ "action": "set_enabled", "enabled": false }),
        )
        .await;
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(
            response.json::<serde_json::Value>().await.expect("json"),
            serde_json::json!({ "enabled": false, "closed": 0 })
        );
    }

    #[tokio::test]
    async fn unknown_action_malformed_body_and_missing_params_are_400() {
        let server = spawn_admin().await;
        let (status, body) = error_body(
            post(
                &server,
                Some(TEST_TOKEN),
                &serde_json::json!({ "action": "status", "confirm": true }),
            )
            .await,
        )
        .await;
        assert_eq!(status, 400, "{body}");
        assert!(body
            .get("error")
            .and_then(Value::as_str)
            .is_some_and(|error| error.contains("unknown action")));

        let raw = reqwest::Client::new()
            .post(&server.url)
            .bearer_auth(TEST_TOKEN)
            .body("not json")
            .send()
            .await
            .expect("post raw");
        assert_eq!(raw.status().as_u16(), 400);

        let (status, body) = error_body(
            post(
                &server,
                Some(TEST_TOKEN),
                &serde_json::json!({ "action": "revoke", "confirm": true }),
            )
            .await,
        )
        .await;
        assert_eq!(status, 400, "{body}");
        assert!(
            body.get("error")
                .and_then(Value::as_str)
                .is_some_and(|error| error.contains("revoke") && error.contains("device_id")),
            "{body}"
        );
    }

    #[tokio::test]
    async fn other_methods_answer_405() {
        let server = spawn_admin().await;
        let response = reqwest::Client::new()
            .get(&server.url)
            .bearer_auth(TEST_TOKEN)
            .send()
            .await
            .expect("get admin");
        assert_eq!(response.status().as_u16(), 405);
    }

    #[tokio::test]
    async fn pair_returns_the_pairing_view() {
        let server = spawn_admin().await;
        sign_in_and_enable(server.home.path());
        crate::remote::live::shared().set_phase(crate::remote::live::RelayPhase::Connected);
        let response = post(
            &server,
            Some(TEST_TOKEN),
            &serde_json::json!({ "action": "pair", "confirm": true }),
        )
        .await;
        crate::remote::live::shared().set_phase(crate::remote::live::RelayPhase::Off);
        assert_eq!(response.status().as_u16(), 200);
        let body = response.json::<serde_json::Value>().await.expect("json");
        for key in ["code", "link", "expires_at", "qr"] {
            assert!(body.get(key).is_some(), "pairing has {key}: {body}");
        }
        assert!(
            server
                .home
                .path()
                .join(".canopy/remote/pairing.json")
                .exists(),
            "the code is written under the temp HOME, never the real one"
        );
    }

    /// Signed in, switched on and connected: the only state that mints a
    /// code. Every helper below leaves the temp HOME exactly as it found
    /// it except for the identity and switch it sets up.
    fn sign_in_and_enable(home: &std::path::Path) {
        let data_dir = home.join(".canopy");
        crate::remote::auth::save_identity(
            &data_dir,
            &crate::remote::auth::GitHubIdentity {
                token: "[REDACTED]".to_string(),
                login: "octocat".to_string(),
                id: 1,
            },
        )
        .expect("identity");
        crate::remote::panel::set_enabled(&data_dir, true).expect("on");
    }

    /// One `pair` refusal: the exact fix text, a 422, and no pairing row.
    async fn refused_pair(server: &AdminServer, expected: &str) {
        let (status, body) = error_body(
            post(
                server,
                Some(TEST_TOKEN),
                &serde_json::json!({ "action": "pair", "confirm": true }),
            )
            .await,
        )
        .await;
        assert_eq!(status, 422, "{body}");
        assert_eq!(
            body.get("error").and_then(Value::as_str),
            Some(expected),
            "{body}"
        );
        assert!(
            !server
                .home
                .path()
                .join(".canopy/remote/pairing.json")
                .exists(),
            "a refusal writes no pairing row: {body}"
        );
    }

    #[tokio::test]
    async fn pair_refuses_while_signed_out() {
        let server = spawn_admin().await;
        crate::remote::live::shared().set_phase(crate::remote::live::RelayPhase::Off);
        refused_pair(&server, "not signed in: run 'canopy remote login'").await;
    }

    #[tokio::test]
    async fn pair_refuses_while_remote_is_off() {
        let server = spawn_admin().await;
        let data_dir = server.home.path().join(".canopy");
        crate::remote::auth::save_identity(
            &data_dir,
            &crate::remote::auth::GitHubIdentity {
                token: "[REDACTED]".to_string(),
                login: "octocat".to_string(),
                id: 1,
            },
        )
        .expect("identity");
        crate::remote::live::shared().set_phase(crate::remote::live::RelayPhase::Connected);
        refused_pair(&server, "remote is off: run 'canopy remote on'").await;
        crate::remote::live::shared().set_phase(crate::remote::live::RelayPhase::Off);
    }

    #[tokio::test]
    async fn pair_refuses_while_the_relay_is_not_connected() {
        let server = spawn_admin().await;
        sign_in_and_enable(server.home.path());
        crate::remote::live::shared().set_phase(crate::remote::live::RelayPhase::Connecting);
        refused_pair(
            &server,
            "remote is on but not connected to the relay yet (state: connecting); wait a few seconds and retry, or check 'canopy remote status'",
        )
        .await;
        crate::remote::live::shared().set_phase(crate::remote::live::RelayPhase::Off);
    }

    #[tokio::test]
    async fn set_enabled_true_returns_enabled() {
        let server = spawn_admin().await;
        let response = post(
            &server,
            Some(TEST_TOKEN),
            &serde_json::json!({ "action": "set_enabled", "enabled": true, "confirm": true }),
        )
        .await;
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(
            response.json::<serde_json::Value>().await.expect("json"),
            serde_json::json!({ "enabled": true })
        );
    }

    #[tokio::test]
    async fn revoke_round_trip_and_unknown_id_is_422() {
        let server = spawn_admin().await;
        let id = pair_device(&server.db, "laptop");
        let response = post(
            &server,
            Some(TEST_TOKEN),
            &serde_json::json!({ "action": "revoke", "device_id": id, "confirm": true }),
        )
        .await;
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(
            response.json::<serde_json::Value>().await.expect("json"),
            serde_json::json!({ "revoked": id, "closed": 0 })
        );

        // A live peer reports `closed: 1` and is cancelled at once. This
        // This test holds the `HomeEnvGuard` lock for its whole life, so no other
        // test that sets `HOME` can close the shared peers in between.
        let live_id = pair_device(&server.db, "live laptop");
        let live = crate::remote::live::shared();
        let token = std::sync::Arc::new(tokio_util::sync::CancellationToken::new());
        let (control, _inbox) = tokio::sync::mpsc::unbounded_channel();
        assert!(live
            .peers()
            .register(&live_id, "d:live", token.clone(), control));
        let response = post(
            &server,
            Some(TEST_TOKEN),
            &serde_json::json!({ "action": "revoke", "device_id": live_id, "confirm": true }),
        )
        .await;
        assert_eq!(response.status().as_u16(), 200);
        assert_eq!(
            response.json::<serde_json::Value>().await.expect("json"),
            serde_json::json!({ "revoked": live_id, "closed": 1 })
        );
        assert!(token.is_cancelled(), "revoke closes the live peer at once");
        live.peers().close(&live_id);

        let (status, body) = error_body(
            post(
                &server,
                Some(TEST_TOKEN),
                &serde_json::json!({
                    "action": "revoke",
                    "device_id": "missingdevice00",
                    "confirm": true,
                }),
            )
            .await,
        )
        .await;
        assert_eq!(status, 422, "{body}");
        assert!(
            body.get("error")
                .and_then(Value::as_str)
                .is_some_and(|error| error.contains("no paired device")),
            "{body}"
        );
    }

    #[test]
    fn tunnel_actions_parse_with_their_ports() {
        let (call, confirm) =
            parse_call(br#"{"action":"tunnel_forward","port":18081,"confirm":true}"#)
                .expect("tunnel_forward parses");
        assert_eq!(call.action, "tunnel_forward");
        assert_eq!(call.port, Some(18081));
        assert!(confirm);
        let (call, _) = parse_call(br#"{"action":"tunnel_close","port":18081,"confirm":true}"#)
            .expect("tunnel_close parses");
        assert_eq!(call.port, Some(18081));
        let (call, confirm) = parse_call(br#"{"action":"tunnel_list"}"#).expect("list parses");
        assert_eq!(call.action, "tunnel_list");
        assert!(!confirm, "the read-only list needs no confirm");
    }

    #[tokio::test]
    async fn trust_add_returns_the_profile() {
        let server = spawn_admin().await;
        let response = post(
            &server,
            Some(TEST_TOKEN),
            &serde_json::json!({
                "action": "trust_add",
                "login": "octocat",
                "all_sessions": true,
                "confirm": true,
            }),
        )
        .await;
        assert_eq!(response.status().as_u16(), 200);
        let body = response.json::<serde_json::Value>().await.expect("json");
        assert_eq!(body.get("login").and_then(Value::as_str), Some("octocat"));
    }

    #[test]
    fn trust_set_permission_parses_write_text_and_a_blank_session() {
        let (call, _) = parse_call(
            br#"{"action":"trust_set_permission","login":"guest","session":"  ","write":"true"}"#,
        )
        .expect("parses");
        assert_eq!(call.session, None, "a blank session means all sessions");
        assert!(call.write);
        let (call, _) = parse_call(
            br#"{"action":"trust_set_permission","login":"guest","session":" beta ","write":false}"#,
        )
        .expect("parses");
        assert_eq!(call.session.as_deref(), Some("beta"));
        assert!(!call.write);
        assert!(parse_call(
            br#"{"action":"trust_set_permission","login":"guest","write":"maybe"}"#
        )
        .is_err());
    }

    #[tokio::test]
    async fn trust_set_permission_stores_the_permission_and_the_listing_returns_it() {
        let server = spawn_admin().await;
        let added = post(
            &server,
            Some(TEST_TOKEN),
            &serde_json::json!({
                "action": "trust_add",
                "login": "guest",
                "all_sessions": false,
                "sessions": ["alpha", "beta"],
                "confirm": true,
            }),
        )
        .await;
        assert_eq!(added.status().as_u16(), 200);
        let response = post(
            &server,
            Some(TEST_TOKEN),
            &serde_json::json!({
                "action": "trust_set_permission",
                "login": "guest",
                "session": "beta",
                "write": "true",
                "confirm": true,
            }),
        )
        .await;
        assert_eq!(response.status().as_u16(), 200);
        let body = response.json::<serde_json::Value>().await.expect("json");
        assert_eq!(
            body["session_permissions"],
            serde_json::json!([["alpha", false], ["beta", true]]),
            "{body}"
        );
        let stored = server
            .db
            .get_trust("guest")
            .expect("read")
            .expect("trusted");
        assert!(stored
            .session_permissions
            .contains(&("beta".to_string(), true)));
    }
}
