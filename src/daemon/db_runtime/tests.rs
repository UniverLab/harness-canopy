//! Tests for the database runtime: while the writer connection is held for
//! seconds, an attached session keeps its output and input flowing, reads keep
//! answering, and MCP handler work runs off the session threads.
//!
//! Each test holds the writer on a plain thread. Without the middleware, a
//! write handler would block the very thread that carries the session, so the
//! echo would only arrive after the hold ends and the "still held" checks fail.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::routing::{get, post};
use base64::Engine as _;
use futures::{SinkExt as _, StreamExt as _};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

use super::run_on_db_runtime;
use crate::application::notification_service::{DefaultNotificationService, NotificationService};
use crate::daemon::handler::HandlerDeps;
use crate::daemon::server::build_mcp_router;
use crate::db::Database;
use crate::executor::Executor;
use crate::graph_engine::GraphEngine;
use crate::rag::ingestion::IngestionManager;
use crate::sessions::ws::{sessions_ws_handler, SessionsState};
use crate::watchers::WatcherEngine;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// How long the writer lock is held: the "several seconds" of FR4.
const HOLD: Duration = Duration::from_secs(3);

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn unb64(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(s.as_bytes())
        .expect("valid base64")
}

async fn send_json(ws: &mut Ws, value: &Value) {
    ws.send(Message::Text(value.to_string().into()))
        .await
        .expect("send test frame");
}

/// Receive the next JSON text frame, failing the test on timeout.
async fn recv_json(ws: &mut Ws, what: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(text))) => {
                    return serde_json::from_str(&text).expect("valid JSON frame");
                }
                Some(Ok(_)) => continue,
                Some(Err(e)) => panic!("ws error: {e}"),
                None => panic!("ws closed while waiting for {what}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

/// Connect to `/sessions/ws` as an authenticated client and read its hello.
async fn connect_session_ws(port: u16, token: &str) -> Ws {
    let mut request = format!("ws://127.0.0.1:{port}/sessions/ws")
        .into_client_request()
        .expect("ws request");
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {token}").parse().expect("auth header"),
    );
    let (mut ws, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("ws connect");
    assert_eq!(recv_json(&mut ws, "hello").await["t"], "hello");
    ws
}

/// Spawn a `cat` terminal in `workdir` (it echoes its input), attach to it,
/// and return its id with the snapshot's sequence number.
async fn spawn_attached_cat(ws: &mut Ws, workdir: &Path) -> (String, u64) {
    send_json(
        ws,
        &json!({
            "t": "spawn", "req": "s1", "kind": "terminal",
            "cli": "cat", "workdir": workdir.to_string_lossy(),
        }),
    )
    .await;
    // `spawned` and `session_added` race each other; collect both.
    let first = recv_json(ws, "spawned/added").await;
    let second = recv_json(ws, "spawned/added").await;
    let spawned = if first["t"] == "spawned" {
        first
    } else {
        second
    };
    let id = spawned["id"].as_str().expect("spawned id").to_string();
    send_json(ws, &json!({"t": "attach", "id": id})).await;
    let snapshot = recv_json(ws, "snapshot").await;
    assert_eq!(snapshot["t"], "snapshot");
    (id, snapshot["seq"].as_u64().expect("snapshot seq"))
}

/// Send `marker` to the session as input and read its output until the echo
/// comes back, checking that every out frame advances past `last_seq`.
async fn echo_round_trip(ws: &mut Ws, id: &str, last_seq: &mut u64, marker: &str) {
    let line = format!("{marker}\n");
    send_json(
        ws,
        &json!({"t": "input", "id": id, "data": b64(line.as_bytes())}),
    )
    .await;
    let mut seen: Vec<u8> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !seen.windows(marker.len()).any(|w| w == marker.as_bytes()) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the echo of {marker}"
        );
        let frame = recv_json(ws, "out").await;
        // The hub also reports foreground-group changes as they happen.
        if frame["t"] == "foreground" {
            continue;
        }
        assert_eq!(frame["t"], "out", "only out frames expected here: {frame}");
        assert_eq!(frame["id"], id);
        let seq = frame["seq"].as_u64().expect("out seq");
        assert!(seq > *last_seq, "out seq must advance past the snapshot's");
        *last_seq = seq;
        seen.extend(unb64(frame["data"].as_str().expect("out data")));
    }
}

/// Serve `app` on an ephemeral loopback port and return the port.
pub(crate) async fn serve(app: axum::Router) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("local addr").port();
    tokio::spawn(async move { axum::serve(listener, app).await });
    port
}

