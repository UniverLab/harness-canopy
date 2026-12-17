//! Owner-only loopback tunnel frames on the remote bridge. Split from
//! `bridge.rs` for the file-size gate: forwards live in memory on this peer
//! only and die with the channel (`abort_tunnel`).
//!
//! Frames: `tunnel_ports` answers `tunnel_list`; `tunnel_open` validates
//! range, liveness and capacity; `tunnel_close` drops a forward; `http_req`
//! pumps one loopback request; `http_cancel` aborts it. Guests get
//! `forbidden`, exactly like the other owner-only frames.

use std::collections::HashMap;
use std::time::Instant;

use tokio::task::JoinHandle;

use super::{send, RemoteBridge};
use crate::remote::tunnel::{
    allow_req, host_forward_close, host_forward_count, host_forward_list, host_note_request,
    host_reap_idle, path_without_query, MAX_BODY_BYTES, MAX_FORWARDS,
};
use crate::remote::tunnel_http::{build_upstream_head, pump_to_channel, PumpError};
use crate::sessions::protocol::{
    error_frame, http_err_frame, tunnel_closed_frame, tunnel_list_frame, ClientFrame, HttpReqArgs,
    ERR_FORBIDDEN,
};
use crate::sessions::ws::OutTx;

/// Pump tasks by request id: the stored port keeps the per-port in-flight
/// count exact, and finished tasks are pruned on the next frame.
pub(crate) type TunnelTasks = HashMap<String, (u16, JoinHandle<()>)>;

impl RemoteBridge {
    /// Ports sorted, each verified loopback at open time: the union of this
    /// session's `tunnel_open` table and the daemon's host-wide CLI table.
    /// Either entry path lists here; nothing else can add a port.
    fn tunnel_entries(&self) -> Vec<(u16, bool)> {
        let mut ports = self.tunnel.ports_sorted();
        for port in host_forward_list() {
            if !ports.contains(&port) {
                ports.push(port);
            }
        }
        ports.sort_unstable();
        ports.iter().map(|port| (*port, true)).collect()
    }

    fn send_tunnel_list(&self, req: &str, out: &OutTx) {
        send(out, tunnel_list_frame(req, &self.tunnel_entries()));
    }

    /// Drop finished pump tasks so the in-flight count covers live ones only.
    fn prune_tunnel_tasks(&mut self) {
        self.tunnel_tasks.retain(|_, (_, task)| !task.is_finished());
    }

    fn in_flight_for(&self, port: u16) -> usize {
        self.tunnel_tasks
            .values()
            .filter(|(task_port, task)| *task_port == port && !task.is_finished())
            .count()
    }

    /// Close forwards idle past the timeout, answering `tunnel_closed`.
    /// Reaps both this session's table and the host-wide CLI table, so an
    /// idle forward closes even on an otherwise-quiet channel: the serve
    /// loop ticks this on its backlog refresh, not only when a tunnel
    /// frame arrives.
    pub(crate) fn reap_idle_tunnel(&mut self, out: &OutTx) {
        let now = Instant::now();
        let mut dropped = self.tunnel.reap_idle(now);
        for port in host_reap_idle(now) {
            if !dropped.contains(&port) {
                dropped.push(port);
            }
        }
        dropped.sort_unstable();
        for port in dropped {
            tracing::info!("tunnel: close port={port} reason=idle");
            send(out, tunnel_closed_frame(port));
        }
    }

    /// Route one tunnel frame from `handle_text`; the match there stays
    /// small while this one names every tunnel frame exactly once.
    pub(super) async fn handle_tunnel_text(&mut self, frame: ClientFrame, out: &OutTx) {
        match frame {
            ClientFrame::TunnelPorts { req } => self.handle_tunnel_ports(&req, out),
            ClientFrame::TunnelOpen { req, port } => {
                self.handle_tunnel_open(&req, port, out).await;
            }
            ClientFrame::TunnelClose { req, port } => self.handle_tunnel_close(&req, port, out),
            ClientFrame::HttpReq(args) => self.handle_http_req(*args, out),
            ClientFrame::HttpCancel { id } => self.handle_http_cancel(&id, out),
            _ => {}
        }
    }

