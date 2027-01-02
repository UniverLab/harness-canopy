//! Per-attempt WebRTC connection diagnostics for failed handshakes.
//!
//! Collects counters only — never raw candidate strings, IP addresses, ports,
//! ICE ufrags/passwords, or TURN credentials. If a peer closes before its data
//! channel opens, [`AttemptStats::format_line`] emits one info-level summary
//! line explaining what was gathered, received, dropped, ordered, and tried.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use webrtc::peer_connection::{PeerConnection, RTCStatsReport, RTCStatsReportEntry, StatsSelector};

/// Parsed ICE candidate type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateType {
    /// Local interface candidate (`typ host`).
    Host,
    /// Server-reflexive candidate from STUN (`typ srflx`).
    Srflx,
    /// Relayed candidate from TURN (`typ relay`).
    Relay,
    /// Any other or unrecognized type (for example `prflx` or malformed).
    Other,
}

/// Parsed IP address family for an ICE candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressFamily {
    /// IPv4 address literal.
    V4,
    /// IPv6 address literal.
    V6,
    /// Missing, mDNS, or unparseable address token.
    Unknown,
}

/// Counts of candidates broken down by type and address family.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CandidateCounts {
    /// Host IPv4 candidates.
    pub host_v4: u64,
    /// Host IPv6 candidates.
    pub host_v6: u64,
    /// Host candidates without a literal IP family.
    pub host_other: u64,
    /// Server-reflexive IPv4 candidates.
    pub srflx_v4: u64,
    /// Server-reflexive IPv6 candidates.
    pub srflx_v6: u64,
    /// Server-reflexive candidates without a literal IP family.
    pub srflx_other: u64,
    /// Relay IPv4 candidates.
    pub relay_v4: u64,
    /// Relay IPv6 candidates.
    pub relay_v6: u64,
    /// Relay candidates without a literal IP family.
    pub relay_other: u64,
    /// Other/unknown-type candidates.
    pub other: u64,
}

impl CandidateCounts {
    /// Increment the bucket for one classified candidate.
    pub fn record(&mut self, typ: CandidateType, family: AddressFamily) {
        match (typ, family) {
            (CandidateType::Host, AddressFamily::V4) => self.host_v4 += 1,
            (CandidateType::Host, AddressFamily::V6) => self.host_v6 += 1,
            (CandidateType::Host, AddressFamily::Unknown) => self.host_other += 1,
            (CandidateType::Srflx, AddressFamily::V4) => self.srflx_v4 += 1,
            (CandidateType::Srflx, AddressFamily::V6) => self.srflx_v6 += 1,
            (CandidateType::Srflx, AddressFamily::Unknown) => self.srflx_other += 1,
            (CandidateType::Relay, AddressFamily::V4) => self.relay_v4 += 1,
            (CandidateType::Relay, AddressFamily::V6) => self.relay_v6 += 1,
            (CandidateType::Relay, AddressFamily::Unknown) => self.relay_other += 1,
            (CandidateType::Other, _) => self.other += 1,
        }
    }

    /// Add every bucket from `other` into `self`.
    pub fn merge(&mut self, other: &Self) {
        self.host_v4 += other.host_v4;
        self.host_v6 += other.host_v6;
        self.host_other += other.host_other;
        self.srflx_v4 += other.srflx_v4;
        self.srflx_v6 += other.srflx_v6;
        self.srflx_other += other.srflx_other;
        self.relay_v4 += other.relay_v4;
        self.relay_v6 += other.relay_v6;
        self.relay_other += other.relay_other;
        self.other += other.other;
    }

    fn format_compact(&self) -> String {
        format!(
            "host(v4={},v6={}),srflx(v4={},v6={}),relay(v4={},v6={}),other={}",
            self.host_v4,
            self.host_v6,
            self.srflx_v4,
            self.srflx_v6,
            self.relay_v4,
            self.relay_v6,
            self.host_other + self.srflx_other + self.relay_other + self.other,
        )
    }
}

