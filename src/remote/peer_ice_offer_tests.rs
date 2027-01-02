//! The offer's bounded wait and the background renewal, against a fake relay
//! that answers after a chosen delay. The cache is process-wide, so every
//! test holds [`CACHE_GUARD`] and starts from an invalidated cache.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};

use super::peer::{device_side::DeviceSide, servers_for_offer, IceServer, Peer};
use super::peer_ice::tests::CACHE_GUARD;
use super::peer_ice::{invalidate_turn_cache, seed_turn_cache};
use super::peer_ice_offer::servers_for_offer_with_late;

/// An IP literal, so the late inject survives the pre-merge DNS resolution
/// instead of depending on real DNS in tests.
const PROVIDER_URL: &str = "turn:127.0.0.1:3478";
const CUSTOM_STUN: &str = "stun:custom.example:3478";
/// Long enough that the fake relay never answers within a test.
const NEVER: Duration = Duration::from_secs(3600);
const NO_DELAY: Duration = Duration::ZERO;
/// The offer's wait plus a margin for scheduling.
const WAIT_LIMIT: Duration = Duration::from_millis(3500);

#[derive(Clone)]
struct Turn {
    hits: Arc<AtomicU32>,
    delay: Duration,
    ttl: u64,
}

async fn turn(State(state): State<Turn>) -> Json<Value> {
    state.hits.fetch_add(1, Ordering::SeqCst);
    tokio::time::sleep(state.delay).await;
    Json(json!({
        "iceServers": [{"urls": [PROVIDER_URL], "username": "u", "credential": "p"}],
        "ttl": state.ttl
    }))
}

