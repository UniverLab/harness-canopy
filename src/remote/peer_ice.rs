//! TURN credentials for one peer, fetched from the relay.
//!
//! [`fetch_ice_servers`] asks the relay for a short-lived TURN credential;
//! the transport in [`super::peer`] turns the answer into connection config.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context as _, Result};
use serde::Deserialize;

use super::peer::IceServer;

/// Probes per candidate pair, 200 ms apart: 30 s. The library's 7 give up in
/// 1.4 s, before a phone on Wi-Fi has the answer; behind a NAT the host's own
/// probes are what let that phone in.
pub const ICE_PROBES: u16 = 150;

/// How long to wait for the relay's TURN credential response.
const RELAY_TIMEOUT: Duration = Duration::from_secs(10);

/// The pre-upgrade STUN fallback, kept only as the value
/// `domain::config_pin` writes for already-configured installs. The live
/// fallback comes from the `remote.stun_fallback` setting instead.
pub const LEGACY_STUN_URL: &str = "stun:stun.l.google.com:19302";

/// How many times [`fetch_ice_servers_or_fallback`] tries the relay.
const FETCH_ATTEMPTS: u32 = 3;

/// Base backoff step between fetch attempts; attempt `n` waits `n` steps.
const RETRY_BACKOFF_STEP: Duration = Duration::from_millis(100);

/// Backup ICE servers from the configured `remote.stun_fallback` value: the
/// single server, no credentials — or empty when the setting is empty.
pub fn fallback_ice_servers(stun_fallback: &str) -> Vec<IceServer> {
    if stun_fallback.is_empty() {
        return Vec::new();
    }
    vec![IceServer {
        urls: vec![stun_fallback.to_string()],
        username: None,
        credential: None,
    }]
}

/// The relay's TURN credentials, kept in memory and reused while at least
/// half of their lifetime remains. Keyed on the relay URL and the signed-in
/// identity's token, so a URL or identity change misses; a logout clears it
/// outright (see [`invalidate_turn_cache`]). Failed or empty fetches are
/// never stored. Never logged, never written to disk.
struct CachedTurn {
    /// The `relay_url` the credentials were fetched from.
    relay_url: String,
    /// The bearer token they were fetched with.
    token: String,
    /// The servers the relay handed out.
    servers: Vec<IceServer>,
    /// When the relay answered.
    fetched_at: Instant,
    /// The lifetime the relay's answer stated.
    ttl: Duration,
}

/// The one cached credential set, if any. Process-wide and memory-only.
static TURN_CACHE: Mutex<Option<CachedTurn>> = Mutex::new(None);

/// The cached servers when they belong to this relay and identity and at
/// least half of their lifetime remains.
fn cached_turn_servers(relay_url: &str, token: &str) -> Option<Vec<IceServer>> {
    let cache = TURN_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let entry = cache.as_ref()?;
    if entry.relay_url != relay_url || entry.token != token {
        return None;
    }
    if entry.fetched_at.elapsed() <= entry.ttl / 2 {
        Some(entry.servers.clone())
    } else {
        None
    }
}