/// Probe routes behind the production middleware: a write that takes the
/// writer lock, a read through the reader, and the name of the thread that
/// ran the handler.
fn probe_routes<S>(db: &Arc<Database>) -> axum::Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let write_db = Arc::clone(db);
    let read_db = Arc::clone(db);
    axum::Router::new()
        .route(
            "/probe-write",
            post(move || {
                let db = Arc::clone(&write_db);
                async move {
                    db.exec_test_sql("SELECT 1").expect("write");
                    "wrote"
                }
            }),
        )
        .route(
            "/probe-read",
            post(move || {
                let db = Arc::clone(&read_db);
                async move { format!("read {}", db.get_active_sessions().expect("read").len()) }
            }),
        )
        .route(
            "/probe-thread",
            get(|| async {
                std::thread::current()
                    .name()
                    .unwrap_or("unnamed")
                    .to_string()
            }),
        )
        .layer(axum::middleware::from_fn(run_on_db_runtime))
}

/// The production `/mcp` router, built the way `run_http_server` builds it.
pub(crate) fn real_mcp_router(
    db: &Arc<Database>,
    sessions: &Arc<SessionsState>,
    data_dir: &Path,
) -> axum::Router {
    let notif: Arc<dyn NotificationService> = Arc::new(DefaultNotificationService);
    let executor = Arc::new(Executor::new(Arc::clone(db), Arc::clone(&notif)));
    let graph_engine = Arc::new(GraphEngine::new(Arc::clone(db), Arc::clone(&notif)));
    let watcher_engine = Arc::new(WatcherEngine::new(
        Arc::clone(db),
        Arc::clone(&executor),
        Arc::clone(&graph_engine),
    ));
    let deps = HandlerDeps {
        db: Arc::clone(db),
        executor,
        watcher_engine,
        scheduler_notify: Arc::new(tokio::sync::Notify::new()),
        scheduled_prompt_notify: Arc::new(tokio::sync::Notify::new()),
        graph_engine,
        notification_service: notif,
        ingestion: Arc::new(IngestionManager::new(
            Arc::clone(db),
            data_dir.to_path_buf(),
        )),
        dynamic_skills: Arc::new(crate::dynamic_skills::SkillStore::new(
            data_dir.join("skills"),
            Vec::new(),
            15,
        )),
        shelf: Arc::clone(&sessions.shelf),
        hub: Some(Arc::new(sessions.hub.clone())),
        held_sends: Some(Arc::new(std::sync::Mutex::new(
            crate::scheduler::cron_scheduler::held_sends::HeldTracker::new(),
        ))),
        start_time: Instant::now(),
        port: 0,
    };
    let ct = CancellationToken::new();
    build_mcp_router(deps, &ct, Arc::clone(sessions), data_dir)
}

/// One JSON-RPC POST to `/mcp`: the status, the `mcp-session-id` header and
/// the `data:` payload of the SSE body.
async fn mcp_post(
    url: &str,
    token: &str,
    sid: Option<&str>,
    body: Value,
) -> (reqwest::StatusCode, Option<String>, String) {
    let (auth_name, auth_value) = crate::sessions::auth::daemon_auth_header(token);
    let mut req = reqwest::Client::new()
        .post(url)
        .header(auth_name, auth_value)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(body.to_string());
    if let Some(s) = sid {
        req = req.header("mcp-session-id", s);
    }
    let resp = req.send().await.expect("mcp request sends");
    let status = resp.status();
    let new_sid = resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let text = resp.text().await.expect("mcp body reads");
    let payload: String = text
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(str::trim)
        .collect();
    (status, new_sid, payload)
}

/// Run the MCP handshake and return the session id for later calls.
async fn mcp_initialize(url: &str, token: &str) -> String {
    let (status, sid, _) = mcp_post(
        url,
        token,
        None,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                       "clientInfo": {"name": "fr4", "version": "0.1"}},
        }),
    )
    .await;
    assert_eq!(status, 200);
    let sid = sid.expect("initialize returns a session id");
    let (status, _, _) = mcp_post(
        url,
        token,
        Some(&sid),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;
    assert!(
        status.is_success(),
        "initialized must be accepted: {status}"
    );
    sid
}

