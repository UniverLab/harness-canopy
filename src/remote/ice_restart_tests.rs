//! ICE restarts on a live connection: the host answers again on the same
//! peer, keeps the channel and the streams, fetches no new TURN grant, and
//! refuses past the restart budget.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use base64::Engine as _;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::devices::device_id;
use super::hostkey::HostKey;
use super::pairing::PairingState;
use super::peer::device_side::{DeviceEvent as SideEvent, DeviceSide};
use super::relay::{ConnectionRegistry, RelayRuntime, SignalTx};
use super::signaling::{self, MAX_ICE_RESTARTS};

/// The login owning the paired device: the grant resolves without a profile.
const OWNER: &str = "octocat";
/// Relay connection id every offer of these tests arrives on.
const FROM: &str = "d:restart";
/// How long one answer may take: the TURN wait plus the gather grace.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
/// How long one data-channel frame may take to arrive.
const WIRE_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the first sends may wait for the data channel to open.
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);
/// What the `cat` sessions echo back through their PTY.
const ECHO: &[u8] = b"restart-echo\n";
/// The needle the echo is matched with: the PTY translates the newline to
/// CRLF on the way back, so the full line would never match.
const ECHO_NEEDLE: &[u8] = b"restart-echo";

#[test]
fn ice_credentials_read_the_first_non_empty_pair() {
    let sdp = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\na=ice-ufrag:first\r\na=ice-pwd:secret\r\n";
    assert_eq!(
        signaling::ice_credentials(sdp),
        Some(("first".to_string(), "secret".to_string()))
    );
    assert_eq!(
        signaling::ice_credentials("v=0\r\na=ice-ufrag:only\r\n"),
        None
    );
    assert_eq!(
        signaling::ice_credentials("v=0\r\na=ice-pwd:only\r\n"),
        None
    );
    assert_eq!(signaling::ice_credentials("v=0\r\n"), None);
    // Empty values are skipped in favor of later non-empty ones.
    let sparse = "v=0\r\na=ice-ufrag:\r\na=ice-ufrag:real\r\na=ice-pwd:pass\r\n";
    assert_eq!(
        signaling::ice_credentials(sparse),
        Some(("real".to_string(), "pass".to_string()))
    );
}

#[test]
fn a_restart_needs_both_ice_halves_to_change() {
    let prev = ("ufrag-a".to_string(), "pwd-a".to_string());
    assert!(signaling::is_ice_restart_creds(
        &prev,
        &("ufrag-b".to_string(), "pwd-b".to_string())
    ));
    assert!(!signaling::is_ice_restart_creds(
        &prev,
        &("ufrag-a".to_string(), "pwd-b".to_string())
    ));
    assert!(!signaling::is_ice_restart_creds(
        &prev,
        &("ufrag-b".to_string(), "pwd-a".to_string())
    ));
    assert!(!signaling::is_ice_restart_creds(
        &prev,
        &("ufrag-a".to_string(), "pwd-a".to_string())
    ));
}

#[test]
fn the_restart_limit_is_refused_as_restart_limit() {
    assert_eq!(MAX_ICE_RESTARTS, 3);
    assert_eq!(signaling::Refusal::RestartLimit.reason(), "restart_limit");
    assert_eq!(
        signaling::connect_fail(signaling::Refusal::RestartLimit),
        json!({"t": "connect_fail", "reason": "restart_limit"})
    );
}

fn test_db() -> crate::db::Database {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = crate::db::Database::new(&dir.path().join("test.db")).expect("database");
    crate::test_support::hold(dir);
    db
}

fn test_sessions(db: &crate::db::Database) -> Arc<crate::sessions::ws::SessionsState> {
    let hub = crate::sessions::SessionHub::new(Arc::new(db.clone()), "test-host".to_string());
    crate::sessions::ws::SessionsState::for_test(hub, "test-token".to_string())
}

/// The fake relay's `/turn`: no lifetime, so nothing is ever cached and
/// every credential request lands here exactly once.
#[derive(Clone)]
struct CountedTurn {
    hits: Arc<AtomicU32>,
}