/// Forget the cached credentials, if any. Called on logout; a relay URL or
/// identity change already misses the cache and replaces it on success.
pub(crate) fn invalidate_turn_cache() {
    *TURN_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// Tries [`fetch_ice_servers`] up to [`FETCH_ATTEMPTS`] times with a fixed
/// backoff, then falls back to [`fallback_ice_servers`] instead of leaving
/// the host with no ICE servers. A 200 that yields no usable servers counts
/// as a failed attempt: returning it would leave the host with no ICE
/// servers, which is exactly what the fallback prevents. A later call that
/// succeeds returns the provider servers and refreshes the in-memory reuse
/// cache; a failed request is never cached. With an empty
/// setting the fallback list is empty and the peer proceeds with whatever
/// the relay supplied (none).
pub async fn fetch_ice_servers_or_fallback(
    relay_url: &str,
    token: &str,
    stun_fallback: &str,
) -> Vec<IceServer> {
    if let Some(servers) = cached_turn_servers(relay_url, token) {
        return servers;
    }
    // A URL or identity change, or an expired entry, discards whatever was
    // cached before asking again; a failed fetch below then leaves nothing.
    invalidate_turn_cache();
    let mut last_error = String::new();
    for attempt in 1..=FETCH_ATTEMPTS {
        match fetch_ice_servers_with_ttl(relay_url, token).await {
            Ok((servers, _)) if servers.is_empty() => {
                last_error = "the relay returned no ICE servers".to_string();
            }
            Ok((servers, ttl)) => {
                if let Some(ttl) = ttl {
                    if !ttl.is_zero() {
                        *TURN_CACHE
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(CachedTurn {
                            relay_url: relay_url.to_string(),
                            token: token.to_string(),
                            servers: servers.clone(),
                            fetched_at: Instant::now(),
                            ttl,
                        });
                    }
                }
                return servers;
            }
            Err(error) => last_error = format!("{error:#}"),
        }
        if attempt < FETCH_ATTEMPTS {
            tokio::time::sleep(RETRY_BACKOFF_STEP * attempt).await;
        }
    }
    if stun_fallback.is_empty() {
        tracing::warn!(
            "remote: no ICE servers from the relay after {FETCH_ATTEMPTS} attempts ({last_error}); no STUN fallback configured"
        );
    } else {
        tracing::warn!(
            "remote: no ICE servers from the relay after {FETCH_ATTEMPTS} attempts ({last_error}); falling back to the configured STUN server"
        );
    }
    fallback_ice_servers(stun_fallback)
}

/// Asks the relay for ICE servers: `GET <relay_url>/turn` with the host token.
///
/// A non-200 response is an error rather than an empty list, because an empty
/// list would silently downgrade the session to host candidates and only fail
/// later, at connection time.
///
/// # Errors
///
/// Returns an error when the request fails, the status is not 200, or the body
/// is not the expected JSON shape.
/// Single-attempt fetch, for the fake relay in `connection_tests` only.
#[cfg(test)]
pub async fn fetch_ice_servers(relay_url: &str, token: &str) -> Result<Vec<IceServer>> {
    Ok(fetch_ice_servers_with_ttl(relay_url, token).await?.0)
}

/// Asks the relay for ICE servers together with the credential lifetime the
/// relay's answer states, if any. The second element is `None` when the relay
/// says no lifetime, and callers must not cache those credentials.
async fn fetch_ice_servers_with_ttl(
    relay_url: &str,
    token: &str,
) -> Result<(Vec<IceServer>, Option<Duration>)> {
    let url = format!("{}/turn", relay_url.trim_end_matches('/'));
    let client = reqwest::Client::builder()
        .timeout(RELAY_TIMEOUT)
        .build()
        .context("build the relay HTTP client")?;
    let response = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .await
        .with_context(|| format!("GET {url}"))?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(anyhow!("GET {url} returned HTTP {}", response.status()));
    }
    let body: TurnResponse = response
        .json()
        .await
        .with_context(|| format!("decode the ICE servers in the GET {url} response"))?;
    let ttl = body.ttl.map(Duration::from_secs);
    Ok((
        body.ice_servers
            .into_iter()
            .filter_map(|server| {
                let urls = server.urls.map(Urls::into_vec).unwrap_or_default();
                if urls.is_empty() {
                    return None;
                }
                Some(IceServer {
                    urls,
                    username: server.username,
                    credential: server.credential,
                })
            })
            .collect(),
        ttl,
    ))
}

/// `{ "iceServers": [ { "urls": [...], "username": "...", "credential": "..." } ], "ttl": 3600 }`
///
/// `ttl` is the credential lifetime in seconds the relay states; absent when
/// the relay says none, and those credentials are never reused.
#[derive(Debug, Deserialize)]
struct TurnResponse {
    #[serde(rename = "iceServers")]
    ice_servers: Vec<IceServerBody>,
    #[serde(default)]
    ttl: Option<u64>,
}

/// One entry of [`TurnResponse`]; `urls` is either a list or a single string.
#[derive(Debug, Deserialize)]
struct IceServerBody {
    #[serde(default)]
    urls: Option<Urls>,
    #[serde(default)]
    username: Option<String>,
    #[serde(default)]
    credential: Option<String>,
}

/// Both spellings the WebRTC specification allows for `urls`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Urls {
    /// `"urls": ["turn:...", "stun:..."]`
    Many(Vec<String>),
    /// `"urls": "turn:..."`
    One(String),
}