/// FR4: while the writer lock is held for 3 s by a commit waiting on the
/// disk, a write request arriving at the middleware waits without blocking
/// the session; output keeps arriving, input keeps reaching the session, and
/// a read still answers. The write answers once the hold releases.
#[tokio::test(flavor = "current_thread")]
async fn session_traffic_flows_while_write_holds_disk() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::new(&dir.path().join("flow.db")).unwrap());
    let hub = crate::sessions::SessionHub::new(Arc::clone(&db), "test-host".to_string());
    let state = SessionsState::for_test(hub, "token".to_string());
    let app = probe_routes::<Arc<SessionsState>>(&db)
        .route("/sessions/ws", get(sessions_ws_handler))
        .with_state(Arc::clone(&state));
    let port = serve(app).await;

    // Attach a real terminal first: spawning registers the session row, a
    // write that must precede the hold.
    let mut ws = connect_session_ws(port, "token").await;
    let workdir = tempfile::tempdir().expect("workdir");
    let (id, mut last_seq) = spawn_attached_cat(&mut ws, workdir.path()).await;
    echo_round_trip(&mut ws, &id, &mut last_seq, "fr4-attached").await;

    let (held_rx, writer_thread) = db.hold_writer_lock(HOLD);
    held_rx.recv().unwrap();
    let client = reqwest::Client::new();
    let write = tokio::spawn(
        client
            .post(format!("http://127.0.0.1:{port}/probe-write"))
            .send(),
    );
    // Let the write reach the middleware and lodge on the held lock.
    tokio::time::sleep(Duration::from_millis(200)).await;

    echo_round_trip(&mut ws, &id, &mut last_seq, "fr4-during-hold").await;
    assert!(
        !writer_thread.is_finished(),
        "session output and input must flow while the write is still held"
    );
    assert!(
        !write.is_finished(),
        "the write must still be waiting on the held lock"
    );

    let read = tokio::time::timeout(
        Duration::from_secs(10),
        client
            .post(format!("http://127.0.0.1:{port}/probe-read"))
            .send(),
    )
    .await
    .expect("read request completes")
    .expect("read request succeeds");
    assert_eq!(read.status(), 200);
    assert!(
        !writer_thread.is_finished(),
        "read must answer while the write is still held"
    );

    writer_thread.join().unwrap();
    let write_response = tokio::time::timeout(Duration::from_secs(15), write)
        .await
        .expect("write request completes")
        .expect("write task joins")
        .expect("write request succeeds");
    assert_eq!(write_response.status(), 200);
    state.hub.kill(&id);
}

/// FR1 at the one common point: a handler's work runs on the `canopy-db`
/// runtime, not on the thread that accepted the request.
#[tokio::test(flavor = "current_thread")]
async fn mcp_handler_work_runs_on_the_database_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::new(&dir.path().join("thread.db")).unwrap());
    let port = serve(probe_routes::<()>(&db)).await;
    let thread = reqwest::get(format!("http://127.0.0.1:{port}/probe-thread"))
        .await
        .expect("probe request")
        .text()
        .await
        .expect("probe body");
    assert!(
        thread.starts_with("canopy-db"),
        "handler must run on the database runtime, ran on {thread:?}"
    );
}

/// FR4 on the real router: the production `build_mcp_router` keeps a real
/// attached session flowing and keeps answering an authenticated MCP read
/// while the writer lock is held for several seconds.
#[tokio::test]
async fn real_router_keeps_session_and_mcp_read_flowing_during_write_hold() {
    let data_dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::new(&data_dir.path().join("wiring.db")).unwrap());
    let sessions = SessionsState::ensure(
        data_dir.path(),
        Arc::clone(&db),
        Arc::new(tokio::sync::Notify::new()),
    )
    .unwrap();
    let token = sessions.token.clone();
    let port = serve(real_mcp_router(&db, &sessions, data_dir.path())).await;

    let mut ws = connect_session_ws(port, &token).await;
    let workdir = tempfile::tempdir().expect("workdir");
    let (id, mut last_seq) = spawn_attached_cat(&mut ws, workdir.path()).await;

    let (held_rx, writer_thread) = db.hold_writer_lock(HOLD);
    held_rx.recv().unwrap();

    echo_round_trip(&mut ws, &id, &mut last_seq, "fr4-real-router").await;
    assert!(
        !writer_thread.is_finished(),
        "session traffic must flow on the real router while the write is held"
    );

    let url = format!("http://127.0.0.1:{port}/mcp");
    let sid = mcp_initialize(&url, &token).await;
    let (status, _, payload) = tokio::time::timeout(
        Duration::from_secs(10),
        mcp_post(
            &url,
            &token,
            Some(&sid),
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": "calendar", "arguments": {"action": "list_events"}},
            }),
        ),
    )
    .await
    .expect("mcp read completes");
    assert_eq!(status, 200, "mcp read payload: {payload}");
    assert!(
        payload.contains("\"result\""),
        "calendar list_events must answer with a result, got: {payload}"
    );
    assert!(
        !writer_thread.is_finished(),
        "mcp read must answer while the write is still held"
    );

    writer_thread.join().unwrap();
    sessions.hub.kill(&id);
}
