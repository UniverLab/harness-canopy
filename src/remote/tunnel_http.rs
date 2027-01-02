//! The loopback HTTP pump: one `http_req` becomes one TCP connection to
//! `127.0.0.1:<port>`, and the response streams back as `http_res` plus
//! `http_body` chunks of at most 12 KiB. The host never connects anywhere
//! else: `port` is a number, never a host, IP or scheme.
//!
//! Header rules live here so unit tests assert them without a socket:
//! toward the server the host sets `Host`, rewrites `Origin`, drops
//! `Cookie`/`Authorization` and passes `Range` through; toward the browser
//! only the allowlisted response headers pass, with a `127.0.0.1:<port>`
//! `Location` rewritten to path-only form. Bodies stream in chunks and are
//! never fully buffered.

use std::collections::HashMap;
use std::time::Instant;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::tunnel::{should_pause, timed_out, BODY_CHUNK_BYTES, CONNECT_TIMEOUT, NO_BYTE_TIMEOUT};
use crate::sessions::ws::OutTx;

/// One response header: its name and value, in arrival order.
pub type HeaderPair = (String, String);

/// A parsed response head: status, headers, and the body start offset.
pub type ResponseHead = (u16, Vec<HeaderPair>, usize);

/// Response headers forwarded toward the browser (lowercase compare).
const ALLOWLIST: &[&str] = &[
    "content-type",
    "content-length",
    "content-range",
    "accept-ranges",
    "cache-control",
    "etag",
    "last-modified",
];

/// Build the upstream request head: the caller's method and path, `Host`
/// pinned to the loopback port, `Origin` rewritten when present, `Cookie`
/// and `Authorization` dropped, `Range` passed through untouched.
pub fn build_upstream_head(
    method: &str,
    path: &str,
    port: u16,
    headers: &HashMap<String, String>,
    body_len: usize,
) -> Vec<u8> {
    let mut out = format!("{method} {path} HTTP/1.1\r\n");
    out.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    let mut seen_length = false;
    let mut seen_connection = false;
    for (name, value) in headers {
        if name
            .bytes()
            .any(|byte| byte <= 0x20 || byte == 0x7f || byte == b':')
            || value.bytes().any(|byte| byte == b'\r' || byte == b'\n')
        {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if lower == "host" || lower == "cookie" || lower == "authorization" {
            continue;
        }
        if lower == "origin" {
            out.push_str(&format!("Origin: http://127.0.0.1:{port}\r\n"));
            continue;
        }
        if lower == "content-length" {
            seen_length = true;
            continue;
        }
        if lower == "connection" {
            seen_connection = true;
            continue;
        }
        out.push_str(&format!("{}: {}\r\n", name.trim(), value.trim()));
    }
    if body_len > 0 && !seen_length {
        out.push_str(&format!("Content-Length: {body_len}\r\n"));
    }
    if !seen_connection {
        out.push_str("Connection: close\r\n");
    }
    out.push_str("\r\n");
    out.into_bytes()
}

/// Keep only the allowlisted response headers; a `Location` that points at
/// this loopback port (or is already path-only) passes as a path, anything
/// pointing elsewhere is dropped.
pub fn filter_response_headers(headers: Vec<HeaderPair>, port: u16) -> Vec<HeaderPair> {
    let loopback_http = format!("http://127.0.0.1:{port}");
    let loopback_host = format!("127.0.0.1:{port}");
    let mut kept = Vec::new();
    for (name, value) in headers {
        let lower = name.to_ascii_lowercase();
        if lower == "location" {
            if let Some(rewritten) = rewrite_location(&value, &loopback_http, &loopback_host) {
                kept.push((name, rewritten));
            }
            continue;
        }
        if ALLOWLIST.contains(&lower.as_str()) {
            kept.push((name, value));
        }
    }
    kept
}

/// Rewrite `http://127.0.0.1:<port>/path...` (or a bare `127.0.0.1:<port>`
/// prefix) to `/path...`; a same-origin relative target passes unchanged;
/// returns `None` when the target points elsewhere.
fn rewrite_location(value: &str, loopback_http: &str, loopback_host: &str) -> Option<String> {
    let trimmed = value.trim();
    if let Some(rest) = trimmed.strip_prefix(loopback_http) {
        if rest.is_empty() {
            return Some("/".to_string());
        }
        if rest.starts_with('/') {
            return Some(rest.to_string());
        }
        if rest.starts_with(['?', '#']) {
            return Some(format!("/{rest}"));
        }
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix(loopback_host) {
        if rest.starts_with('/') {
            return Some(rest.to_string());
        }
    }
    if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        return Some(trimmed.to_string());
    }
    None
}

/// Yield `(offset, len)` chunk ranges covering `total` bytes.
pub fn chunk_ranges(total: usize) -> Vec<(usize, usize)> {
    if total == 0 {
        return vec![(0, 0)];
    }
    let mut ranges = Vec::new();
    let mut offset = 0;
    while offset < total {
        let len = (total - offset).min(BODY_CHUNK_BYTES);
        ranges.push((offset, len));
        offset += len;
    }
    ranges
}

/// Minimal response head parse: status plus raw header pairs. Returns the
/// status, the headers, and the index where the body starts.
pub fn parse_response_head(buf: &[u8]) -> Option<ResponseHead> {
    let end = find_head_end(buf)?;
    let head = std::str::from_utf8(&buf[..end]).ok()?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let _version = parts.next()?;
    let status: u16 = parts.next()?.parse().ok()?;
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line.split_once(':')?;
        headers.push((name.trim().to_string(), value.trim().to_string()));
    }
    Some((status, headers, end))
}