async fn turn_handler(State(state): State<CountedTurn>) -> impl IntoResponse {
    state.hits.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::OK,
        Json(
            json!({"iceServers": [{"urls": ["turn:127.0.0.1:9"], "username": "u", "credential": "p"}]}),
        ),
    )
}

async fn start_counted_turn() -> (String, Arc<AtomicU32>) {
    let hits = Arc::new(AtomicU32::new(0));
    let app = Router::new()
        .route("/turn", get(turn_handler))
        .with_state(CountedTurn {
            hits: Arc::clone(&hits),
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the fake relay");
    let addr = listener.local_addr().expect("fake relay addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), hits)
}

/// A spawned session, killed when the guard drops so no test leaves a child.
struct KillGuard {
    hub: crate::sessions::SessionHub,
    id: String,
}

impl Drop for KillGuard {
    fn drop(&mut self) {
        let _ = self.hub.kill(&self.id);
    }
}

/// One paired device, its runtime, and the wires the test drives it through.
struct World {
    runtime: RelayRuntime,
    host_id: String,
    device_key: HostKey,
    device_id: String,
    signal: SignalTx,
    inbox: mpsc::UnboundedReceiver<(String, Value)>,
    hits: Arc<AtomicU32>,
    /// Frames read ahead while waiting for something else.
    pending: VecDeque<Value>,
    /// The `cat` session the echo tests attach to.
    cat_id: String,
    /// `hello` frames seen on the wire: a restart must never send another.
    hellos: usize,
    _kills: Vec<KillGuard>,
}

async fn setup_world() -> World {
    let dir = tempfile::tempdir().expect("tempdir");
    let dir_path = dir.path().to_path_buf();
    let db = test_db();
    let host = HostKey::load_or_create(dir.path()).expect("host key");
    let host_id = host.host_id();
    let device_key = HostKey::from_scalar_bytes(&[0x22; 32]).expect("device key");
    super::devices::RemoteDevices::new(db.clone())
        .pair(
            device_key.spki_der().to_vec(),
            "browser",
            OWNER,
            "2026-01-01T00:00:00Z",
        )
        .expect("pair a device");
    let device_id = device_id(device_key.spki_der());
    let sessions = test_sessions(&db);
    // A `cat` session the echo tests attach to; the guard keeps it alive.
    let workdir = tempfile::tempdir().expect("workdir");
    let request = crate::sessions::SpawnRequest {
        kind: crate::sessions::SessionKind::Agent,
        cli: "cat".to_string(),
        model: None,
        workdir: workdir.path().to_string_lossy().to_string(),
        name: None,
        prompt: None,
        interactive_args: None,
        fallback_args: None,
        model_flag: None,
        id: None,
        harness_conversation_id: None,
        accent: None,
        yolo: false,
        preserve_args: false,
    };
    let cat = sessions.hub.spawn(&request).expect("spawn cat");
    let cat_id = cat.id.clone();
    let kills = vec![KillGuard {
        hub: sessions.hub.clone(),
        id: cat.id.clone(),
    }];
    crate::test_support::hold(workdir);
    let mut runtime = RelayRuntime::new(
        host,
        db.clone(),
        OWNER.to_string(),
        PairingState::new(&dir_path),
        ConnectionRegistry::default(),
    );
    runtime.sessions = Some(sessions);
    let (relay_url, hits) = start_counted_turn().await;
    runtime.relay_url = relay_url;
    runtime.bearer = "test-bearer".to_string();
    runtime.data_dir = dir_path;
    let (signal, inbox) = mpsc::unbounded_channel();
    crate::test_support::hold(dir);
    World {
        runtime,
        host_id,
        device_key,
        device_id,
        signal,
        inbox,
        hits,
        pending: VecDeque::new(),
        cat_id,
        hellos: 0,
        _kills: kills,
    }
}

/// The device end of the wire: trickled candidates and inbound frames.
enum PumpOut {
    Candidate(String),
    Frame(Vec<u8>),
    Closed,
}

type PumpRx = mpsc::UnboundedReceiver<PumpOut>;

fn spawn_pump(device: &Arc<DeviceSide>) -> PumpRx {
    let (tx, rx) = mpsc::unbounded_channel();
    let device = Arc::clone(device);
    tokio::spawn(async move {
        while let Some(event) = device.next().await {
            let out = match event {
                SideEvent::Candidate(candidate) => PumpOut::Candidate(candidate),
                SideEvent::Frame(bytes) => PumpOut::Frame(bytes),
                SideEvent::Closed => {
                    let _ = tx.send(PumpOut::Closed);
                    return;
                }
            };
            if tx.send(out).is_err() {
                return;
            }
        }
    });
    rx
}

/// One thing arriving on either direction of the wire.
enum Wire {
    Answer(Value),
    Frame(Value),
    Signal(Value),
}

/// The next wire event within `within`, forwarding trickle both ways:
/// host candidates reach the device, device candidates route to the peer.
/// `None` once `within` passes with nothing arriving.
async fn try_wire(
    world: &mut World,
    device: &Arc<DeviceSide>,
    pump: &mut PumpRx,
    within: Duration,
) -> Option<Wire> {
    tokio::time::timeout(within, async {
        loop {
            tokio::select! {
                signal = world.inbox.recv() => {
                    let (from, body) = signal.expect("the relay signal stays open");
                    assert_eq!(from, FROM, "signaling addresses the offering connection");
                    match body.get("t").and_then(Value::as_str) {
                        Some("answer") => return Wire::Answer(body),
                        Some("ice") => {
                            let candidate =
                                signaling::ice_candidate(&body).expect("a host candidate");
                            // Best effort like the wire: a candidate that
                            // arrives before the device takes an answer has
                            // no remote description yet, and the SDPs already
                            // carry the gathered candidates anyway.
                            let _ = device.add_candidate(&candidate.candidate).await;
                        }
                        _ => return Wire::Signal(body),
                    }
                }
                out = pump.recv() => {
                    match out.expect("the device pump stays open") {
                        PumpOut::Candidate(candidate) => {
                            let now = chrono::Utc::now().timestamp();
                            world.runtime.route(
                                &json!({"t": "ice", "candidate": candidate}),
                                now,
                                FROM,
                                &world.signal,
                            );
                        }
                        PumpOut::Frame(bytes) => {
                            let text = String::from_utf8(bytes).expect("frames are UTF-8 JSON");
                            let frame: Value =
                                serde_json::from_str(&text).expect("frames are JSON");
                            if frame.get("t").and_then(Value::as_str) == Some("foreground") {
                                continue;
                            }
                            if frame.get("t").and_then(Value::as_str) == Some("hello") {
                                world.hellos += 1;
                            }
                            return Wire::Frame(frame);
                        }
                        PumpOut::Closed => panic!("the channel closed while waiting on the wire"),
                    }
                }
            }
        }
    })
    .await
    .ok()
}

/// The next answer, stashing any frame that arrives first.
async fn next_answer(world: &mut World, device: &Arc<DeviceSide>, pump: &mut PumpRx) -> Value {
    loop {
        match try_wire(world, device, pump, ANSWER_TIMEOUT).await {
            Some(Wire::Answer(answer)) => return answer,
            Some(Wire::Frame(frame)) => world.pending.push_back(frame),
            Some(Wire::Signal(body)) => panic!("no signal is expected before the answer: {body}"),
            None => panic!("timed out waiting for the answer"),
        }
    }
}

/// The next data-channel frame.
async fn next_frame(world: &mut World, device: &Arc<DeviceSide>, pump: &mut PumpRx) -> Value {
    if let Some(frame) = world.pending.pop_front() {
        return frame;
    }
    match try_wire(world, device, pump, WIRE_TIMEOUT).await {
        Some(Wire::Frame(frame)) => frame,
        Some(Wire::Signal(body)) => panic!("no signal is expected before the frame: {body}"),
        Some(Wire::Answer(answer)) => {
            panic!("no answer is expected before the frame: {answer}")
        }
        None => panic!("timed out waiting for the frame"),
    }
}

/// Route one offer body signed by `key`, synchronously: a refusal is already
/// in the inbox when this returns.
fn route_offer_as(world: &World, key: &HostKey, id: &str, sdp: &str) {
    let now = chrono::Utc::now().timestamp();
    let message = signaling::offer_message(&world.host_id, now, sdp);
    let sig = base64::engine::general_purpose::STANDARD.encode(key.sign(message.as_bytes()));
    let body = json!({
        "t": "offer",
        "device_id": id,
        "ts": now,
        "sdp": sdp,
        "sig": sig,
    });
    assert_eq!(
        world.runtime.route(&body, now, FROM, &world.signal),
        None,
        "offers answer through the signal channel"
    );
}

/// Route one offer body signed by the paired device.
fn route_offer(world: &World, sdp: &str) {
    let id = world.device_id.clone();
    route_offer_as(world, &world.device_key, &id, sdp);
}

/// The next refusal on the wire, stashing any frame that arrives first.
async fn expect_restart_limit(world: &mut World, device: &Arc<DeviceSide>, pump: &mut PumpRx) {
    let until = Instant::now() + WIRE_TIMEOUT;
    loop {
        assert!(
            Instant::now() < until,
            "timed out waiting for the restart refusal"
        );
        match try_wire(world, device, pump, Duration::from_secs(5)).await {
            Some(Wire::Signal(body)) => {
                assert_eq!(
                    body,
                    json!({"t": "connect_fail", "reason": "restart_limit"}),
                    "the fourth restart is refused as restart_limit"
                );
                return;
            }
            Some(Wire::Frame(frame)) => world.pending.push_back(frame),
            Some(Wire::Answer(answer)) => panic!("a refused restart gets no answer: {answer}"),
            None => continue,
        }
    }
}

fn encode(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn decode(frame: &Value) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(frame["data"].as_str().expect("base64 data"))
        .expect("valid base64")
}

/// Send one client frame; the first sends wait for the channel to open.
async fn send_frame(device: &Arc<DeviceSide>, body: Value) {
    let text = body.to_string();
    let deadline = Instant::now() + OPEN_TIMEOUT;
    loop {
        match device.send_text(&text).await {
            Ok(()) => return,
            Err(error) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                let _ = error;
            }
            Err(error) => panic!("could not send over the data channel: {error:#}"),
        }
    }
}

/// Attach the `cat` session and consume its snapshot and continuations.
async fn attach_snapshot(
    world: &mut World,
    device: &Arc<DeviceSide>,
    pump: &mut PumpRx,
    cat_id: &str,
) -> u64 {
    send_frame(device, json!({"t": "attach", "id": cat_id})).await;
    let frame = next_frame(world, device, pump).await;
    assert_eq!(frame["t"], "snapshot", "got {}", frame);
    assert_eq!(frame["id"], cat_id);
    let seq = frame["seq"].as_u64().expect("snapshot seq");
    loop {
        match try_wire(world, device, pump, Duration::from_secs(2)).await {
            Some(Wire::Frame(frame)) if frame["t"] == "snapshot_more" => {
                assert_eq!(frame["id"], cat_id);
                if frame["last"].as_bool().unwrap_or(false) {
                    return seq;
                }
            }
            Some(Wire::Frame(frame)) => {
                world.pending.push_back(frame);
                return seq;
            }
            Some(Wire::Signal(body)) => panic!("no signal is expected during attach: {body}"),
            Some(Wire::Answer(answer)) => panic!("no answer is expected during attach: {answer}"),
            None => return seq,
        }
    }
}

/// Send one line through the attached `cat` session and collect its echo.
async fn echo_roundtrip(
    world: &mut World,
    device: &Arc<DeviceSide>,
    pump: &mut PumpRx,
    cat_id: &str,
    mut last_seq: u64,
) -> u64 {
    send_frame(
        device,
        json!({"t": "input", "id": cat_id, "data": encode(ECHO)}),
    )
    .await;
    let mut seen: Vec<u8> = Vec::new();
    while !seen
        .windows(ECHO_NEEDLE.len())
        .any(|window| window == ECHO_NEEDLE)
    {
        let frame = next_frame(world, device, pump).await;
        assert_eq!(frame["t"], "out", "only out frames expected here: {frame}");
        assert_eq!(frame["id"], cat_id);
        let seq = frame["seq"].as_u64().expect("out seq");
        assert!(seq > last_seq, "out seq {seq} must advance past {last_seq}");
        last_seq = seq;
        seen.extend(decode(&frame));
    }
    last_seq
}

fn answer_sdp(answer: &Value) -> &str {
    answer["sdp"].as_str().expect("the answer carries SDP")
}

/// Accept one answer, then wait for the greeting that proves pairing.
async fn accept_and_greet(
    world: &mut World,
    device: &Arc<DeviceSide>,
    pump: &mut PumpRx,
    answer: &Value,
    what: &str,
) {
    device
        .accept(answer_sdp(answer))
        .await
        .expect("the device accepts the answer");
    let hello = next_frame(world, device, pump).await;
    assert_eq!(hello["t"], "hello", "{what}: got {hello}");
}

/// A connection that never paired accepts a restart offer and pairs after
/// it: the first answer arrives but the device never takes it, the restart
/// is answered with fresh local credentials, and the device pairs on it.
#[tokio::test]
async fn an_unpaired_connection_accepts_a_restart_and_pairs_after_it() {
    let mut world = setup_world().await;
    let (offer_sdp, device) = DeviceSide::offer().await.expect("the device offer");
    let device = Arc::new(device);
    let mut pump = spawn_pump(&device);

    route_offer(&world, &offer_sdp);
    let first = next_answer(&mut world, &device, &mut pump).await;
    assert_eq!(first["t"], "answer");

    let restart_sdp = device.restart_offer().await.expect("the restart offer");
    assert_ne!(
        signaling::ice_credentials(&restart_sdp),
        signaling::ice_credentials(&offer_sdp),
        "a restart re-offers with fresh credentials"
    );
    route_offer(&world, &restart_sdp);
    let second = next_answer(&mut world, &device, &mut pump).await;
    assert_eq!(second["t"], "answer");
    assert_ne!(
        signaling::ice_credentials(answer_sdp(&second)),
        signaling::ice_credentials(answer_sdp(&first)),
        "a restart is answered with fresh local credentials"
    );
    accept_and_greet(&mut world, &device, &mut pump, &second, "the restart").await;
}

/// A restart makes no credential request: the fake relay serves the first
/// offer once and never hears from the restart. The relay hands out
/// credentials with no lifetime, so nothing is cached and a normal answer
/// path would have asked again.
#[tokio::test]
async fn a_restart_makes_no_credential_request() {
    let _guard = super::peer_ice::tests::CACHE_GUARD.lock().await;
    let mut world = setup_world().await;
    let (offer_sdp, device) = DeviceSide::offer().await.expect("the device offer");
    let device = Arc::new(device);
    let mut pump = spawn_pump(&device);

    route_offer(&world, &offer_sdp);
    let first = next_answer(&mut world, &device, &mut pump).await;
    assert_eq!(first["t"], "answer");
    assert_eq!(
        world.hits.load(Ordering::SeqCst),
        1,
        "the first offer fetches one credential"
    );

    let restart_sdp = device.restart_offer().await.expect("the restart offer");
    route_offer(&world, &restart_sdp);
    let second = next_answer(&mut world, &device, &mut pump).await;
    assert_eq!(second["t"], "answer");
    assert_eq!(
        world.hits.load(Ordering::SeqCst),
        1,
        "the restart answers without a credential request"
    );

    accept_and_greet(&mut world, &device, &mut pump, &second, "the restart").await;
}

fn with_ice_credentials(sdp: &str, ufrag: &str, pwd: &str) -> String {
    sdp.lines()
        .map(|line| {
            let trimmed = line.trim();
            if trimmed.starts_with("a=ice-ufrag:") {
                format!("a=ice-ufrag:{ufrag}")
            } else if trimmed.starts_with("a=ice-pwd:") {
                format!("a=ice-pwd:{pwd}")
            } else {
                trimmed.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\r\n")
        + "\r\n"
}

/// Three restarts are answered; the fourth is refused with `restart_limit`
/// and the open connection continues as it was.
#[tokio::test]
async fn the_fourth_restart_is_refused_and_the_connection_continues() {
    let mut world = setup_world().await;
    let (offer_sdp, device) = DeviceSide::offer().await.expect("the device offer");
    let device = Arc::new(device);
    let mut pump = spawn_pump(&device);

    route_offer(&world, &offer_sdp);
    let first = next_answer(&mut world, &device, &mut pump).await;
    assert_eq!(first["t"], "answer");
    accept_and_greet(&mut world, &device, &mut pump, &first, "the offer").await;
    let mut last_sdp = offer_sdp;
    for _ in 0..MAX_ICE_RESTARTS {
        let restart_sdp = device.restart_offer().await.expect("the restart offer");
        route_offer(&world, &restart_sdp);
        let answer = next_answer(&mut world, &device, &mut pump).await;
        assert_eq!(answer["t"], "answer");
        device
            .accept(answer_sdp(&answer))
            .await
            .expect("the device accepts the restart");
        last_sdp = restart_sdp;
    }
    let cat_id = world.cat_id.clone();
    let seq = attach_snapshot(&mut world, &device, &mut pump, &cat_id).await;
    let seq = echo_roundtrip(&mut world, &device, &mut pump, &cat_id, seq).await;

    // The fourth restart is refused, and the data channel lives on. Craft
    // the offer SDP directly so the test device does not unilaterally tear
    // down its own ICE transport (rtc-0.21.1 rollback does not restore the
    // selected pair after `apply_ice_restart`).
    let fourth_sdp = with_ice_credentials(
        &last_sdp,
        "ufrag-fourth-restart",
        "pwd-fourth-restart-0123456789",
    );
    route_offer(&world, &fourth_sdp);
    expect_restart_limit(&mut world, &device, &mut pump).await;
    assert_eq!(
        world.runtime.peers_handle().len(),
        1,
        "the refused restart keeps its peer"
    );
    echo_roundtrip(&mut world, &device, &mut pump, &cat_id, seq).await;
    assert_eq!(world.hellos, 1, "a restart never greets twice");
}

/// A restart offer for a connection the host does not know is refused
/// exactly as an unknown offer is today.
#[tokio::test]
async fn a_restart_for_an_unknown_connection_is_refused_as_unknown() {
    let mut world = setup_world().await;
    let stranger = HostKey::from_scalar_bytes(&[0x99; 32]).expect("stranger key");
    let stranger_id = device_id(stranger.spki_der());
    let (offer_sdp, _device) = DeviceSide::offer().await.expect("the stranger offer");

    route_offer_as(&world, &stranger, &stranger_id, &offer_sdp);
    let body = tokio::time::timeout(WIRE_TIMEOUT, world.inbox.recv())
        .await
        .expect("the refusal arrives at once")
        .expect("the relay signal stays open")
        .1;
    assert_eq!(
        body,
        json!({"t": "connect_fail", "reason": "unknown_device"})
    );
    assert!(
        world.runtime.peers_handle().is_empty(),
        "a refused offer registers nothing"
    );
}

/// A connection that was open keeps its streams through a restart: the
/// channel never closes, no second hello arrives, and the attached `cat`
/// echoes before and after.
#[tokio::test]
async fn an_open_connection_keeps_its_streams_through_a_restart() {
    let mut world = setup_world().await;
    let (offer_sdp, device) = DeviceSide::offer().await.expect("the device offer");
    let device = Arc::new(device);
    let mut pump = spawn_pump(&device);

    route_offer(&world, &offer_sdp);
    let first = next_answer(&mut world, &device, &mut pump).await;
    accept_and_greet(&mut world, &device, &mut pump, &first, "the offer").await;
    let cat_id = world.cat_id.clone();
    let seq = attach_snapshot(&mut world, &device, &mut pump, &cat_id).await;
    let seq = echo_roundtrip(&mut world, &device, &mut pump, &cat_id, seq).await;

    let restart_sdp = device.restart_offer().await.expect("the restart offer");
    route_offer(&world, &restart_sdp);
    let second = next_answer(&mut world, &device, &mut pump).await;
    assert_eq!(second["t"], "answer");
    device
        .accept(answer_sdp(&second))
        .await
        .expect("the device accepts the restart answer");

    echo_roundtrip(&mut world, &device, &mut pump, &cat_id, seq).await;
    assert_eq!(world.hellos, 1, "the restart sends no second hello");
}
