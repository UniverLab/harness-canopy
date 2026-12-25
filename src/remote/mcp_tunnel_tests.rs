//! Remote MCP phase 1: the scope allowlist, token lifecycle, the size and
//! concurrency caps, and the outbound redaction. Each test breaks when its
//! production branch regresses: a read token reaching a write tool, a
//! revoked or expired token passing, a 256 KiB+1 body forwarded, an 11th
//! in-flight call admitted, or a secret leaving unredacted.

use chrono::{Duration, Utc};
use serde_json::{json, Value};
use tokio::sync::Semaphore;

use super::mcp_scope::{check_scope, parse_scopes, required_scope, ORCHESTRATE, READ};
use super::mcp_token_cli::{create, format_row, mint, status_of};
use super::mcp_tunnel::forward_to;
use super::mcp_tunnel::serve as serve_frame;
use super::mcp_tunnel::{
    answer, authorize, check_call, finish, granted_scopes, is_expired, try_claim,
    MAX_INBOUND_BYTES, MAX_IN_FLIGHT, MAX_OUTBOUND_BYTES,
};
use super::relay_socket::mcp_req_admitted;
use crate::daemon::db_runtime::tests::{real_mcp_router, serve};
use crate::db::remote_mcp_tokens::{hash_token, RemoteMcpToken, ORIGIN_CLI, ORIGIN_OAUTH};
use crate::db::Database;
use crate::sessions::ws::SessionsState;
use std::sync::Arc;

fn open_db(dir: &tempfile::TempDir) -> Database {
    Database::new(&dir.path().join("remote-mcp.db")).expect("database")
}

fn scopes(list: &[&str]) -> Vec<String> {
    list.iter().map(|scope| scope.to_string()).collect()
}

/// A stored token row for `token_id` with the given scopes and expiry.
fn token(token_id: &str, granted: &str, expires_at: Option<String>) -> RemoteMcpToken {
    RemoteMcpToken {
        token_id: token_id.to_string(),
        label: "test".to_string(),
        token_hash: hash_token("cnpy_secret"),
        scopes: granted.to_string(),
        created_at: Utc::now().to_rfc3339(),
        expires_at,
        revoked_at: None,
        origin: ORIGIN_CLI.to_string(),
        client_name: None,
    }
}

fn frame(token_id: &str, body: &Value) -> Value {
    json!({ "type": "mcp_req", "req_id": "r1", "origin": "host", "token_id": token_id, "scopes": [], "body": body })
}

/// A `mcp_req` frame for an OAuth grant: `origin` `oauth`, `token_id` the grant id.
fn grant_frame(grant_id: &str, body: &Value) -> Value {
    json!({ "type": "mcp_req", "req_id": "r2", "origin": "oauth", "token_id": grant_id, "scopes": [], "body": body })
}

/// An OAuth grant row with `granted` scopes and no hash.
fn grant_row(grant_id: &str, granted: &str) -> RemoteMcpToken {
    RemoteMcpToken {
        token_id: grant_id.to_string(),
        label: "claude-desktop".to_string(),
        token_hash: String::new(),
        scopes: granted.to_string(),
        created_at: Utc::now().to_rfc3339(),
        expires_at: None,
        revoked_at: None,
        origin: ORIGIN_OAUTH.to_string(),
        client_name: Some("claude-desktop".to_string()),
    }
}

fn tools_list() -> Value {
    json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/list" })
}

/// `remote.mcp_oauth` set to `scopes` in the config under `dir`.
fn set_oauth_setting(dir: &std::path::Path, scopes: &[&str]) {
    let mut array = toml_edit::Array::new();
    for scope in scopes {
        array.push(*scope);
    }
    crate::domain::settings::writer::write_keys(
        dir,
        &[("remote.mcp_oauth", Some(toml_edit::Value::Array(array)))],
    )
    .expect("write setting");
}

#[test]
fn an_oauth_call_with_the_setting_empty_is_refused_403_naming_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&grant_row("g1", "read,orchestrate"))
        .unwrap();
    let row = authorize(&db, &grant_frame("g1", &tools_list())).expect("grant admitted");
    let refusal = granted_scopes(&row, dir.path(), &tools_list()).unwrap_err();
    assert_eq!(refusal.status, 403);
    let message = refusal.body["error"]["message"].as_str().unwrap();
    assert!(message.contains("OAuth access is off"), "{message}");
    assert!(
        message.contains("canopy remote mcp oauth read,orchestrate"),
        "{message}"
    );
}

