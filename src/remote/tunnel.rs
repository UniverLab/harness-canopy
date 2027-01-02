//! Loopback tunnel forwards: which ports the owner exposed, and the allow
//! rules every `tunnel_open` and `http_req` frame passes through.
//!
//! Forwards live in memory only, one table per data-channel peer (see
//! `bridge.rs`). Nothing here touches the network except
//! [`loopback_listening`], which dials `127.0.0.1:<port>` once to confirm
//! something listens right now. No host name, IP or scheme ever enters.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// At most this many forwarded ports per host.
pub const MAX_FORWARDS: usize = 4;
/// Ports below this are refused as `invalid_port`.
pub const MIN_PORT: u16 = 1024;
/// Request body cap: larger ends with `too_large`.
pub const MAX_BODY_BYTES: usize = 64 * 1024;
/// Up to this many requests in flight per forwarded port; more answer `busy`.
pub const MAX_IN_FLIGHT_PER_PORT: usize = 6;
/// Response bodies travel in chunks of at most this many bytes.
pub const BODY_CHUNK_BYTES: usize = 12 * 1024;
/// Pause reading the loopback socket above this many bytes in flight
/// (bytes sent minus bytes the channel reports as drained).
pub const BACKPRESSURE_BYTES: usize = 256 * 1024;
/// A forward with no request this long is closed with `tunnel_closed`.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Liveness probe timeout when checking whether a loopback port listens.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(200);
/// Longest a tunnel pump may wait to connect to `127.0.0.1:<port>`.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// A request that receives no byte this long ends with `timeout`.
pub const NO_BYTE_TIMEOUT: Duration = Duration::from_secs(30);

/// Why `tunnel_open` was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    InvalidPort,
    Unreachable,
    TooMany,
}

impl OpenError {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidPort => "invalid_port",
            Self::Unreachable => "unreachable",
            Self::TooMany => "too_many",
        }
    }
}

/// Why `http_req` was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReqError {
    NotForwarded,
    BadMethod,
    TooLarge,
    Busy,
}

impl ReqError {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotForwarded => "not_forwarded",
            Self::BadMethod => "bad_method",
            Self::TooLarge => "too_large",
            Self::Busy => "busy",
        }
    }
}

/// One forwarded port: when it last served a request (set to the open time
/// on insert, so the 15-minute idle clock starts at `tunnel_open`).
#[derive(Debug, Clone)]
pub struct Forward {
    pub last_req: Instant,
}

/// In-memory forward list. A port enters only through `tunnel_open` (or the
/// CLI `forward`), never implicitly.
#[derive(Debug, Default)]
pub struct TunnelTable {
    forwards: HashMap<u16, Forward>,
}

impl TunnelTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.forwards.len()
    }

    pub fn contains(&self, port: u16) -> bool {
        self.forwards.contains_key(&port)
    }

    /// Ports sorted ascending, for the `tunnel_list` answer.
    pub fn ports_sorted(&self) -> Vec<u16> {
        let mut ports: Vec<u16> = self.forwards.keys().copied().collect();
        ports.sort_unstable();
        ports
    }

    /// Pure range + capacity check: is `port` a candidate at all?
    pub fn check_open_rules(&self, port: u16) -> Result<(), OpenError> {
        if port < MIN_PORT {
            return Err(OpenError::InvalidPort);
        }
        if !self.forwards.contains_key(&port) && self.forwards.len() >= MAX_FORWARDS {
            return Err(OpenError::TooMany);
        }
        Ok(())
    }

    /// Full open check: range and capacity plus the liveness probe result.
    pub fn check_open(&self, port: u16, listening: bool) -> Result<(), OpenError> {
        self.check_open_rules(port)?;
        if !listening {
            return Err(OpenError::Unreachable);
        }
        Ok(())
    }

    /// Record an already-validated open at `now`.
    pub fn insert(&mut self, port: u16, now: Instant) {
        self.forwards.insert(port, Forward { last_req: now });
    }

    /// Drop a forward; `true` when it was listed.
    pub fn remove(&mut self, port: u16) -> bool {
        self.forwards.remove(&port).is_some()
    }

    /// Mark a request served on `port` at `now`.
    pub fn note_request(&mut self, port: u16, now: Instant) {
        if let Some(forward) = self.forwards.get_mut(&port) {
            forward.last_req = now;
        }
    }

    /// Drop forwards idle since `now - IDLE_TIMEOUT`; returns their ports.
    pub fn reap_idle(&mut self, now: Instant) -> Vec<u16> {
        let mut dropped = Vec::new();
        self.forwards.retain(|port, forward| {
            if now.duration_since(forward.last_req) >= IDLE_TIMEOUT {
                dropped.push(*port);
                false
            } else {
                true
            }
        });
        dropped.sort_unstable();
        dropped
    }

    pub fn clear(&mut self) {
        self.forwards.clear();
    }
}

