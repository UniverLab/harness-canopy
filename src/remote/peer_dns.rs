//! Resolve STUN/TURN hostnames before the WebRTC driver starts.
//!
//! A slow or unresolvable hostname inside a `stun:` or `turn:` URL must never
//! stall `set_remote_description`, `create_answer`, or ICE checks on the
//! reachable servers. Resolution therefore happens up front, concurrently,
//! and bounded: each name gets one second. TLS servers (`stuns:`/`turns:`)
//! and literals pass through untouched; a plain hostname that fails to
//! resolve is dropped — along with any server left with no URLs — so the
//! driver never sees an unresolvable name and cannot stall on it.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::time::Duration;

use tokio::task::JoinSet;

use super::peer::IceServer;

/// One DNS lookup may take at most this long before its URL is dropped.
const DNS_TIMEOUT: Duration = Duration::from_secs(1);

/// Default port used only to run the lookup when the URL names none: only
/// the resolved addresses are kept, never this port.
const LOOKUP_PORT: u16 = 3478;

/// Rewrite every resolvable non-TLS `stun:`/`turn:` hostname to its IP
/// literal, preserving scheme, port, and query. Literals and
/// `stuns:`/`turns:` URLs pass through untouched. A hostname that does not
/// resolve within the timeout is dropped instead of being kept: keeping it
/// would hand the driver a name it must resolve again, stalling negotiation
/// on the reachable servers. Servers left with no URLs are dropped too.
pub async fn resolve_ice_servers(servers: Vec<IceServer>) -> Vec<IceServer> {
    let resolved = servers;
    let mut jobs: HashSet<(usize, usize)> = HashSet::new();
    let mut pending = JoinSet::new();
    for (server_index, server) in resolved.iter().enumerate() {
        for (url_index, url) in server.urls.iter().enumerate() {
            let Some(job) = resolve_job(url) else {
                continue;
            };
            jobs.insert((server_index, url_index));
            pending.spawn(async move { (server_index, url_index, job.resolve().await) });
        }
    }
    let mut replacements: HashMap<(usize, usize), String> = HashMap::new();
    while let Some(outcome) = pending.join_next().await {
        let Ok((server_index, url_index, replacement)) = outcome else {
            continue;
        };
        if let Some(url) = replacement {
            replacements.insert((server_index, url_index), url);
        }
    }
    let mut kept: Vec<IceServer> = Vec::with_capacity(resolved.len());
    for (server_index, server) in resolved.into_iter().enumerate() {
        let mut urls = Vec::with_capacity(server.urls.len());
        for (url_index, url) in server.urls.into_iter().enumerate() {
            if !jobs.contains(&(server_index, url_index)) {
                urls.push(url);
            } else if let Some(replacement) = replacements.remove(&(server_index, url_index)) {
                urls.push(replacement);
            }
            // Otherwise the hostname failed to resolve: drop the URL so the
            // driver never attempts its own lookup and never stalls on it.
        }
        if !urls.is_empty() {
            kept.push(IceServer {
                urls,
                username: server.username,
                credential: server.credential,
            });
        }
    }
    kept
}

/// The resolution for one URL, or `None` when it passes through untouched.
fn resolve_job(url: &str) -> Option<ResolveJob> {
    let (scheme, rest) = url.split_once(':')?;
    if scheme != "stun" && scheme != "turn" {
        return None;
    }
    let (authority, query) = rest
        .split_once('?')
        .map_or((rest, None), |(a, q)| (a, Some(q)));
    let (host, port) = split_host_port(authority);
    if host.parse::<IpAddr>().is_ok() {
        return None;
    }
    Some(ResolveJob {
        scheme: scheme.to_string(),
        host: host.to_string(),
        port: port.map(str::to_string),
        query: query.map(str::to_string),
        prefer_ipv4: scheme == "turn",
    })
}

/// One pending hostname resolution.
struct ResolveJob {
    scheme: String,
    host: String,
    port: Option<String>,
    query: Option<String>,
    prefer_ipv4: bool,
}