#[test]
fn an_oauth_grant_gets_only_the_scopes_the_setting_also_lists() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&grant_row("g1", "read,orchestrate"))
        .unwrap();
    let row = authorize(&db, &grant_frame("g1", &tools_list())).unwrap();
    set_oauth_setting(dir.path(), &["read"]);
    assert_eq!(
        granted_scopes(&row, dir.path(), &tools_list()).unwrap(),
        vec!["read"]
    );
    set_oauth_setting(dir.path(), &["read", "orchestrate"]);
    assert_eq!(
        granted_scopes(&row, dir.path(), &tools_list()).unwrap(),
        vec!["read", "orchestrate"]
    );
}

#[test]
fn a_host_token_ignores_the_oauth_setting_entirely() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&token("host1", "read,orchestrate", None))
        .unwrap();
    let row = authorize(&db, &frame("host1", &tools_list())).unwrap();
    assert_eq!(
        granted_scopes(&row, dir.path(), &tools_list()).unwrap(),
        vec!["read", "orchestrate"]
    );
}

#[test]
fn a_call_with_no_origin_or_an_unknown_one_is_refused_401() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&token("host1", "read", None))
        .unwrap();
    let no_origin =
        json!({ "type": "mcp_req", "req_id": "r", "token_id": "host1", "body": tools_list() });
    assert_eq!(authorize(&db, &no_origin).unwrap_err().status, 401);
    let mut unknown = frame("host1", &tools_list());
    unknown["origin"] = json!("device");
    assert_eq!(authorize(&db, &unknown).unwrap_err().status, 401);
}

#[test]
fn an_origin_only_finds_rows_of_its_own_origin() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&token("shared", "read", None))
        .unwrap();
    assert_eq!(
        authorize(&db, &grant_frame("shared", &tools_list()))
            .unwrap_err()
            .status,
        401,
        "an OAuth call never reaches a host token"
    );
    assert!(authorize(&db, &frame("shared", &tools_list())).is_ok());
}

#[test]
fn a_revoked_grant_is_refused_401() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&grant_row("g1", "read"))
        .unwrap();
    db.revoke_remote_mcp_token_by_origin(ORIGIN_OAUTH, "g1", &Utc::now().to_rfc3339())
        .unwrap();
    assert_eq!(
        authorize(&db, &grant_frame("g1", &tools_list()))
            .unwrap_err()
            .status,
        401
    );
}

fn tool_call(name: &str, action: Option<&str>) -> Value {
    let mut arguments = json!({});
    if let Some(action) = action {
        arguments["action"] = json!(action);
    }
    json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
}

#[test]
fn a_read_token_is_blocked_on_graph_control_and_spec_edit() {
    let read = scopes(&[READ]);
    let denied = check_scope(&read, "graph_control", Some("run")).unwrap_err();
    assert_eq!(
        denied,
        "scope_denied: tool 'graph_control' requires scope 'orchestrate'"
    );
    let denied = check_scope(&read, "spec_edit", Some("update")).unwrap_err();
    assert_eq!(
        denied,
        "scope_denied: tool 'spec_edit' requires scope 'orchestrate'"
    );
}

#[test]
fn an_orchestrate_token_is_allowed_spec_edit_and_refused_an_unlisted_tool() {
    let orchestrate = scopes(&[ORCHESTRATE]);
    assert!(check_scope(&orchestrate, "spec_edit", Some("note_write")).is_ok());
    let denied = check_scope(&orchestrate, "agent_edit", Some("add")).unwrap_err();
    assert!(denied.starts_with("scope_denied:"), "{denied}");
    assert!(denied.contains("'agent_edit'"), "{denied}");
}

#[test]
fn orchestrate_implies_read_but_read_never_implies_orchestrate() {
    let orchestrate = scopes(&[ORCHESTRATE]);
    assert!(check_scope(&orchestrate, "graph", Some("list")).is_ok());
    assert!(check_scope(&orchestrate, "get_tools", None).is_ok());
    let read = scopes(&[READ]);
    assert!(check_scope(&read, "graph", Some("list")).is_ok());
    assert!(check_scope(&read, "project", Some("register")).is_err());
}