/// Pure `http_req` allow check: forwarded, method, body cap, in-flight cap.
pub fn allow_req(
    table: &TunnelTable,
    port: u16,
    method: &str,
    body_total: usize,
    in_flight: usize,
) -> Result<(), ReqError> {
    if !table.contains(port) {
        return Err(ReqError::NotForwarded);
    }
    if !is_allowed_method(method) {
        return Err(ReqError::BadMethod);
    }
    if body_total > MAX_BODY_BYTES {
        return Err(ReqError::TooLarge);
    }
    if in_flight >= MAX_IN_FLIGHT_PER_PORT {
        return Err(ReqError::Busy);
    }
    Ok(())
}

/// Only these methods travel through the tunnel.
pub fn is_allowed_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "POST")
}

/// Does something listen on `127.0.0.1:<port>` right now? A short blocking
/// dial bounded by [`PROBE_TIMEOUT`]; called from a blocking task.
pub fn loopback_listening(port: u16) -> bool {
    let addr = format!("127.0.0.1:{port}");
    let Ok(parsed) = addr.parse::<std::net::SocketAddr>() else {
        return false;
    };
    std::net::TcpStream::connect_timeout(&parsed, PROBE_TIMEOUT).is_ok()
}

/// `true` when the sender must pause: more than [`BACKPRESSURE_BYTES`]
/// sent but not yet drained by the channel. Byte counts, never frame counts.
pub fn should_pause(bytes_sent: usize, bytes_drained: usize) -> bool {
    bytes_sent.saturating_sub(bytes_drained) > BACKPRESSURE_BYTES
}

/// `true` when no byte arrived between `last_byte_at` and `now`.
pub fn timed_out(last_byte_at: Instant, now: Instant) -> bool {
    now.duration_since(last_byte_at) >= NO_BYTE_TIMEOUT
}

/// Journal path: the path without its query string or fragment, so no
/// `token` value is ever logged.
pub fn path_without_query(path: &str) -> &str {
    let end = path.find(['?', '#']).unwrap_or(path.len());
    &path[..end]
}

/// Host-wide forwards entered through the CLI (`canopy remote forward`).
/// The CLI runs in its own process, so a per-bridge table can never see it:
/// the daemon keeps these in memory only (never persisted) and every live
/// bridge lists them alongside its per-session table. Phone opens stay
/// per-session; CLI opens stay here until closed, idle-reaped, or the
/// daemon restarts.
fn host_forwards() -> &'static std::sync::Mutex<std::collections::HashMap<u16, Instant>> {
    static HOST: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u16, Instant>>> =
        std::sync::OnceLock::new();
    HOST.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// How many host-wide CLI forwards are live right now.
pub fn host_forward_count() -> usize {
    host_forwards().lock().map(|map| map.len()).unwrap_or(0)
}

/// Sorted host-wide CLI forwards, for the union list answer.
pub fn host_forward_list() -> Vec<u16> {
    let mut ports: Vec<u16> = host_forwards()
        .lock()
        .map(|map| map.keys().copied().collect())
        .unwrap_or_default();
    ports.sort_unstable();
    ports
}

/// Validate and record one CLI forward at `now`: range, liveness and the
/// host-wide cap. A port already listed is refreshed, never double-counted.
pub fn host_forward_open(port: u16, listening: bool, now: Instant) -> Result<(), OpenError> {
    if port < MIN_PORT {
        return Err(OpenError::InvalidPort);
    }
    if !listening {
        return Err(OpenError::Unreachable);
    }
    let mut map = host_forwards().lock().expect("host forwards");
    if !map.contains_key(&port) && map.len() >= MAX_FORWARDS {
        return Err(OpenError::TooMany);
    }
    map.insert(port, now);
    Ok(())
}

/// Drop one host-wide CLI forward; `true` when it was listed.
pub fn host_forward_close(port: u16) -> bool {
    host_forwards()
        .lock()
        .map(|mut map| map.remove(&port).is_some())
        .unwrap_or(false)
}

/// Mark a host-wide forward as recently used at `now`.
pub fn host_note_request(port: u16, now: Instant) {
    if let Ok(mut map) = host_forwards().lock() {
        if let Some(seen) = map.get_mut(&port) {
            *seen = now;
        }
    }
}

/// Drop host-wide forwards idle since `now - IDLE_TIMEOUT`; returns ports.
pub fn host_reap_idle(now: Instant) -> Vec<u16> {
    let mut dropped = Vec::new();
    if let Ok(mut map) = host_forwards().lock() {
        map.retain(|port, seen| {
            if now.duration_since(*seen) >= IDLE_TIMEOUT {
                dropped.push(*port);
                false
            } else {
                true
            }
        });
    }
    dropped.sort_unstable();
    dropped
}

/// Test-only reset of the host-wide table: unit tests share one process.
#[cfg(test)]
pub fn host_forward_reset_for_test() {
    if let Ok(mut map) = host_forwards().lock() {
        map.clear();
    }
}