impl ResolveJob {
    /// Resolve the hostname within the timeout and rebuild the URL around
    /// the winning address, or `None` when the URL must be dropped.
    async fn resolve(self) -> Option<String> {
        let fallback = LOOKUP_PORT.to_string();
        let port = self
            .port
            .as_deref()
            .unwrap_or(&fallback)
            .parse::<u16>()
            .ok()?;
        let addrs = tokio::time::timeout(
            DNS_TIMEOUT,
            tokio::net::lookup_host((self.host.as_str(), port)),
        )
        .await
        .ok()?
        .ok()?
        .map(|addr| addr.ip())
        .collect::<Vec<_>>();
        let ip = if self.prefer_ipv4 {
            addrs
                .iter()
                .find(|ip| ip.is_ipv4())
                .or(addrs.first())
                .copied()?
        } else {
            addrs.first().copied()?
        };
        let authority = match (ip, &self.port) {
            (IpAddr::V6(_), Some(port)) => format!("[{ip}]:{port}"),
            (IpAddr::V6(_), None) => format!("[{ip}]"),
            (_, Some(port)) => format!("{ip}:{port}"),
            (_, None) => ip.to_string(),
        };
        let mut url = format!("{}:{authority}", self.scheme);
        if let Some(query) = self.query {
            url.push('?');
            url.push_str(&query);
        }
        Some(url)
    }
}

/// Split `authority` into host and optional port, tolerating bracketed IPv6.
fn split_host_port(authority: &str) -> (&str, Option<&str>) {
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, port) = rest.split_once(']').unwrap_or((rest, ""));
        let port = port.strip_prefix(':').filter(|port| !port.is_empty());
        return (host, port);
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && !port.is_empty() && !port.contains(':') => {
            (host, Some(port))
        }
        _ => (authority, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(url: &str) -> IceServer {
        IceServer {
            urls: vec![url.to_string()],
            username: None,
            credential: None,
        }
    }

    /// Literals and TLS schemes pass through untouched.
    #[tokio::test]
    async fn literals_and_tls_pass_through_untouched() {
        let servers = vec![
            server("stun:192.0.2.1:3478"),
            server("turns:turn.example.com:5349?transport=tcp"),
            server("stuns:stun.example.com:5349"),
        ];
        let resolved = resolve_ice_servers(servers).await;
        let urls: Vec<_> = resolved.iter().flat_map(|s| s.urls.clone()).collect();
        assert_eq!(
            urls,
            vec![
                "stun:192.0.2.1:3478",
                "turns:turn.example.com:5349?transport=tcp",
                "stuns:stun.example.com:5349",
            ]
        );
    }

    /// A plain hostname resolves to a literal with scheme, port, and query
    /// kept; an unresolvable name is dropped so the driver never stalls.
    #[tokio::test]
    async fn hostnames_resolve_and_failures_are_dropped() {
        let started = std::time::Instant::now();
        let resolved = resolve_ice_servers(vec![
            server("stun:localhost:3478?transport=udp"),
            server("turn:invalid.invalid:3478"),
        ])
        .await;
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "a bad hostname never stalls resolution"
        );
        let urls: Vec<_> = resolved.iter().flat_map(|s| s.urls.clone()).collect();
        assert_eq!(urls.len(), 1, "the bad hostname is dropped: {urls:?}");
        assert!(
            urls[0].starts_with("stun:127.0.0.1:3478?transport=udp")
                || urls[0].starts_with("stun:[::1]:3478?transport=udp"),
            "localhost resolves to a loopback literal: {}",
            urls[0]
        );
    }

    /// A server whose only URL fails to resolve is dropped as a whole.
    #[tokio::test]
    async fn unresolvable_only_server_is_dropped() {
        let resolved = resolve_ice_servers(vec![server("turn:invalid.invalid:3478")]).await;
        assert!(
            resolved.is_empty(),
            "no server with an unresolvable name reaches the driver"
        );
    }

    /// A `turn:` hostname prefers the IPv4 literal.
    #[tokio::test]
    async fn turn_prefers_ipv4() {
        let resolved = resolve_ice_servers(vec![server("turn:localhost:3478")]).await;
        let url = resolved[0].urls[0].clone();
        assert!(
            url.starts_with("turn:127.0.0.1:3478"),
            "turn prefers the IPv4 literal: {url}"
        );
    }
}