    pub(super) fn handle_tunnel_ports(&mut self, req: &str, out: &OutTx) {
        if !self.owner_allowed(out, req, "tunnel_ports") {
            return;
        }
        self.reap_idle_tunnel(out);
        self.send_tunnel_list(req, out);
    }

    pub(super) async fn handle_tunnel_open(&mut self, req: &str, port: u16, out: &OutTx) {
        if !self.owner_allowed(out, req, "tunnel_open") {
            return;
        }
        if !self.tunnel.contains(port)
            && !host_forward_list().contains(&port)
            && self.tunnel.len() + host_forward_count() >= MAX_FORWARDS
        {
            let _ = out.send(error_frame(
                Some(req),
                "too_many",
                &format!("tunnel_open: port {port} refused (too_many)"),
            ));
            return;
        }
        let listening =
            tokio::task::spawn_blocking(move || crate::remote::tunnel::loopback_listening(port))
                .await
                .unwrap_or(false);
        if let Err(error) = self.tunnel.check_open(port, listening) {
            let _ = out.send(error_frame(
                Some(req),
                error.code(),
                &format!("tunnel_open: port {port} refused ({})", error.code()),
            ));
            return;
        }
        self.tunnel.insert(port, Instant::now());
        tracing::info!("tunnel: open port={port}");
        self.reap_idle_tunnel(out);
        self.send_tunnel_list(req, out);
    }

    pub(super) fn handle_tunnel_close(&mut self, req: &str, port: u16, out: &OutTx) {
        if !self.owner_allowed(out, req, "tunnel_close") {
            return;
        }
        let session_had = self.tunnel.remove(port);
        let host_had = host_forward_close(port);
        if session_had || host_had {
            tracing::info!("tunnel: close port={port} reason=close");
            send(out, tunnel_closed_frame(port));
        }
        self.send_tunnel_list(req, out);
    }

    pub(super) fn handle_http_req(&mut self, args: HttpReqArgs, out: &OutTx) {
        if !self.scope.is_owner() {
            send(out, http_err_frame(&args.id, ERR_FORBIDDEN));
            return;
        }
        self.prune_tunnel_tasks();
        self.reap_idle_tunnel(out);
        if self.tunnel_tasks.contains_key(&args.id) {
            send(out, http_err_frame(&args.id, "busy"));
            return;
        }
        if !args.last {
            self.buffer_tunnel_prefix(args, out);
            return;
        }
        let merged = self.with_pending_body(args);
        if !self.tunnel.contains(merged.port) && host_forward_list().contains(&merged.port) {
            self.tunnel.insert(merged.port, Instant::now());
        }
        let in_flight = self.in_flight_for(merged.port);
        if let Err(error) = allow_req(
            &self.tunnel,
            merged.port,
            &merged.method,
            merged.body.len(),
            in_flight,
        ) {
            send(out, http_err_frame(&merged.id, error.code()));
            return;
        }
        self.tunnel.note_request(merged.port, Instant::now());
        host_note_request(merged.port, Instant::now());
        start_tunnel_pump(self, out, merged);
    }

    /// Buffer one non-final body piece: later pieces only add bytes under
    /// the first frame's routing fields, and the cap covers the running
    /// total, so a body split to dodge one frame's check still ends
    /// `too_large`. A second `last: false` piece appends; it never
    /// replaces what arrived before.
    fn buffer_tunnel_prefix(&mut self, args: HttpReqArgs, out: &OutTx) {
        let buffered = self
            .tunnel_pending
            .get(&args.id)
            .map_or(0, |prefix| prefix.body.len());
        if buffered.saturating_add(args.body.len()) > MAX_BODY_BYTES {
            self.tunnel_pending.remove(&args.id);
            send(out, http_err_frame(&args.id, "too_large"));
            return;
        }
        if let Some(prefix) = self.tunnel_pending.get_mut(&args.id) {
            prefix.body.extend_from_slice(&args.body);
        } else {
            self.tunnel_pending.insert(args.id.clone(), args);
        }
    }