pub(crate) fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

/// Open one loopback connection, send the request, and relay the response
/// onto the channel: one `http_res` with the filtered status/headers, then
/// `http_body` pieces of at most 12 KiB with `last` on the final one.
/// Returns the status and the total body bytes. Framed bodies emit per
/// piece; length-less bodies emit each socket read as it arrives, so the
/// body is never held whole.
pub async fn pump_to_channel(
    out: &OutTx,
    id: &str,
    port: u16,
    method: &str,
    head: &[u8],
    body: &[u8],
) -> Result<(u16, usize), PumpError> {
    use crate::sessions::protocol::{http_body_frame, http_res_frame};

    let mut stream = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio::net::TcpStream::connect(format!("127.0.0.1:{port}")),
    )
    .await
    .map_err(|_| PumpError::Timeout)?
    .map_err(|_| PumpError::Unreachable)?;
    write_all_bounded(&mut stream, head).await?;
    write_all_bounded(&mut stream, body).await?;
    let mut buf = Vec::with_capacity(8 * 1024);
    let mut tmp = [0u8; 8192];
    let mut last_byte = Instant::now();
    loop {
        if timed_out(last_byte, Instant::now()) {
            return Err(PumpError::Timeout);
        }
        let n = read_one(&mut stream, &mut tmp).await?;
        last_byte = Instant::now();
        buf.extend_from_slice(&tmp[..n]);
        if find_head_end(&buf).is_some() {
            break;
        }
        if buf.len() > 64 * 1024 {
            return Err(PumpError::BadResponse);
        }
    }
    let (status, headers, body_start) = parse_response_head(&buf).ok_or(PumpError::BadResponse)?;
    let filtered = filter_response_headers(headers, port);
    let _ = out.send(http_res_frame(id, status, &filtered));
    if method == "HEAD" || status == 204 || status == 304 || (100..200).contains(&status) {
        let _ = out.send(http_body_frame(id, &[], true));
        return Ok((status, 0));
    }
    let total = filtered
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok());
    if let Some(total) = total {
        // Stream even when the length is known: emit full 12 KiB pieces as
        // they arrive so the body is never held whole; `pending` stays under
        // one piece plus one socket read.
        let mut pending: Vec<u8> = buf[body_start..].to_vec();
        if pending.len() > total {
            pending.truncate(total);
        }
        let mut emitted = drain_pieces(out, id, &mut pending);
        while emitted + pending.len() < total {
            if timed_out(last_byte, Instant::now()) {
                return Err(PumpError::Timeout);
            }
            let n = read_one(&mut stream, &mut tmp).await?;
            last_byte = Instant::now();
            pending.extend_from_slice(&tmp[..n]);
            emitted += drain_pieces(out, id, &mut pending);
            wait_for_drain(out).await;
        }
        let needed = total.saturating_sub(emitted);
        pending.truncate(needed);
        let out_len = emitted + pending.len();
        relay_chunks(out, id, &pending);
        Ok((status, out_len))
    } else {
        let mut pending: Vec<u8> = buf[body_start..].to_vec();
        let mut out_len = drain_pieces(out, id, &mut pending);
        loop {
            if timed_out(last_byte, Instant::now()) {
                return Err(PumpError::Timeout);
            }
            match read_one_or_eof(&mut stream, &mut tmp).await? {
                None => break,
                Some(n) => {
                    last_byte = Instant::now();
                    pending.extend_from_slice(&tmp[..n]);
                    wait_for_drain(out).await;
                    out_len += drain_pieces(out, id, &mut pending);
                }
            }
        }
        out_len += pending.len();
        relay_chunks(out, id, &pending);
        Ok((status, out_len))
    }
}