impl Urls {
    /// Flattens either spelling into a list.
    fn into_vec(self) -> Vec<String> {
        match self {
            Self::Many(urls) => urls,
            Self::One(url) => vec![url],
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    use axum::extract::State;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::{Json, Router};
    use serde_json::json;

    use super::*;

    const PROVIDER_URL: &str = "turn:provider.example:3478";

    #[derive(Clone)]
    struct FlakyTurn {
        hits: Arc<AtomicU32>,
        fail_times: Arc<AtomicU32>,
        empty_times: Arc<AtomicU32>,
        ttl: Option<u64>,
    }

    async fn flaky_handler(State(state): State<FlakyTurn>) -> impl IntoResponse {
        let n = state.hits.fetch_add(1, Ordering::SeqCst) + 1;
        let fail_times = state.fail_times.load(Ordering::SeqCst);
        if n <= fail_times {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": "boom"})),
            )
                .into_response()
        } else if n <= fail_times.saturating_add(state.empty_times.load(Ordering::SeqCst)) {
            (StatusCode::OK, Json(json!({"iceServers": []}))).into_response()
        } else {
            (
                StatusCode::OK,
                Json(json!({"iceServers": [{"urls": [PROVIDER_URL], "username": "u", "credential": "p"}], "ttl": state.ttl})),
            )
                .into_response()
        }
    }

    async fn start_flaky(fail_times: u32) -> (String, Arc<AtomicU32>, Arc<AtomicU32>) {
        start_flaky_with_empty(fail_times, 0).await
    }

    async fn start_flaky_with_empty(
        fail_times: u32,
        empty_times: u32,
    ) -> (String, Arc<AtomicU32>, Arc<AtomicU32>) {
        start_flaky_with_empty_and_ttl(fail_times, empty_times, None).await
    }

    async fn start_flaky_with_empty_and_ttl(
        fail_times: u32,
        empty_times: u32,
        ttl: Option<u64>,
    ) -> (String, Arc<AtomicU32>, Arc<AtomicU32>) {
        let hits = Arc::new(AtomicU32::new(0));
        let fail_times = Arc::new(AtomicU32::new(fail_times));
        let state = FlakyTurn {
            hits: Arc::clone(&hits),
            fail_times: Arc::clone(&fail_times),
            empty_times: Arc::new(AtomicU32::new(empty_times)),
            ttl,
        };
        let app = Router::new()
            .route("/turn", get(flaky_handler))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the fake relay");
        let addr = listener.local_addr().expect("fake relay addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), hits, fail_times)
    }

    fn has_fallback(servers: &[IceServer], stun: &str) -> bool {
        servers
            .iter()
            .flat_map(|server| &server.urls)
            .any(|url| url == stun)
    }

    const CUSTOM_STUN: &str = "stun:custom.example:3478";

    /// Serializes every test that touches the process-wide `TURN_CACHE`:
    /// parallel tests would otherwise invalidate or populate each other's
    /// entries through the shared static.
    static CACHE_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn fail_twice_then_ok_recovers_without_fallback() {
        let _guard = CACHE_GUARD.lock().await;
        let (relay_url, hits, _) = start_flaky(2).await;
        let servers = fetch_ice_servers_or_fallback(&relay_url, "test-token", CUSTOM_STUN).await;
        assert_eq!(
            hits.load(Ordering::SeqCst),
            3,
            "two failures then a success"
        );
        assert_eq!(servers.len(), 1, "the provider hands out one server");
        assert_eq!(servers[0].urls, vec![PROVIDER_URL.to_string()]);
        assert_eq!(servers[0].username.as_deref(), Some("u"));
        assert_eq!(servers[0].credential.as_deref(), Some("p"));
        assert!(
            !has_fallback(&servers, CUSTOM_STUN),
            "a successful relay fetch ignores the setting"
        );
    }

    #[tokio::test]
    async fn fail_always_leaves_fallback_stun() {
        let _guard = CACHE_GUARD.lock().await;
        let (relay_url, hits, _) = start_flaky(u32::MAX).await;
        let servers =
            fetch_ice_servers_or_fallback(&relay_url, "test-token", LEGACY_STUN_URL).await;
        assert_eq!(hits.load(Ordering::SeqCst), 3, "the retry is bounded");
        assert_eq!(
            servers.len(),
            1,
            "the fallback is one STUN server, not empty"
        );
        assert_eq!(servers[0].urls, vec![LEGACY_STUN_URL.to_string()]);
        assert!(servers[0].username.is_none(), "STUN has no username");
        assert!(servers[0].credential.is_none(), "STUN has no credential");
        let expected = fallback_ice_servers(LEGACY_STUN_URL);
        assert_eq!(servers[0].urls, expected[0].urls);
    }

    #[tokio::test]
    async fn empty_setting_never_yields_a_google_url() {
        let _guard = CACHE_GUARD.lock().await;
        let (relay_url, hits, _) = start_flaky(u32::MAX).await;
        let servers = fetch_ice_servers_or_fallback(&relay_url, "test-token", "").await;
        assert_eq!(hits.load(Ordering::SeqCst), 3, "the retry is bounded");
        assert!(
            servers.is_empty(),
            "an empty setting yields an empty fallback list"
        );
        assert!(
            !servers
                .iter()
                .flat_map(|server| &server.urls)
                .any(|url| url.contains("google")),
            "no Google URL without a configured fallback"
        );
        assert!(fallback_ice_servers("").is_empty());
    }

    #[tokio::test]
    async fn set_value_yields_that_server() {
        let _guard = CACHE_GUARD.lock().await;
        let (relay_url, _, _) = start_flaky(u32::MAX).await;
        let servers = fetch_ice_servers_or_fallback(&relay_url, "test-token", CUSTOM_STUN).await;
        assert_eq!(servers.len(), 1, "the setting yields one STUN server");
        assert_eq!(servers[0].urls, vec![CUSTOM_STUN.to_string()]);
        assert!(servers[0].username.is_none(), "STUN has no username");
        assert!(servers[0].credential.is_none(), "STUN has no credential");
    }

    #[tokio::test]
    async fn empty_list_retries_then_falls_back_to_stun() {
        let _guard = CACHE_GUARD.lock().await;
        let (relay_url, hits, _) = start_flaky_with_empty(0, u32::MAX).await;
        let servers = fetch_ice_servers_or_fallback(&relay_url, "test-token", CUSTOM_STUN).await;
        assert_eq!(
            hits.load(Ordering::SeqCst),
            3,
            "an empty list retries like a failure"
        );
        assert_eq!(servers.len(), 1, "the fallback replaces the empty list");
        assert_eq!(servers[0].urls, vec![CUSTOM_STUN.to_string()]);
        assert!(servers[0].username.is_none(), "STUN has no username");
        assert!(servers[0].credential.is_none(), "STUN has no credential");
    }

    #[tokio::test]
    async fn empty_then_ok_recovers_without_fallback() {
        let _guard = CACHE_GUARD.lock().await;
        let (relay_url, hits, _) = start_flaky_with_empty(0, 2).await;
        let servers = fetch_ice_servers_or_fallback(&relay_url, "test-token", "").await;
        assert_eq!(
            hits.load(Ordering::SeqCst),
            3,
            "two empty lists then a success"
        );
        assert_eq!(servers.len(), 1, "the provider hands out one server");
        assert_eq!(servers[0].urls, vec![PROVIDER_URL.to_string()]);
        assert!(
            !has_fallback(&servers, CUSTOM_STUN),
            "no fallback after a success"
        );
    }

    #[tokio::test]
    async fn fresh_credentials_are_reused_without_asking_again() {
        let _guard = CACHE_GUARD.lock().await;
        invalidate_turn_cache();
        let (relay_url, hits, _) = start_flaky_with_empty_and_ttl(0, 0, Some(3600)).await;
        let first =
            fetch_ice_servers_or_fallback(&relay_url, "test-token-reuse", CUSTOM_STUN).await;
        assert_eq!(first.len(), 1, "the provider hands out one server");
        let second =
            fetch_ice_servers_or_fallback(&relay_url, "test-token-reuse", CUSTOM_STUN).await;
        assert_eq!(second.len(), 1, "the cached servers serve the next peer");
        assert_eq!(second[0].urls, first[0].urls);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "the second peer reuses the credentials instead of asking again"
        );
        invalidate_turn_cache();
    }

    #[tokio::test]
    async fn expired_credentials_are_fetched_again() {
        let _guard = CACHE_GUARD.lock().await;
        invalidate_turn_cache();
        let (relay_url, hits, _) = start_flaky_with_empty_and_ttl(0, 0, Some(0)).await;
        let first =
            fetch_ice_servers_or_fallback(&relay_url, "test-token-expiry-zero", CUSTOM_STUN).await;
        assert_eq!(first.len(), 1);
        let second =
            fetch_ice_servers_or_fallback(&relay_url, "test-token-expiry-zero", CUSTOM_STUN).await;
        assert_eq!(second.len(), 1);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "a zero lifetime is already past its half, so every peer asks again"
        );
        invalidate_turn_cache();
    }