/// Remote ICE candidates that arrived at the relay before a peer registered.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct EarlyIce {
    /// Classified candidate counts.
    pub counts: CandidateCounts,
    /// Number of early candidates lost because no live peer existed to receive them.
    pub lost: u64,
}

impl EarlyIce {
    /// Record one unrouted remote candidate (not buffered, so counted as lost).
    pub fn record_lost(&mut self, typ: CandidateType, family: AddressFamily) {
        self.counts.record(typ, family);
        self.lost += 1;
    }
}

/// One observation of the ICE transport's selected pair.
///
/// `id` is the local/remote candidate-id pair: it identifies the exact pair
/// so a move between two pairs of the same types still counts. It never
/// holds addresses, ports, or credentials. `types` carries only the
/// sanitized type labels shown in the log lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SelectedPair {
    /// Local/remote candidate ids identifying this exact pair.
    pub id: (String, String),
    /// Sanitized local/remote type labels for display.
    pub types: (String, String),
}

/// Diagnostic counters for one WebRTC connection attempt.
///
/// Never holds raw candidate strings, addresses, ports, or credentials.
#[derive(Debug, Clone)]
pub struct AttemptStats {
    /// Local candidates created by the stack.
    pub local: CandidateCounts,
    /// Remote candidates received by the host.
    pub remote: CandidateCounts,
    /// Local candidates forwarded to the relay signal channel.
    pub local_sent: u64,
    /// Local candidates dropped before reaching the device.
    pub local_dropped: u64,
    /// Remote candidates refused or rejected by the stack.
    pub remote_failed: u64,
    /// Candidate pairs tried, from the peer connection's ICE statistics.
    pub pairs_tried: u64,
    /// Selected candidate pair types (for example `host/host`), or `none`.
    pub pair_selected: String,
    /// How many times the selected pair changed while the attempt ran: the
    /// first selection from `none` sets the pair without counting, a repeat
    /// changes nothing, and a different pair identity increments this, even
    /// when the two pairs share the same type labels.
    pub pair_changes: u64,
    /// Candidate ids of the last sampled selected pair, baseline for
    /// change detection. Only ids are kept, never addresses.
    pub last_selected: Option<(String, String)>,
    /// When the offer arrived and verified.
    pub offer_at: Option<Instant>,
    /// When the answer was sent to the relay.
    pub answer_at: Option<Instant>,
    /// Whether the answer SDP has been read (sealing the grace window).
    pub answer_sealed: bool,
    /// When the attempt closed.
    pub close_at: Option<Instant>,
    /// Static reason the attempt ended.
    pub close_reason: &'static str,
    /// When `set_remote_description` completed: arrivals before it are early.
    pub remote_desc_at: Option<Instant>,
    /// Whether the peer has closed (or reported a terminal link failure).
    pub closed: bool,
    /// Remote candidates arriving before remote description that were kept.
    pub remote_early_kept: u64,
    /// Remote candidates arriving before remote description that were lost.
    pub remote_early_lost: u64,
    /// Remote candidates arriving after the attempt closed.
    pub remote_after_close: u64,
    /// Local candidates created inside the answer grace window.
    pub local_in_grace: u64,
    /// Local candidates created after the answer grace window.
    pub local_after_grace: u64,
    /// Non-excluded server-reflexive candidates gathered so far.
    pub gathered_srflx: u64,
    /// Non-excluded relay candidates gathered so far.
    pub gathered_relay: u64,
    /// Usable host candidates carried in the sent answer SDP.
    pub answer_host: u64,
    /// Usable server-reflexive candidates carried in the sent answer SDP.
    pub answer_srflx: u64,
    /// Usable relay candidates carried in the sent answer SDP.
    pub answer_relay: u64,
    /// Usable host candidates sent afterwards as trickled `ice` frames.
    pub trickled_host: u64,
    /// Usable server-reflexive candidates sent as trickled `ice` frames.
    pub trickled_srflx: u64,
    /// Usable relay candidates sent afterwards as trickled `ice` frames.
    pub trickled_relay: u64,
    /// Instant the last local candidate was created.
    pub last_local_at: Option<Instant>,
    /// Milliseconds after the answer at which the last local candidate was created.
    pub last_local_ms_after_answer: Option<i64>,
    /// The offer's data-section `a=mid:`, tagging trickled candidates.
    pub ice_mid: String,
    /// The offer's data-section `m=` index, tagging trickled candidates.
    pub ice_mline: u16,
}