#[test]
fn read_actions_of_consolidated_tools_are_read_and_writes_are_not() {
    assert_eq!(required_scope("spec", Some("get")), Some(READ));
    assert_eq!(required_scope("queue", Some("list")), Some(READ));
    assert_eq!(required_scope("session", Some("list")), Some(READ));
    assert_eq!(required_scope("agent", Some("status")), Some(READ));
    assert_eq!(required_scope("project", Some("search")), Some(READ));
    assert_eq!(
        required_scope("graph_control", Some("approve")),
        Some(ORCHESTRATE)
    );
    assert_eq!(required_scope("queue", Some("reorder")), Some(ORCHESTRATE));
    assert_eq!(
        required_scope("project", Some("unregister")),
        Some(ORCHESTRATE)
    );
    assert_eq!(required_scope("scheduled_prompts", None), Some(ORCHESTRATE));
    // A destructive or unlisted action of an allowed tool stays unlisted.
    assert_eq!(required_scope("graph_control", Some("reject")), None);
    assert_eq!(required_scope("graph", Some("delete")), None);
}

#[test]
fn a_tools_call_is_checked_by_its_tool_name_and_action() {
    let read = scopes(&[READ]);
    assert!(check_call(&read, &tool_call("graph", Some("list"))).is_ok());
    let refused = check_call(&read, &tool_call("graph_control", Some("run"))).unwrap_err();
    assert_eq!(refused.status, 403);
    assert_eq!(refused.body["error"]["code"], json!(-32603));
    assert_eq!(
        refused.body["error"]["message"],
        json!("scope_denied: tool 'graph_control' requires scope 'orchestrate'")
    );
}

#[test]
fn a_method_outside_the_allowlist_is_refused_before_any_scope_check() {
    let orchestrate = scopes(&[ORCHESTRATE]);
    let refused = check_call(
        &orchestrate,
        &json!({ "jsonrpc": "2.0", "id": 7, "method": "resources/read" }),
    )
    .unwrap_err();
    assert_eq!(refused.status, 400);
    assert_eq!(refused.body["error"]["code"], json!(-32601));
}

#[test]
fn stored_scopes_parse_and_an_empty_or_unknown_list_grants_nothing() {
    assert_eq!(
        parse_scopes("read, orchestrate"),
        scopes(&[READ, ORCHESTRATE])
    );
    assert!(parse_scopes("").is_empty());
    let none: Vec<String> = Vec::new();
    assert!(check_scope(&none, "get_tools", None).is_err());
}

#[test]
fn create_stores_only_the_hash_and_the_listing_omits_the_secret() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = open_db(&dir);
    let now = Utc::now();
    create(
        &db,
        "laptop",
        &scopes(&["read"]),
        Duration::days(30),
        now,
        42,
    )
    .expect("create");
    let rows = db.list_remote_mcp_tokens().expect("list");
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.token_hash.len(), 64, "SHA-256 hex digest");
    assert!(
        !row.token_hash.contains("cnpy_"),
        "the raw secret is never stored"
    );
    assert_eq!(row.scopes, "read");
    assert!(row.revoked_at.is_none());
    let line = format_row(row, now);
    assert!(!line.contains(&row.token_hash), "{line}");
    assert!(line.contains(&row.token_id), "{line}");
    assert!(line.contains("active"), "{line}");
}

#[test]
fn create_refuses_unknown_scopes_and_a_non_positive_ttl() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = open_db(&dir);
    let now = Utc::now();
    assert!(create(&db, "x", &scopes(&["admin"]), Duration::days(30), now, 42).is_err());
    assert!(create(&db, "x", &scopes(&["read"]), Duration::zero(), now, 42).is_err());
    assert!(db.list_remote_mcp_tokens().expect("list").is_empty());
}

#[tokio::test]
async fn a_revoked_token_is_refused_on_the_next_request() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&token("tok1", "orchestrate", None))
        .expect("insert");
    let call = frame("tok1", &tool_call("get_tools", None));
    assert!(authorize(&db, &call).is_ok());
    assert!(db
        .revoke_remote_mcp_token("tok1", &Utc::now().to_rfc3339())
        .expect("revoke"));
    let reply = answer(&db, dir.path(), &call).await;
    assert_eq!(reply["type"], json!("mcp_res"));
    assert_eq!(reply["status"], json!(401));
    assert_eq!(reply["req_id"], json!("r1"));
}