    #[tokio::test]
    async fn identity_change_discards_the_cache() {
        let _guard = CACHE_GUARD.lock().await;
        invalidate_turn_cache();
        let (relay_url, hits, _) = start_flaky_with_empty_and_ttl(0, 0, Some(3600)).await;
        let first =
            fetch_ice_servers_or_fallback(&relay_url, "test-token-identity-a", CUSTOM_STUN).await;
        assert_eq!(first.len(), 1);
        let second =
            fetch_ice_servers_or_fallback(&relay_url, "test-token-identity-b", CUSTOM_STUN).await;
        assert_eq!(
            second.len(),
            1,
            "the next identity fetches its own credentials"
        );
        let third =
            fetch_ice_servers_or_fallback(&relay_url, "test-token-identity-b", CUSTOM_STUN).await;
        assert_eq!(third.len(), 1);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "one fetch per identity, then reuse within each identity"
        );
        invalidate_turn_cache();
    }

    #[tokio::test]
    async fn relay_url_change_discards_the_cache() {
        let _guard = CACHE_GUARD.lock().await;
        invalidate_turn_cache();
        let token = "test-token-url-change";
        let (first_url, first_hits, _) = start_flaky_with_empty_and_ttl(0, 0, Some(3600)).await;
        let (second_url, second_hits, _) = start_flaky_with_empty_and_ttl(0, 0, Some(3600)).await;
        assert_eq!(
            fetch_ice_servers_or_fallback(&first_url, token, CUSTOM_STUN)
                .await
                .len(),
            1
        );
        assert_eq!(
            fetch_ice_servers_or_fallback(&second_url, token, CUSTOM_STUN)
                .await
                .len(),
            1,
            "the changed relay URL fetches instead of reusing the old relay's credentials"
        );
        assert_eq!(
            fetch_ice_servers_or_fallback(&first_url, token, CUSTOM_STUN)
                .await
                .len(),
            1
        );
        assert_eq!(first_hits.load(Ordering::SeqCst), 2);
        assert_eq!(second_hits.load(Ordering::SeqCst), 1);
        invalidate_turn_cache();
    }

    #[tokio::test]
    async fn logout_discards_the_cache() {
        let _guard = CACHE_GUARD.lock().await;
        invalidate_turn_cache();
        let token = "test-token-logout-invalidate";
        let (relay_url, hits, _) = start_flaky_with_empty_and_ttl(0, 0, Some(3600)).await;
        assert_eq!(
            fetch_ice_servers_or_fallback(&relay_url, token, CUSTOM_STUN)
                .await
                .len(),
            1
        );
        invalidate_turn_cache();
        assert_eq!(
            fetch_ice_servers_or_fallback(&relay_url, token, CUSTOM_STUN)
                .await
                .len(),
            1
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "after a logout the next peer asks again instead of reusing the old identity's credentials"
        );
        invalidate_turn_cache();
    }

    #[tokio::test]
    async fn failed_fetch_leaves_nothing_cached() {
        let _guard = CACHE_GUARD.lock().await;
        invalidate_turn_cache();
        let token = "test-token-failure";
        let (relay_url, hits, fail_times) =
            start_flaky_with_empty_and_ttl(u32::MAX, 0, Some(3600)).await;
        let first = fetch_ice_servers_or_fallback(&relay_url, token, CUSTOM_STUN).await;
        assert!(
            has_fallback(&first, CUSTOM_STUN),
            "a failing relay yields the fallback"
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            3,
            "the retry is bounded even with a lifetime configured"
        );
        let second = fetch_ice_servers_or_fallback(&relay_url, token, CUSTOM_STUN).await;
        assert!(
            has_fallback(&second, CUSTOM_STUN),
            "still failing, still the fallback"
        );
        assert_eq!(
            hits.load(Ordering::SeqCst),
            6,
            "a failed fetch leaves nothing cached, so the next peer asks again"
        );
        fail_times.store(0, Ordering::SeqCst);
        let third = fetch_ice_servers_or_fallback(&relay_url, token, CUSTOM_STUN).await;
        assert_eq!(third.len(), 1, "the recovered relay hands out one server");
        assert_eq!(third[0].urls, vec![PROVIDER_URL.to_string()]);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            7,
            "one fetch after the relay recovers"
        );
        invalidate_turn_cache();
    }

    #[tokio::test]
    async fn credentials_without_lifetime_are_never_reused() {
        let _guard = CACHE_GUARD.lock().await;
        invalidate_turn_cache();
        let token = "test-token-no-ttl";
        let (relay_url, hits, _) = start_flaky_with_empty_and_ttl(0, 0, None).await;
        let first = fetch_ice_servers_or_fallback(&relay_url, token, CUSTOM_STUN).await;
        assert_eq!(first.len(), 1, "the provider hands out one server");
        let second = fetch_ice_servers_or_fallback(&relay_url, token, CUSTOM_STUN).await;
        assert_eq!(second.len(), 1, "the provider hands out one server");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "with no lifetime stated every peer asks again"
        );
        invalidate_turn_cache();
    }

    #[tokio::test]
    async fn past_half_life_fetches_again() {
        let _guard = CACHE_GUARD.lock().await;
        invalidate_turn_cache();
        let token = "test-token-half-life";
        let (relay_url, hits, _) = start_flaky_with_empty_and_ttl(0, 0, Some(2)).await;
        let first = fetch_ice_servers_or_fallback(&relay_url, token, CUSTOM_STUN).await;
        assert_eq!(first.len(), 1, "the provider hands out one server");
        let second = fetch_ice_servers_or_fallback(&relay_url, token, CUSTOM_STUN).await;
        assert_eq!(second.len(), 1, "a fresh peer reuses the credentials");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "well within the lifetime the second peer asks nothing"
        );
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let third = fetch_ice_servers_or_fallback(&relay_url, token, CUSTOM_STUN).await;
        assert_eq!(third.len(), 1, "the provider hands out one server");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "past half of the 2s lifetime the next peer asks again"
        );
        invalidate_turn_cache();
    }

    #[tokio::test]
    async fn auth_logout_discards_the_cache() {
        let _guard = CACHE_GUARD.lock().await;
        invalidate_turn_cache();
        let token = "test-token-logout-auth";
        let (relay_url, hits, _) = start_flaky_with_empty_and_ttl(0, 0, Some(3600)).await;
        let first = fetch_ice_servers_or_fallback(&relay_url, token, CUSTOM_STUN).await;
        assert_eq!(first.len(), 1, "the provider hands out one server");
        let dir = tempfile::TempDir::new().expect("a scratch data dir");
        crate::remote::auth::logout(dir.path()).expect("logout with no stored identity succeeds");
        let second = fetch_ice_servers_or_fallback(&relay_url, token, CUSTOM_STUN).await;
        assert_eq!(second.len(), 1, "the provider hands out one server");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "after a logout the next peer asks again"
        );
        invalidate_turn_cache();
    }

    #[tokio::test]
    async fn later_success_clears_fallback() {
        let _guard = CACHE_GUARD.lock().await;
        let (relay_url, hits, fail_times) = start_flaky(u32::MAX).await;
        let first = fetch_ice_servers_or_fallback(&relay_url, "test-token", CUSTOM_STUN).await;
        assert!(
            has_fallback(&first, CUSTOM_STUN),
            "a failing relay yields the fallback"
        );
        fail_times.store(0, Ordering::SeqCst);
        let second = fetch_ice_servers_or_fallback(&relay_url, "test-token", CUSTOM_STUN).await;
        assert!(
            !has_fallback(&second, CUSTOM_STUN),
            "a later success restores provider servers"
        );
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].urls, vec![PROVIDER_URL.to_string()]);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            4,
            "three failed attempts, then one success"
        );
    }
}