impl Default for AttemptStats {
    fn default() -> Self {
        Self {
            local: CandidateCounts::default(),
            remote: CandidateCounts::default(),
            local_sent: 0,
            local_dropped: 0,
            remote_failed: 0,
            pairs_tried: 0,
            pair_selected: "none".to_string(),
            pair_changes: 0,
            last_selected: None,
            offer_at: None,
            answer_at: None,
            answer_sealed: false,
            close_at: None,
            close_reason: "unknown",
            remote_desc_at: None,
            closed: false,
            remote_early_kept: 0,
            remote_early_lost: 0,
            remote_after_close: 0,
            local_in_grace: 0,
            local_after_grace: 0,
            gathered_srflx: 0,
            gathered_relay: 0,
            answer_host: 0,
            answer_srflx: 0,
            answer_relay: 0,
            trickled_host: 0,
            trickled_srflx: 0,
            trickled_relay: 0,
            last_local_at: None,
            last_local_ms_after_answer: None,
            ice_mid: "0".to_string(),
            ice_mline: 0,
        }
    }
}

impl AttemptStats {
    /// Record one gathered candidate that passed the exclusion filter: only
    /// usable server-reflexive and relay candidates unblock the answer.
    pub fn record_gathered_sendable(&mut self, typ: CandidateType) {
        match typ {
            CandidateType::Srflx => self.gathered_srflx += 1,
            CandidateType::Relay => self.gathered_relay += 1,
            _ => {}
        }
    }

    /// Record one local candidate created by the ICE agent at `now`.
    pub fn record_local_created(
        &mut self,
        typ: CandidateType,
        family: AddressFamily,
        now: Instant,
    ) {
        self.local.record(typ, family);
        self.last_local_at = Some(now);
        if self.answer_sealed || self.answer_at.is_some() {
            self.local_after_grace += 1;
            if let Some(answer_at) = self.answer_at {
                self.last_local_ms_after_answer = Some(signed_ms(answer_at, now));
            }
        } else {
            self.local_in_grace += 1;
        }
    }

    /// Record one remote candidate that arrived before the peer existed.
    pub fn merge_early_ice(&mut self, early: EarlyIce) {
        self.remote.merge(&early.counts);
        self.remote_early_lost += early.lost;
    }

    /// Record one remote candidate with its relay arrival time.
    ///
    /// A candidate the relay routed before the host set the remote
    /// description counts as early even when the serve loop only adds it
    /// later, after the flag is already set. Returns the classified
    /// `(type, family)` without retaining the input.
    pub fn record_remote_attempt_at(
        &mut self,
        candidate: &str,
        succeeded: bool,
        arrived_at: Instant,
    ) -> (CandidateType, AddressFamily) {
        let (typ, family) = classify(candidate);
        self.remote.record(typ, family);
        if !succeeded {
            self.remote_failed += 1;
        }
        if self.closed || self.close_at.is_some_and(|close_at| arrived_at >= close_at) {
            self.remote_after_close += 1;
        } else if self
            .remote_desc_at
            .is_none_or(|desc_at| arrived_at < desc_at)
        {
            if succeeded {
                self.remote_early_kept += 1;
            } else {
                self.remote_early_lost += 1;
            }
        }
        (typ, family)
    }