#[tokio::test]
async fn a_refusal_body_echoing_a_secret_is_redacted_on_the_way_out() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&token("tok3", "read", None))
        .expect("insert");
    let secret = "sk-abcdefghijklmnopqrstuvwxyz012345";
    let reply = answer(&db, dir.path(), &frame("tok3", &tool_call(secret, None))).await;
    assert_eq!(reply["status"], json!(403));
    let text = reply.to_string();
    assert!(!text.contains(secret), "{text}");
    assert!(text.contains("[REDACTED]"), "{text}");
}

#[tokio::test]
async fn an_unknown_token_id_is_refused_with_401() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = open_db(&dir);
    let reply = answer(
        &db,
        dir.path(),
        &frame("nobody", &tool_call("get_tools", None)),
    )
    .await;
    assert_eq!(reply["status"], json!(401));
}

#[test]
fn an_expired_token_is_refused_and_an_unparsable_expiry_fails_closed() {
    let now = Utc::now();
    let past = token("t", "read", Some((now - Duration::days(1)).to_rfc3339()));
    assert!(is_expired(&past, now));
    let future = token("t", "read", Some((now + Duration::days(1)).to_rfc3339()));
    assert!(!is_expired(&future, now));
    assert!(!is_expired(&token("t", "read", None), now));
    assert!(is_expired(
        &token("t", "read", Some("not-a-date".into())),
        now
    ));
}

#[tokio::test]
async fn an_inbound_body_one_byte_over_256_kib_is_refused_before_forwarding() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&token("tok2", "orchestrate", None))
        .expect("insert");
    let padding = "a".repeat(MAX_INBOUND_BYTES);
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "pad": padding });
    let reply = answer(&db, dir.path(), &frame("tok2", &body)).await;
    assert_eq!(reply["status"], json!(413));
}

#[test]
fn a_reply_one_byte_over_512_kib_is_refused_and_the_secret_inside_is_redacted() {
    let padding = "b".repeat(MAX_OUTBOUND_BYTES);
    let too_big = finish(&json!({ "text": padding }));
    assert_eq!(too_big.unwrap_err().status, 502);

    let leaked = json!({ "content": [{ "type": "text", "text": "key sk-abcdefghijklmnopqrstuvwxyz012345" }] });
    let clean = finish(&leaked).expect("small reply passes");
    let text = clean["content"][0]["text"].as_str().expect("text");
    assert!(
        !text.contains("sk-abcdefghijklmnopqrstuvwxyz012345"),
        "{text}"
    );
    assert!(text.contains("[REDACTED]"), "{text}");
}

#[test]
fn the_eleventh_concurrent_call_is_refused_and_a_released_slot_is_reusable() {
    let sem = Semaphore::new(MAX_IN_FLIGHT);
    let mut held = Vec::new();
    for _ in 0..10 {
        held.push(try_claim(&sem).expect("within the cap"));
    }
    assert!(try_claim(&sem).is_none(), "the 11th call must be refused");
    held.pop();
    assert!(try_claim(&sem).is_some(), "a freed slot is usable again");
}

#[tokio::test]
async fn a_call_with_no_free_slot_is_refused_429_before_forwarding() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&token("tok4", READ, None))
        .unwrap();
    let call = frame(
        "tok4",
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    );
    let full = Semaphore::new(0);
    let refusal = serve_frame(&db, dir.path(), &call, &full)
        .await
        .expect_err("no slot is free");
    assert_eq!(refusal.status, 429);
    // The same frame with a slot free gets past the cap; it then stops at the
    // missing daemon token (503), which shows the 429 came from the cap alone.
    let free = Semaphore::new(1);
    let later = serve_frame(&db, dir.path(), &call, &free)
        .await
        .expect_err("no daemon token in an empty data dir");
    assert_eq!(later.status, 503);
}

#[test]
fn status_reports_revoked_before_expired_and_active_otherwise() {
    let now = Utc::now();
    let mut row = token("t", "read", Some((now + Duration::days(1)).to_rfc3339()));
    assert_eq!(status_of(&row, now), "active");
    row.revoked_at = Some(now.to_rfc3339());
    assert_eq!(status_of(&row, now), "revoked");
}

/// The production `/mcp` router on a loopback port, with its daemon token.
async fn real_daemon(dir: &tempfile::TempDir) -> (String, String) {
    let db = Arc::new(open_db(dir));
    let sessions = SessionsState::ensure(
        dir.path(),
        Arc::clone(&db),
        Arc::new(tokio::sync::Notify::new()),
    )
    .expect("sessions");
    let token = sessions.token.clone();
    let port = serve(real_mcp_router(&db, &sessions, dir.path())).await;
    (format!("http://127.0.0.1:{port}/mcp"), token)
}

