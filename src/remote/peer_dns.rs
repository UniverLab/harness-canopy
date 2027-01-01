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

/// Rewrite every resolvable non-TLS `stun:`/`turn:` hostname to IP literals,
/// preserving scheme, port, and query. Literals and `stuns:`/`turns:` URLs
/// pass through untouched. A hostname that does not resolve within the
/// timeout is dropped instead of being kept: keeping it would hand the
/// driver a name it must resolve again, stalling negotiation on the
/// reachable servers. Servers left with no URLs are dropped too. One
/// exception keeps its name: a `turn:` hostname with IPv6-only answers,
/// because the driver formats `host:port` without brackets and a bracketed
/// literal would not survive it.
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
    let mut replacements: HashMap<(usize, usize), Vec<String>> = HashMap::new();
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
                urls.extend(replacement);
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
        original: url.to_string(),
    })
}

/// One pending hostname resolution.
struct ResolveJob {
    scheme: String,
    host: String,
    port: Option<String>,
    query: Option<String>,
    prefer_ipv4: bool,
    /// The untouched input URL, kept for the `turn:` IPv6-only passthrough.
    original: String,
}

/// Build one literal URL per available address family from `addrs`.
///
/// A `stun:` hostname (`prefer_ipv4` false) emits the first IPv4 literal
/// plus the first bracketed IPv6 literal when each family is present, so a
/// socket of either family finds a same-family `srflx` candidate. A `turn:`
/// hostname keeps IPv4 preferred and emits only the first IPv4 literal; an
/// empty return means either no address at all (drop the URL) or
/// IPv6-only answers for `turn:` (pass the original hostname through, since
/// the driver formats `host:port` without brackets). The caller tells those
/// two apart from whether `addrs` was empty.
fn urls_for_addrs(
    scheme: &str,
    port: Option<&str>,
    query: Option<&str>,
    addrs: &[IpAddr],
    prefer_ipv4: bool,
) -> Vec<String> {
    let pick = |v4: bool| {
        addrs
            .iter()
            .find(|ip| ip.is_ipv4() == v4)
            .map(|ip| url_for_ip(scheme, *ip, port, query))
    };
    if prefer_ipv4 {
        return pick(true).into_iter().collect();
    }
    [pick(true), pick(false)].into_iter().flatten().collect()
}

/// Rebuild one URL around a literal address, keeping scheme, port, and
/// query; IPv6 literals are bracketed.
fn url_for_ip(scheme: &str, ip: IpAddr, port: Option<&str>, query: Option<&str>) -> String {
    let authority = match (ip, port) {
        (IpAddr::V6(_), Some(port)) => format!("[{ip}]:{port}"),
        (IpAddr::V6(_), None) => format!("[{ip}]"),
        (_, Some(port)) => format!("{ip}:{port}"),
        (_, None) => ip.to_string(),
    };
    let mut url = format!("{scheme}:{authority}");
    if let Some(query) = query {
        url.push('?');
        url.push_str(query);
    }
    url
}

impl ResolveJob {
    /// Resolve the hostname within the timeout and rebuild the URLs around
    /// the winning addresses, or `None` when the URL must be dropped.
    async fn resolve(self) -> Option<Vec<String>> {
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
        self.urls_for_lookup(&addrs)
    }

    /// Pure decision over one lookup's addresses, without touching the
    /// network: `None` drops the URL, `Some` replaces it (with the original
    /// hostname for `turn:` IPv6-only passthrough).
    fn urls_for_lookup(&self, addrs: &[IpAddr]) -> Option<Vec<String>> {
        if addrs.is_empty() {
            return None;
        }
        let urls = urls_for_addrs(
            &self.scheme,
            self.port.as_deref(),
            self.query.as_deref(),
            addrs,
            self.prefer_ipv4,
        );
        if urls.is_empty() {
            // `turn:` with IPv6-only answers: the driver formats `host:port`
            // without brackets, so a bracketed literal would break it. Keep
            // the hostname; the driver resolves it for its own family.
            if self.prefer_ipv4 {
                return Some(vec![self.original.clone()]);
            }
            return None;
        }
        Some(urls)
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
        assert!(
            !urls.is_empty() && urls.len() <= 2,
            "localhost resolves to one literal per family, the bad name drops: {urls:?}"
        );
        assert!(
            urls.iter()
                .all(|url| url.starts_with("stun:127.0.0.1:3478?transport=udp")
                    || url.starts_with("stun:[::1]:3478?transport=udp")),
            "localhost resolves to loopback literals only: {urls:?}"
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

    /// Fixed lookup answers with IPv6 first, so no test touches real DNS.
    fn v6_first() -> Vec<IpAddr> {
        vec![
            "2001:db8::1".parse().expect("v6 fixture"),
            "192.0.2.1".parse().expect("v4 fixture"),
        ]
    }

    fn job(url: &str) -> ResolveJob {
        resolve_job(url).expect("a hostname URL is a job")
    }

    /// A `stun:` hostname keeps one literal per family even when IPv6
    /// answers first, so IPv4 sockets still get their `srflx` candidate.
    #[test]
    fn stun_keeps_every_family() {
        let urls = job("stun:example.com:3478?transport=udp").urls_for_lookup(&v6_first());
        assert_eq!(
            urls,
            Some(vec![
                "stun:192.0.2.1:3478?transport=udp".to_string(),
                "stun:[2001:db8::1]:3478?transport=udp".to_string(),
            ])
        );
    }

    /// A `turn:` hostname with both families resolves to the IPv4 literal.
    #[test]
    fn turn_keeps_ipv4_literal() {
        let urls = job("turn:example.com:3478").urls_for_lookup(&v6_first());
        assert_eq!(urls, Some(vec!["turn:192.0.2.1:3478".to_string()]));
    }

    /// A `turn:` hostname with IPv6-only answers passes through untouched:
    /// the driver formats `host:port` without brackets.
    #[test]
    fn turn_ipv6_only_passes_original_through() {
        let v6: Vec<IpAddr> = vec!["2001:db8::1".parse().expect("v6 fixture")];
        let urls = job("turn:example.com:3478").urls_for_lookup(&v6);
        assert_eq!(urls, Some(vec!["turn:example.com:3478".to_string()]));
    }

    /// An empty lookup drops the URL for either scheme.
    #[test]
    fn empty_lookup_drops_the_url() {
        assert!(
            job("stun:example.com:3478").urls_for_lookup(&[]).is_none(),
            "stun with no addresses drops"
        );
        assert!(
            job("turn:example.com:3478").urls_for_lookup(&[]).is_none(),
            "turn with no addresses drops"
        );
    }
}