    /// Credit the local candidates the answer SDP carries to the device.
    ///
    /// They travel in the answer, not as separate trickle frames, so the
    /// `LocalCandidate` event path never sees them: without this they would
    /// be missing from `local_sent`. Call only after the signaling send
    /// succeeds, so `local_sent` counts candidates the device can receive.
    pub fn record_answer_sent_candidates(&mut self, sdp: &str) {
        let (host, srflx, relay) = count_sendable_sdp_candidates_by_type(sdp);
        self.local_sent += host + srflx + relay;
        self.answer_host += host;
        self.answer_srflx += srflx;
        self.answer_relay += relay;
    }

    /// Count the answer SDP candidates as dropped when the signaling send
    /// fails: they never reached the device, so they must not inflate
    /// `local_sent`.
    pub fn record_answer_dropped_candidates(&mut self, sdp: &str) {
        self.local_dropped += count_sendable_sdp_candidates(sdp);
    }

    /// Credit one usable trickled candidate after its `ice` frame is sent.
    /// Excluded candidates never reach this path, so every call counts.
    pub fn record_trickled(&mut self, typ: CandidateType) {
        match typ {
            CandidateType::Host => self.trickled_host += 1,
            CandidateType::Srflx => self.trickled_srflx += 1,
            CandidateType::Relay => self.trickled_relay += 1,
            CandidateType::Other => {}
        }
    }

    /// Record the selected ICE pair types and candidate pair count.
    ///
    /// The failed-attempt line keeps the change counter as sampled and takes
    /// this final snapshot as the reported pair.
    pub fn set_ice_summary(&mut self, pairs_tried: u64, selected: Option<(&str, &str)>) {
        self.pairs_tried = pairs_tried;
        self.pair_selected = match selected {
            Some((local, remote)) => format!(
                "{}/{}",
                sanitize_pair_token(local),
                sanitize_pair_token(remote)
            ),
            None => "none".to_string(),
        };
    }

    /// Record one sampled selected pair, counting exact-pair changes.
    ///
    /// Only `Some` samples move the baseline: the first selection from `none`
    /// sets the reported pair without counting, a repeat (same candidate
    /// ids) changes nothing, and a different pair increments `pair_changes`
    /// and updates the reported pair — even when the two pairs share the
    /// same type labels. Only candidate ids and sanitized type tokens are
    /// kept, never addresses.
    pub fn record_selected(&mut self, selected: Option<&SelectedPair>) {
        let Some(pair) = selected else {
            return;
        };
        if self.last_selected.as_ref() == Some(&pair.id) {
            return;
        }
        if self.last_selected.is_some() {
            self.pair_changes += 1;
        }
        self.last_selected = Some(pair.id.clone());
        self.pair_selected = format!("{}/{}", pair.types.0, pair.types.1);
    }

    /// Render the single info-level summary line for a failed attempt.
    ///
    /// Guarantees no IP addresses, ports, ICE ufrags/passwords, or TURN
    /// usernames/credentials appear in the returned string.
    pub fn format_line(&self) -> String {
        let offer_to_answer = format_elapsed(self.offer_at, self.answer_at);
        let answer_to_close = format_elapsed(self.answer_at, self.close_at);
        let last_local_ms = self
            .last_local_ms_after_answer
            .or_else(|| match (self.last_local_at, self.answer_at) {
                (Some(last), Some(ans)) => Some(signed_ms(ans, last)),
                _ => None,
            })
            .map_or_else(|| "none".to_string(), |ms| ms.to_string());
        format!(
            "remote: attempt failed offer_to_answer_ms={offer_to_answer} answer_to_close_ms={answer_to_close} local={} remote={} local_sent={} local_dropped={} remote_failed={} pairs_tried={} pair_changes={} pair_selected={} remote_early_kept={} remote_early_lost={} remote_after_close={} local_in_grace={} local_after_grace={} in_answer=host({}),srflx({}),relay({}) trickled=host({}),srflx({}),relay({}) last_local_ms={} reason=\"{}\"",
            self.local.format_compact(),
            self.remote.format_compact(),
            self.local_sent,
            self.local_dropped,
            self.remote_failed,
            self.pairs_tried,
            self.pair_changes,
            self.pair_selected,
            self.remote_early_kept,
            self.remote_early_lost,
            self.remote_after_close,
            self.local_in_grace,
            self.local_after_grace,
            self.answer_host,
            self.answer_srflx,
            self.answer_relay,
            self.trickled_host,
            self.trickled_srflx,
            self.trickled_relay,
            last_local_ms,
            self.close_reason,
        )
    }
}