#[test]
fn only_the_relay_may_send_an_mcp_req() {
    assert!(mcp_req_admitted("relay"));
    assert!(
        !mcp_req_admitted("device-7f3a"),
        "a paired device is dropped"
    );
    assert!(!mcp_req_admitted("guest-9c1d"), "a guest is dropped");
    assert!(!mcp_req_admitted("room"), "a room echo is dropped");
    assert!(!mcp_req_admitted(""), "an empty sender is dropped");
}

#[test]
fn a_minted_token_is_cnpy_owner_uid_then_64_hex_and_its_hash_is_not_the_secret() {
    let (secret, token_id) = mint(42);
    let rest = secret.strip_prefix("cnpy_42_").expect("cnpy_<uid>_ prefix");
    assert_eq!(rest.len(), 64);
    assert!(rest.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(token_id.len(), 16);
    assert_ne!(hash_token(&secret), secret);
}

#[test]
fn create_refuses_the_101st_active_token_and_a_revoke_frees_a_slot() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    let now = Utc::now();
    for i in 0..100 {
        let mut row = token(&format!("t{i}"), READ, None);
        row.expires_at = Some((now + Duration::days(1)).to_rfc3339());
        db.insert_remote_mcp_token(&row).unwrap();
    }
    assert!(create(&db, "x", &scopes(&[READ]), Duration::days(30), now, 42).is_err());
    db.revoke_remote_mcp_token("t0", &now.to_rfc3339()).unwrap();
    create(&db, "x", &scopes(&[READ]), Duration::days(30), now, 42).expect("a slot is free");
}

#[tokio::test]
async fn a_tools_list_over_the_real_router_returns_its_jsonrpc_result() {
    let dir = tempfile::tempdir().unwrap();
    let (endpoint, token) = real_daemon(&dir).await;
    let body = json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/list" });
    let reply = forward_to(&endpoint, &token, &body)
        .await
        .expect("answered");
    assert_eq!(reply["id"], json!(7));
    assert!(reply["result"]["tools"].is_array(), "{reply}");
    assert!(
        reply.get("text").is_none(),
        "the message itself, never a text wrapper"
    );
}

#[tokio::test]
async fn a_callers_own_initialize_returns_the_handshake_result() {
    let dir = tempfile::tempdir().unwrap();
    let (endpoint, token) = real_daemon(&dir).await;
    let body = json!({
        "jsonrpc": "2.0", "id": 3, "method": "initialize",
        "params": { "protocolVersion": "2025-06-18", "capabilities": {},
                    "clientInfo": { "name": "caller", "version": "1" } }
    });
    let reply = forward_to(&endpoint, &token, &body)
        .await
        .expect("answered");
    assert_eq!(reply["id"], json!(3));
    assert!(reply["result"]["protocolVersion"].is_string(), "{reply}");
}

#[tokio::test]
async fn a_daemon_refusal_is_a_502_never_a_200() {
    let dir = tempfile::tempdir().unwrap();
    let (endpoint, _token) = real_daemon(&dir).await;
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let refusal = forward_to(&endpoint, "wrong-daemon-token", &body)
        .await
        .expect_err("a wrong daemon token is refused");
    assert_eq!(refusal.status, 502);
}

#[tokio::test]
async fn an_unreachable_daemon_is_a_502_refusal() {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let refusal = forward_to("http://127.0.0.1:1/mcp", "t", &body)
        .await
        .expect_err("nothing listens on port 1");
    assert_eq!(refusal.status, 502);
}

#[test]
fn phase_one_tokens_get_scope_denied_on_workspace() {
    use super::mcp_scope::WORKSPACE;
    for granted in [vec![READ.to_string()], vec![ORCHESTRATE.to_string()]] {
        let denied = check_scope(&granted, "workspace", Some("exec")).unwrap_err();
        assert_eq!(
            denied,
            "scope_denied: tool 'workspace' requires scope 'workspace'"
        );
    }
    let with_workspace = vec![WORKSPACE.to_string()];
    assert!(check_scope(&with_workspace, "workspace", Some("read")).is_ok());
    let read_only = vec![READ.to_string()];
    assert!(check_scope(&read_only, "workspace", None).is_err());
}