/// Write `bytes` to `stream` within [`NO_BYTE_TIMEOUT`], reporting a stalled
/// loopback write as [`PumpError::Timeout`].
async fn write_all_bounded(
    stream: &mut tokio::net::TcpStream,
    bytes: &[u8],
) -> Result<(), PumpError> {
    if bytes.is_empty() {
        return Ok(());
    }
    tokio::time::timeout(NO_BYTE_TIMEOUT, stream.write_all(bytes))
        .await
        .map_err(|_| PumpError::Timeout)?
        .map_err(|_| PumpError::Unreachable)
}

async fn read_one(stream: &mut tokio::net::TcpStream, tmp: &mut [u8]) -> Result<usize, PumpError> {
    match tokio::time::timeout(NO_BYTE_TIMEOUT, stream.read(tmp)).await {
        Err(_) => Err(PumpError::Timeout),
        Ok(Err(_)) => Err(PumpError::Unreachable),
        Ok(Ok(0)) => Err(PumpError::Unreachable),
        Ok(Ok(n)) => Ok(n),
    }
}

async fn read_one_or_eof(
    stream: &mut tokio::net::TcpStream,
    tmp: &mut [u8],
) -> Result<Option<usize>, PumpError> {
    match tokio::time::timeout(NO_BYTE_TIMEOUT, stream.read(tmp)).await {
        Err(_) => Err(PumpError::Timeout),
        Ok(Err(_)) => Err(PumpError::Unreachable),
        Ok(Ok(0)) => Ok(None),
        Ok(Ok(n)) => Ok(Some(n)),
    }
}

/// Backpressure: `OutTx::pending` counts queued bytes plus the transport
/// backlog, so waiting while it exceeds the cap pauses socket reads above
/// 256 KiB in flight. Byte counts, never frame counts.
async fn wait_for_drain(out: &OutTx) {
    let mut waited = 0u32;
    while should_pause(out.pending(), 0) && waited < 1500 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        waited += 1;
    }
}

/// Move full 12 KiB pieces out of `pending`, sending each as non-final.
fn drain_pieces(out: &OutTx, id: &str, pending: &mut Vec<u8>) -> usize {
    use crate::sessions::protocol::http_body_frame;

    let mut sent = 0usize;
    while pending.len() >= BODY_CHUNK_BYTES {
        let piece: Vec<u8> = pending.drain(..BODY_CHUNK_BYTES).collect();
        sent += piece.len();
        let _ = out.send(http_body_frame(id, &piece, false));
    }
    sent
}

/// Send the remainder in 12 KiB ranges (one empty final when empty), so a
/// 1 MiB body travels in small pieces without ever being held whole.
fn relay_chunks(out: &OutTx, id: &str, body: &[u8]) {
    use crate::sessions::protocol::http_body_frame;

    if body.is_empty() {
        let _ = out.send(http_body_frame(id, &[], true));
        return;
    }
    for (offset, len) in chunk_ranges(body.len()) {
        let last = offset + len == body.len();
        let _ = out.send(http_body_frame(id, &body[offset..offset + len], last));
    }
}

/// Pump failure, reported as an `http_err` code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PumpError {
    Unreachable,
    Timeout,
    BadResponse,
}

impl PumpError {
    pub fn code(self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::Timeout => "timeout",
            Self::BadResponse => "bad_response",
        }
    }
}