/// Parse only the candidate type (`host`, `srflx`, `relay`, `other`) and
/// address family (`v4`, `v6`, `unknown`) from an SDP ICE candidate string.
///
/// The raw string, IP address, port, and extensions are immediately discarded.
pub fn classify(s: &str) -> (CandidateType, AddressFamily) {
    let trimmed = s.trim();
    let body = trimmed.strip_prefix("a=").unwrap_or(trimmed);
    let tokens: Vec<&str> = body.split_whitespace().collect();
    // RFC 5245: foundation component transport priority address port "typ" type ...
    let family = candidate_addr(s).map_or(AddressFamily::Unknown, |ip| match ip {
        IpAddr::V4(_) => AddressFamily::V4,
        IpAddr::V6(_) => AddressFamily::V6,
    });
    let typ = tokens
        .windows(2)
        .find(|pair| pair[0].eq_ignore_ascii_case("typ"))
        .map_or(CandidateType::Other, |pair| {
            match pair[1].to_ascii_lowercase().as_str() {
                "host" => CandidateType::Host,
                "srflx" => CandidateType::Srflx,
                "relay" => CandidateType::Relay,
                _ => CandidateType::Other,
            }
        });
    (typ, family)
}

/// The WSL2 internal virtual-switch address the wildcard socket exposes as
/// a host candidate: no phone can ever reach it, so it is never sent.
pub const WSL_INTERNAL: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(10, 255, 255, 254));

/// Parse only the address literal (token[4]) of an SDP ICE candidate string.
///
/// Returns `None` for mDNS names and anything unparseable; the raw string
/// and every other token are immediately discarded.
fn candidate_addr(s: &str) -> Option<IpAddr> {
    let trimmed = s.trim();
    let body = trimmed.strip_prefix("a=").unwrap_or(trimmed);
    // RFC 5245: foundation component transport priority address port ...
    body.split_whitespace().nth(4)?.parse().ok()
}

/// Whether a locally gathered candidate must never reach the device.
///
/// Loopback (the loopback test socket's whole range), link-local, and the
/// WSL2 internal address are unusable from a phone: they are dropped before
/// the signal channel and excluded from the usable-candidate counts.
/// Anything without a literal address (mDNS, malformed) is kept: it cannot
/// be shown to be unusable.
pub fn candidate_excluded(s: &str) -> bool {
    let Some(ip) = candidate_addr(s) else {
        return false;
    };
    let ip = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        IpAddr::V4(v4) => IpAddr::V4(v4),
    };
    if ip.is_loopback() || ip == WSL_INTERNAL {
        return true;
    }
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_unicast_link_local(),
    }
}