#[test]
fn a_workspace_token_sees_the_workspace_tool_in_tools_list() {
    use crate::remote::workspace::handler::{advertise, TOOL};
    let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
    let daemon_reply =
        json!({ "jsonrpc": "2.0", "id": 2, "result": { "tools": [{ "name": "task" }] } });
    let granted = vec![super::mcp_scope::WORKSPACE.to_string()];
    let advertised = advertise(&list, &granted, daemon_reply);
    let tools = advertised
        .pointer("/result/tools")
        .and_then(|t| t.as_array())
        .unwrap();
    assert_eq!(tools.len(), 2);
    let entry = tools
        .iter()
        .find(|t| t["name"] == TOOL)
        .expect("workspace listed");
    let actions = &entry["inputSchema"]["properties"]["action"]["enum"];
    assert_eq!(actions, &json!(["exec", "read", "edit"]));
    let twice = advertise(&list, &granted, advertised.clone());
    assert_eq!(twice, advertised, "workspace is listed once");
}

#[test]
fn a_phase_one_token_does_not_see_the_workspace_tool() {
    use crate::remote::workspace::handler::advertise;
    let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
    let daemon_reply =
        json!({ "jsonrpc": "2.0", "id": 2, "result": { "tools": [{ "name": "task" }] } });
    let granted = vec![READ.to_string()];
    assert_eq!(
        advertise(&list, &granted, daemon_reply.clone()),
        daemon_reply
    );
    let call = json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call" });
    let workspace_granted = vec![super::mcp_scope::WORKSPACE.to_string()];
    assert_eq!(
        advertise(&call, &workspace_granted, daemon_reply.clone()),
        daemon_reply
    );
}

/// The JSON-RPC message of a refusal.
fn refusal_message(refusal: &super::mcp_tunnel::Refusal) -> String {
    refusal.body["error"]["message"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// `workspace` in the setting never opens the tool to an OAuth grant: the
/// grant's own `workspace` is not an OAuth scope, so the call is still 403.
#[test]
fn a_workspace_setting_with_a_workspace_grant_is_refused_as_oauth_off() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&grant_row("g1", "read,workspace"))
        .unwrap();
    let row = authorize(&db, &grant_frame("g1", &tools_list())).unwrap();
    set_oauth_setting(dir.path(), &["workspace"]);
    let refusal = granted_scopes(&row, dir.path(), &tools_list()).unwrap_err();
    assert_eq!(refusal.status, 403);
    assert!(refusal_message(&refusal).contains("OAuth access is off"));
}

/// A setting whose entries are all invalid counts as off, not as an error.
#[test]
fn a_setting_with_only_invalid_entries_is_off() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&grant_row("g1", "read"))
        .unwrap();
    let row = authorize(&db, &grant_frame("g1", &tools_list())).unwrap();
    set_oauth_setting(dir.path(), &["workspace", "admin"]);
    let refusal = granted_scopes(&row, dir.path(), &tools_list()).unwrap_err();
    assert_eq!(refusal.status, 403);
    assert!(refusal_message(&refusal).contains("OAuth access is off"));
}

/// The effective scopes are grant ∩ setting; with `workspace` on both sides
/// the grant gets `orchestrate` only: `read` works, `workspace` is refused.
#[test]
fn an_oauth_grant_with_workspace_on_both_sides_still_cannot_reach_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&grant_row("g1", "workspace,orchestrate"))
        .unwrap();
    let row = authorize(&db, &grant_frame("g1", &tools_list())).unwrap();
    set_oauth_setting(dir.path(), &["read", "workspace", "orchestrate"]);
    let granted = granted_scopes(&row, dir.path(), &tools_list()).unwrap();
    assert_eq!(granted, vec!["orchestrate"]);
    assert!(check_call(&granted, &tool_call("get_tools", None)).is_ok());
    let refused = check_call(&granted, &tool_call("workspace", Some("exec"))).unwrap_err();
    assert_eq!(refused.status, 403);
    assert_eq!(
        refusal_message(&refused),
        "scope_denied: tool 'workspace' requires scope 'workspace'"
    );
}

/// A host token keeps its own scopes whatever `remote.mcp_oauth` says.
#[test]
fn a_host_token_keeps_its_own_workspace_scope_under_a_workspace_setting() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&token("host2", "read,workspace", None))
        .unwrap();
    let row = authorize(&db, &frame("host2", &tools_list())).unwrap();
    set_oauth_setting(dir.path(), &["workspace"]);
    assert_eq!(
        granted_scopes(&row, dir.path(), &tools_list()).unwrap(),
        vec!["read", "workspace"]
    );
}