    /// Fold a buffered `last: false` prefix into its final frame, combining
    /// the bodies under the buffered routing fields.
    fn with_pending_body(&mut self, args: HttpReqArgs) -> HttpReqArgs {
        let Some(pending) = self.tunnel_pending.remove(&args.id) else {
            return args;
        };
        let mut body = pending.body;
        body.extend_from_slice(&args.body);
        HttpReqArgs {
            id: args.id,
            port: pending.port,
            method: pending.method,
            path: pending.path,
            headers: pending.headers,
            body,
            last: true,
        }
    }

    pub(super) fn handle_http_cancel(&mut self, id: &str, out: &OutTx) {
        if !self.scope.is_owner() {
            send(out, http_err_frame(id, ERR_FORBIDDEN));
            return;
        }
        self.tunnel_pending.remove(id);
        if let Some((_, task)) = self.tunnel_tasks.remove(id) {
            task.abort();
            send(out, http_err_frame(id, "cancelled"));
        }
    }

    /// End every forward and in-flight request: the channel closed or the
    /// session was revoked. Forwards are memory-only, so dropping them is
    /// the whole teardown.
    pub(super) fn abort_tunnel(&mut self) {
        for (_, (_, task)) in self.tunnel_tasks.drain() {
            task.abort();
        }
        self.tunnel_pending.clear();
        // A CLI forward belongs to the host and outlives this channel.
        let host = host_forward_list();
        for port in self.tunnel.ports_sorted() {
            if !host.contains(&port) {
                tracing::info!("tunnel: close port={port} reason=channel_closed");
            }
        }
        self.tunnel.clear();
    }
}

/// The one journal line of a request. A pump aborted by a cancel or a
/// closed channel writes it on drop.
struct RequestLog {
    line: String,
    started: Instant,
    done: bool,
}

impl RequestLog {
    fn write(&mut self, status: &str, bytes: u64) {
        self.done = true;
        tracing::info!(
            "tunnel: req {} status={status} bytes={bytes} duration_ms={}",
            self.line,
            self.started.elapsed().as_millis()
        );
    }
}

impl Drop for RequestLog {
    fn drop(&mut self) {
        if !self.done {
            self.write("err:aborted", 0);
        }
    }
}

/// Spawn the pump task and track it under the request id. The future owns
/// every value it relays, and journals exactly one line per request: port,
/// method, the path without its query string, status, bytes and duration.
/// Bodies, tokens and query strings never reach the log.
fn start_tunnel_pump(bridge: &mut RemoteBridge, out: &OutTx, args: HttpReqArgs) {
    let HttpReqArgs {
        id,
        port,
        method,
        path,
        headers,
        body,
        ..
    } = args;
    let head = build_upstream_head(&method, &path, port, &headers, body.len());
    let task_out = out.clone();
    let log_path = path_without_query(&path).to_string();
    let task_id = id.clone();
    let mut journal = RequestLog {
        line: format!("port={port} method={method} path={log_path}"),
        started: Instant::now(),
        done: false,
    };
    let task = tokio::spawn(async move {
        match pump_to_channel(&task_out, &id, port, &method, &head, &body).await {
            Ok((status, bytes)) => journal.write(&status.to_string(), bytes as u64),
            Err(error) => {
                report_pump_error(&task_out, &id, error);
                journal.write(&format!("err:{}", error.code()), 0);
            }
        }
    });
    bridge.tunnel_tasks.insert(task_id, (port, task));
}

/// Answer a failed pump with its wire code.
fn report_pump_error(out: &OutTx, id: &str, error: PumpError) {
    send(out, http_err_frame(id, error.code()));
}