/// Strip excluded ICE candidate lines (`a=candidate:`) from an SDP so they
/// are never sent to the device.
///
/// Excluded addresses (see [`candidate_excluded`]) cannot be reached from a
/// phone, so the lines carrying them are dropped before the answer SDP
/// leaves the host. Everything else — including mDNS and malformed lines,
/// which cannot be shown to be unusable — passes through byte for byte.
pub fn strip_excluded_sdp_candidates(sdp: &str) -> String {
    let mut out = String::with_capacity(sdp.len());
    for line in sdp.lines() {
        let body = line.trim_start();
        let body = body.strip_prefix("a=").unwrap_or(body);
        if body.starts_with("candidate:") && candidate_excluded(body) {
            continue;
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out
}

/// Count the usable ICE candidate lines an SDP carries, broken down by
/// type as `(host, srflx, relay)`.
///
/// Excluded addresses (see [`candidate_excluded`]) are skipped, and
/// unrecognized types (`prflx`, malformed) count nowhere: only what the
/// device receives is counted. Only the counts leave this function: no
/// addresses, ports, or credentials are retained.
pub fn count_sendable_sdp_candidates_by_type(sdp: &str) -> (u64, u64, u64) {
    let mut host = 0u64;
    let mut srflx = 0u64;
    let mut relay = 0u64;
    for line in sdp.lines() {
        let body = line.trim_start();
        let body = body.strip_prefix("a=").unwrap_or(body);
        if !body.starts_with("candidate:") || candidate_excluded(body) {
            continue;
        }
        match classify(body).0 {
            CandidateType::Host => host += 1,
            CandidateType::Srflx => srflx += 1,
            CandidateType::Relay => relay += 1,
            CandidateType::Other => {}
        }
    }
    (host, srflx, relay)
}

/// Count the usable ICE candidate lines an SDP carries (`a=candidate:`).
///
/// Excluded addresses (see [`candidate_excluded`]) are skipped: stripped
/// answer SDPs carry none, so the count matches what the device receives.
/// Only the count leaves this function: no addresses, ports, or
/// credentials are retained.
pub fn count_sendable_sdp_candidates(sdp: &str) -> u64 {
    sdp.lines()
        .filter(|line| {
            let body = line.trim_start();
            let body = body.strip_prefix("a=").unwrap_or(body);
            body.starts_with("candidate:") && !candidate_excluded(body)
        })
        .count() as u64
}

pub(crate) fn sanitize_pair_token(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "host" => "host",
        "srflx" => "srflx",
        "prflx" => "prflx",
        "relay" => "relay",
        _ => "other",
    }
}

fn signed_ms(from: Instant, to: Instant) -> i64 {
    if to >= from {
        i64::try_from(to.duration_since(from).as_millis()).unwrap_or(i64::MAX)
    } else {
        -i64::try_from(from.duration_since(to).as_millis()).unwrap_or(i64::MAX)
    }
}

fn format_elapsed(start: Option<Instant>, end: Option<Instant>) -> String {
    match (start, end) {
        (Some(start), Some(end)) => end.saturating_duration_since(start).as_millis().to_string(),
        _ => "none".to_string(),
    }
}

/// Time bound on reading ICE transport statistics when closing a failed attempt.
const ICE_STATS_TIMEOUT: Duration = Duration::from_secs(2);

/// Final ICE statistics snapshot captured when closing a failed attempt.
#[derive(Debug, Default)]
pub(crate) struct IceSnapshot {
    /// Candidate pairs with connectivity-check activity.
    pub pairs_tried: u64,
    /// Currently selected pair from the ICE transport (carries ids so a final
    /// switch between the last poll and disconnect still increments
    /// `pair_changes`).
    pub transport_selected: Option<SelectedPair>,
    /// Nominated pair types from `get_stats`, used only when the transport
    /// has no selected pair yet.
    pub fallback_selected: Option<(String, String)>,
}

impl IceSnapshot {
    /// Selected pair types to display: the transport pair when present, else
    /// the `get_stats` fallback.
    pub(crate) fn selected_types(&self) -> Option<(&str, &str)> {
        if let Some(pair) = &self.transport_selected {
            Some((pair.types.0.as_str(), pair.types.1.as_str()))
        } else {
            self.fallback_selected
                .as_ref()
                .map(|(l, r)| (l.as_str(), r.as_str()))
        }
    }
}

/// Read candidate pair count and selected pair types from ICE statistics.
///
/// `pairs_tried` counts the `get_stats` candidate-pair entries that show
/// connectivity-check activity (requests, responses, or nomination): a
/// `local x remote` product would also count pairs ICE never probed.
/// The selected pair comes from the ICE transport when it has one —
/// it reports the pair actually in use, while the stats report keeps every
/// past nomination flagged — falling back to the nominated stats entry
/// only when the transport has none yet.
pub(crate) async fn snapshot_ice(pc: &Arc<dyn PeerConnection>) -> IceSnapshot {
    let query = async {
        let report = pc.get_stats(Instant::now(), StatsSelector::None).await;
        let (mut pairs_tried, stats_selected) = summarize_ice_report(&report);
        if let Some(pair) = transport_selected_pair(pc).await {
            if pairs_tried == 0 {
                pairs_tried = 1;
            }
            IceSnapshot {
                pairs_tried,
                transport_selected: Some(pair),
                fallback_selected: None,
            }
        } else {
            IceSnapshot {
                pairs_tried,
                transport_selected: None,
                fallback_selected: stats_selected,
            }
        }
    };
    tokio::time::timeout(ICE_STATS_TIMEOUT, query)
        .await
        .unwrap_or_default()
}

/// Count the tried candidate pairs in a `get_stats` report and read the
/// nominated pair's types through the candidate entries.
///
/// Only the type strings leave this function: addresses, ports, ufrags,
/// passwords, and TURN credentials in the candidate entries are never read.
fn summarize_ice_report(report: &RTCStatsReport) -> (u64, Option<(String, String)>) {
    let mut types = HashMap::new();
    for entry in report.iter() {
        match entry {
            RTCStatsReportEntry::LocalCandidate(candidate)
            | RTCStatsReportEntry::RemoteCandidate(candidate) => {
                // Pair entries reference the bare candidate id; the candidate
                // entries are keyed with a local/remote prefix, so strip it.
                let bare = entry
                    .id()
                    .strip_prefix("RTCLocalIceCandidate_")
                    .or_else(|| entry.id().strip_prefix("RTCRemoteIceCandidate_"))
                    .unwrap_or(entry.id());
                types.insert(
                    bare.to_string(),
                    sanitize_pair_token(&format!("{:?}", candidate.candidate_type)).to_string(),
                );
            }
            _ => {}
        }
    }
    let mut pairs_tried = 0u64;
    let mut selected = None;
    for entry in report.iter() {
        let RTCStatsReportEntry::IceCandidatePair(pair) = entry else {
            continue;
        };
        if pair.nominated || pair.requests_sent > 0 || pair.responses_received > 0 {
            pairs_tried += 1;
        }
        if pair.nominated && selected.is_none() {
            let local = types
                .remove(&pair.local_candidate_id)
                .unwrap_or_else(|| "other".to_string());
            let remote = types
                .remove(&pair.remote_candidate_id)
                .unwrap_or_else(|| "other".to_string());
            selected = Some((local, remote));
        }
    }
    (pairs_tried, selected)
}

/// Selected pair straight from the ICE transport, if it has one.
///
/// The identity is the candidate-id pair, so two distinct pairs with the
/// same types compare unequal; the display types are sanitized labels.
/// Only ids and type labels leave this function: addresses, ports, ufrags,
/// passwords, and TURN credentials in the candidate entries are never read.
pub(crate) async fn transport_selected_pair(pc: &Arc<dyn PeerConnection>) -> Option<SelectedPair> {
    let sctp = pc.sctp().await?;
    sctp.transport()
        .ice_transport()
        .get_selected_candidate_pair()
        .await
        .ok()
        .flatten()
        .map(|pair| SelectedPair {
            id: (pair.local().id.clone(), pair.remote().id.clone()),
            types: (
                sanitize_pair_token(&pair.local().typ.to_string()).to_string(),
                sanitize_pair_token(&pair.remote().typ.to_string()).to_string(),
            ),
        })
}