/// A fake relay whose `/turn` answers after `delay` with a `ttl`-second
/// credential. Returns its URL and the count of requests it received.
async fn start_turn_relay(delay: Duration, ttl: u64) -> (String, Arc<AtomicU32>) {
    let hits = Arc::new(AtomicU32::new(0));
    let state = Turn {
        hits: Arc::clone(&hits),
        delay,
        ttl,
    };
    let app = Router::new().route("/turn", get(turn)).with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the fake relay");
    let addr = listener.local_addr().expect("fake relay addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), hits)
}

fn provider_server() -> IceServer {
    IceServer {
        urls: vec![PROVIDER_URL.to_string()],
        username: Some("u".to_string()),
        credential: Some("p".to_string()),
    }
}

fn provider_answered(servers: &[IceServer]) -> bool {
    servers
        .iter()
        .any(|server| server.urls == vec![PROVIDER_URL.to_string()])
}

fn only_stun(servers: &[IceServer]) -> bool {
    servers.len() == 1 && servers[0].urls == vec![CUSTOM_STUN.to_string()]
}

fn hits_of(hits: &Arc<AtomicU32>) -> u32 {
    hits.load(Ordering::SeqCst)
}

#[tokio::test]
async fn never_answering_relay_is_answered_within_the_wait() {
    let _guard = CACHE_GUARD.lock().await;
    invalidate_turn_cache();
    let (url, _hits) = start_turn_relay(NEVER, 3600).await;
    let started = Instant::now();
    let servers = servers_for_offer(&url, "token-never", CUSTOM_STUN).await;
    assert!(
        started.elapsed() < WAIT_LIMIT,
        "the offer waits at most 3 seconds"
    );
    assert!(
        only_stun(&servers),
        "with no credential at all the offer gets the STUN server"
    );
    invalidate_turn_cache();
}

#[tokio::test]
async fn expired_cache_with_silent_relay_answers_with_last_credential_and_stun() {
    let _guard = CACHE_GUARD.lock().await;
    invalidate_turn_cache();
    let (url, _hits) = start_turn_relay(NEVER, 3600).await;
    let token = "token-expired";
    // A zero lifetime is already past: expired, but still the last credential.
    seed_turn_cache(
        &url,
        token,
        vec![provider_server()],
        Instant::now(),
        Duration::ZERO,
    );
    let started = Instant::now();
    let servers = servers_for_offer(&url, token, CUSTOM_STUN).await;
    assert!(
        started.elapsed() < WAIT_LIMIT,
        "the offer waits at most 3 seconds"
    );
    assert!(
        provider_answered(&servers),
        "the expired last credential is used"
    );
    assert!(
        servers
            .iter()
            .any(|server| server.urls == vec![CUSTOM_STUN.to_string()]),
        "the configured STUN server is added"
    );
    invalidate_turn_cache();
}

#[tokio::test]
async fn renewal_refreshes_before_expiry_so_the_next_offer_asks_nothing() {
    let _guard = CACHE_GUARD.lock().await;
    invalidate_turn_cache();
    let token = "token-renew";
    let (url, hits) = start_turn_relay(NO_DELAY, 3).await;
    assert!(provider_answered(
        &servers_for_offer(&url, token, CUSTOM_STUN).await
    ));
    assert_eq!(hits_of(&hits), 1, "the first offer fetches");
    // Renewal fires at two thirds of the 3s lifetime, i.e. at 2s.
    tokio::time::sleep(Duration::from_millis(2300)).await;
    assert_eq!(
        hits_of(&hits),
        2,
        "the background renewal asked before the credential expired"
    );
    let servers = servers_for_offer(&url, token, CUSTOM_STUN).await;
    assert!(provider_answered(&servers));
    assert_eq!(
        hits_of(&hits),
        2,
        "the next offer found the renewed credential without a request"
    );
    invalidate_turn_cache();
}

#[tokio::test]
async fn simultaneous_offers_share_one_fetch() {
    let _guard = CACHE_GUARD.lock().await;
    invalidate_turn_cache();
    let token = "token-shared";
    let (url, hits) = start_turn_relay(NO_DELAY, 3600).await;
    let (first, second) = tokio::join!(
        servers_for_offer(&url, token, CUSTOM_STUN),
        servers_for_offer(&url, token, CUSTOM_STUN)
    );
    assert!(provider_answered(&first));
    assert!(provider_answered(&second));
    assert_eq!(hits_of(&hits), 1, "two offers at once produce one request");
    invalidate_turn_cache();
}

#[tokio::test]
async fn late_credential_is_stored_for_the_next_offer() {
    let _guard = CACHE_GUARD.lock().await;
    invalidate_turn_cache();
    let token = "token-late";
    let (url, hits) = start_turn_relay(Duration::from_secs(4), 3600).await;
    let started = Instant::now();
    let first = servers_for_offer(&url, token, CUSTOM_STUN).await;
    assert!(
        started.elapsed() < WAIT_LIMIT,
        "the offer waits at most 3 seconds"
    );
    assert!(only_stun(&first), "the late answer is not waited for");
    // The relay answers at 4s; wait past that for the fetch to finish.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let second = servers_for_offer(&url, token, CUSTOM_STUN).await;
    assert!(
        provider_answered(&second),
        "the next offer uses the stored late credential"
    );
    assert_eq!(
        hits_of(&hits),
        1,
        "the late credential was not asked for twice"
    );
    invalidate_turn_cache();
}

#[tokio::test]
async fn timed_out_offer_hands_back_a_late_fetch_for_the_live_connection() {
    let _guard = CACHE_GUARD.lock().await;
    invalidate_turn_cache();
    let token = "token-with-late";
    let (url, hits) = start_turn_relay(Duration::from_secs(4), 3600).await;
    let (offer_sdp, _device) = DeviceSide::offer().await.expect("device offer");
    let started = Instant::now();
    let (servers, late) = servers_for_offer_with_late(&url, token, CUSTOM_STUN).await;
    assert!(
        started.elapsed() < WAIT_LIMIT,
        "the offer waits at most 3 seconds"
    );
    assert!(only_stun(&servers), "the late answer is not waited for");
    let late = late.expect("a timed-out offer keeps its fetch for the live connection");
    let (_answer, peer) = Peer::answer_offer_for_loopback_tests(servers, &offer_sdp)
        .await
        .expect("host answer");
    super::peer::inject_when_ready(peer.live_handle(), late).await;
    assert!(
        peer.configured_urls()
            .await
            .iter()
            .any(|urls| urls == &vec![PROVIDER_URL.to_string()]),
        "the late relay joins the live connection's servers"
    );
    assert_eq!(
        hits_of(&hits),
        1,
        "the late credential was not asked for twice"
    );
    peer.close().await;
    invalidate_turn_cache();
}

#[tokio::test]
async fn late_credential_reaches_the_live_connection() {
    let _guard = CACHE_GUARD.lock().await;
    invalidate_turn_cache();
    let (offer_sdp, _device) = DeviceSide::offer().await.expect("device offer");
    let (_answer, peer) = Peer::answer_offer_for_loopback_tests(vec![], &offer_sdp)
        .await
        .expect("host answer");
    peer.live_handle()
        .inject_turn_servers(vec![provider_server()])
        .await;
    assert!(
        peer.configured_urls()
            .await
            .iter()
            .any(|urls| urls == &vec![PROVIDER_URL.to_string()]),
        "the late relay joins the live connection's servers"
    );
    peer.close().await;
    invalidate_turn_cache();
}

#[tokio::test]
async fn injecting_the_same_turn_server_twice_keeps_one_entry() {
    let _guard = CACHE_GUARD.lock().await;
    invalidate_turn_cache();
    let (offer_sdp, _device) = DeviceSide::offer().await.expect("device offer");
    let (_answer, peer) = Peer::answer_offer_for_loopback_tests(vec![], &offer_sdp)
        .await
        .expect("host answer");
    let turn_server = |url: &str| IceServer {
        urls: vec![url.to_string()],
        username: Some("u".to_string()),
        credential: Some("p".to_string()),
    };
    peer.live_handle()
        .inject_turn_servers(vec![turn_server("turn:localhost:3478")])
        .await;
    peer.live_handle()
        .inject_turn_servers(vec![turn_server("turn:127.0.0.1:3478")])
        .await;
    assert_eq!(
        peer.configured_urls().await,
        vec![vec!["turn:127.0.0.1:3478".to_string()]],
        "resolving before dedup stores the literal once and deduplicates hostname vs literal"
    );
    peer.close().await;
    invalidate_turn_cache();
}

#[tokio::test]
async fn relay_url_change_stops_the_old_renewal() {
    let _guard = CACHE_GUARD.lock().await;
    invalidate_turn_cache();
    let token = "token-url-change";
    let (old_url, old_hits) = start_turn_relay(NO_DELAY, 3).await;
    let (new_url, new_hits) = start_turn_relay(NO_DELAY, 3600).await;
    assert!(provider_answered(
        &servers_for_offer(&old_url, token, CUSTOM_STUN).await
    ));
    assert!(provider_answered(
        &servers_for_offer(&new_url, token, CUSTOM_STUN).await
    ));
    // The old renewal would have fired at 2s; the URL change must stop it.
    tokio::time::sleep(Duration::from_millis(2300)).await;
    assert_eq!(
        hits_of(&old_hits),
        1,
        "the old relay gets no renewal request after the URL changed"
    );
    assert_eq!(hits_of(&new_hits), 1);
    invalidate_turn_cache();
}
