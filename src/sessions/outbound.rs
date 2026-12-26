//! Bounded, coalesced output queues for one connection.
//!
//! A connection's writer drains [`ConnRx`]; producers push control frames
//! (never dropped) or output chunks. Output is coalesced per attached session
//! in a [`SessionCoal`] buffer. Coalescing is leading-edge: the first chunk
//! after the session has been quiet for a whole window is sent at once (a
//! keystroke echo never waits), and whatever follows within the window is
//! buffered and sent together when the window closes, or as soon as it
//! reaches [`COALESCE_MAX`] bytes. The window is [`COALESCE_MS`] on the
//! remote data channel and [`LOCAL_COALESCE_MS`] on the local `/sessions/ws`
//! connection. When a slow consumer lets the queue pass [`MAX_BYTES`], or
//! the queue goes [`STALE_MS`] without draining while output is still
//! arriving, the buffered output is dropped and replaced by one fresh
//! snapshot, so the client always catches up to the current screen.
//!
//! The remote data channel additionally paces output by the transport's own
//! unsent backlog: nothing extra on a clear link, up to ~200 ms between
//! frames when the whole budget is still in flight. Output is held entirely
//! while that backlog tops [`BACKLOG_HOLD`], so a keystroke echo never queues
//! behind data the link has not sent yet.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::futures::Notified;
use tokio::sync::{mpsc, Notify};

/// Per-connection byte budget for queued outbound frames.
pub const MAX_BYTES: usize = 512 * 1024;
/// Shelf-download budget: a `shelf_get` task queues its next `file` part
/// only while fewer than this many bytes are waiting to leave (queued
/// frames plus the transport's own backlog). Terminal output never waits,
/// so it is always sent ahead of pending file parts; 128 KiB sits far
/// below [`MAX_BYTES`], so a download alone never trips the snapshot
/// fallback.
pub const SHELF_BUDGET: usize = 128 * 1024;
/// Remote coalescing window: output following a sent frame is buffered and
/// sent this long after that frame.
pub const COALESCE_MS: u64 = 25;
/// The local connection's (much shorter) coalescing window: loopback has no
/// per-frame cost worth trading latency for, so it only batches bursts.
pub const LOCAL_COALESCE_MS: u64 = 4;
/// Coalescing size: a buffered chunk is sent once it reaches this many bytes.
pub const COALESCE_MAX: usize = 12 * 1024;
/// A buffer that cannot be flushed for this long falls back to a snapshot.
pub const STALE_MS: u64 = 500;
/// A buffer larger than this releases its capacity once it is idle.
pub const SHRINK_AT: usize = 1024 * 1024;
/// Transport backlog above which remote terminal output is held instead of
/// queued: a keystroke echo must not wait behind data the link has not sent
/// yet. The hold releases the moment the backlog drains back to this level.
pub const BACKLOG_HOLD: usize = 16 * 1024;
/// Held output past this many bytes is replaced by one fresh snapshot, so the
/// client catches up to the current screen instead of replaying the backlog.
pub const HELD_MAX: usize = 64 * 1024;
/// Initial gap between two `out` sends on a remote data channel. The live
/// pace follows the transport backlog ([`SessionCoal::remote_pace`]) from the
/// first chunk on; this stays as the pre-first-chunk default.
pub const REMOTE_MIN_INTERVAL: Duration = Duration::from_millis(50);

const COALESCE: Duration = Duration::from_millis(COALESCE_MS);
const LOCAL_COALESCE: Duration = Duration::from_millis(LOCAL_COALESCE_MS);
const STALE: Duration = Duration::from_millis(STALE_MS);

/// Upper bound on the wire size of `raw` buffered bytes: base64 expansion
/// plus per-frame JSON envelope, with room for the remote splitter's frames.
fn wire_bytes(raw: usize) -> usize {
    raw.div_ceil(3).saturating_mul(4).saturating_add(4096)
}

/// Sleep until `deadline`, or forever when there is nothing buffered.
pub async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

/// Sender half of one connection's outbound queue.
#[derive(Clone)]
pub struct ConnTx {
    tx: mpsc::UnboundedSender<String>,
    pending: Arc<AtomicUsize>,
    transport: Arc<AtomicUsize>,
    /// When the writer last drained a frame, or when the queue last filled
    /// from empty: the anchor for "how far behind is this consumer".
    progress: Arc<Mutex<Instant>>,
    /// Wakes [`Self::wait_for_budget`] when the backlog drains.
    drain: Arc<Notify>,
}

/// Receiver half: what the connection's writer drains.
pub struct ConnRx {
    rx: mpsc::UnboundedReceiver<String>,
    pending: Arc<AtomicUsize>,
    progress: Arc<Mutex<Instant>>,
    /// Wakes the sender's budget waiters after every drain.
    drain: Arc<Notify>,
}

/// Create one connection's queue; the budget is shared by both halves.
pub fn channel() -> (ConnTx, ConnRx) {
    let (tx, rx) = mpsc::unbounded_channel();
    let pending = Arc::new(AtomicUsize::new(0));
    let transport = Arc::new(AtomicUsize::new(0));
    let progress = Arc::new(Mutex::new(Instant::now()));
    let drain = Arc::new(Notify::new());
    (
        ConnTx {
            tx,
            pending: Arc::clone(&pending),
            transport,
            progress: Arc::clone(&progress),
            drain: Arc::clone(&drain),
        },
        ConnRx {
            rx,
            pending,
            progress,
            drain,
        },
    )
}

impl ConnTx {
    /// Queue a control frame. Control frames are never dropped, even while a
    /// slow consumer saturates the output budget. Returns `false` once the
    /// connection is gone.
    pub fn push_control(&self, frame: String) -> bool {
        let bytes = frame.len();
        // Count the frame before it becomes visible to the receiver: the
        // writer may drain and subtract it the moment `send` publishes it,
        // and subtracting an uncounted frame would wrap `pending`.
        let was_empty = self.pending.fetch_add(bytes, Ordering::Relaxed) == 0;
        if was_empty {
            self.mark_progress();
        }
        if self.tx.send(frame).is_err() {
            self.pending.fetch_sub(bytes, Ordering::Relaxed);
            return false;
        }
        true
    }

    /// Alias for [`Self::push_control`] kept for the control-producing
    /// modules, which all push `hello`, `list`, `ok`, `error`, `shelf` and
    /// `metrics` frames.
    pub fn send(&self, frame: String) -> Result<(), ()> {
        if self.push_control(frame) {
            Ok(())
        } else {
            Err(())
        }
    }

    /// Whether the connection's writer has gone away.
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    /// Bytes queued for this connection: frames not yet drained by the writer
    /// plus whatever the transport still buffers.
    pub fn pending(&self) -> usize {
        self.pending
            .load(Ordering::Relaxed)
            .saturating_add(self.transport.load(Ordering::Relaxed))
    }

    /// How long the queued output has waited without the writer draining
    /// anything; `None` when the queue is empty.
    pub fn behind(&self) -> Option<Duration> {
        if self.pending.load(Ordering::Relaxed) == 0 {
            return None;
        }
        self.progress.lock().ok().map(|at| at.elapsed())
    }

    fn mark_progress(&self) {
        if let Ok(mut at) = self.progress.lock() {
            *at = Instant::now();
        }
    }

    /// The transport's own unsent backlog in bytes, as last reported by
    /// [`Self::set_transport_backlog`] (0 until the first report).
    pub fn transport_backlog(&self) -> usize {
        self.transport.load(Ordering::Relaxed)
    }

    /// Fires whenever the backlog drains: a drained frame or a falling gauge.
    /// A sender holding output past [`BACKLOG_HOLD`] waits here, so it wakes
    /// the moment the link drains instead of on the periodic refresh.
    ///
    /// Callers must pin and `.enable()` the returned future before checking
    /// [`Self::pending`] or [`Self::transport_backlog`], because drains
    /// broadcast via [`Notify::notify_waiters`] so concurrent waiters (a
    /// shelf download and one or more forwarders) never steal each other's
    /// wakeup.
    pub fn drain_notified(&self) -> Notified<'_> {
        self.drain.notified()
    }

    /// Record the transport's own backlog (`buffered_amount()`), so the byte
    /// budget covers the SCTP queue the writer has already handed off.
    /// A falling gauge wakes every [`Self::wait_for_budget`] and
    /// [`Self::drain_notified`] waiter: that refresh is what unparks a
    /// download or a held forwarder when the receiver itself never drains.
    pub fn set_transport_backlog(&self, bytes: usize) {
        if self.transport.swap(bytes, Ordering::Relaxed) > bytes {
            self.drain.notify_waiters();
        }
    }

    /// Wait until fewer than `cap` bytes are waiting to leave, or the
    /// connection is gone. A stalled consumer parks the waiter instead of
    /// queueing a whole transfer ahead of terminal output; every drain and
    /// every falling backlog wakes all waiters, so a fast link runs at full
    /// speed and concurrent forwarders never steal the wakeup.
    pub async fn wait_for_budget(&self, cap: usize) {
        loop {
            let notified = self.drain.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.pending() < cap || self.is_closed() {
                return;
            }
            tokio::select! {
                () = &mut notified => {}
                () = self.tx.closed() => return,
            }
        }
    }
}

impl ConnRx {
    /// Next frame, decrementing the queued-byte budget as it leaves. The
    /// drain wakes every [`ConnTx::wait_for_budget`] and
    /// [`ConnTx::drain_notified`] waiter, so a parked download or held
    /// forwarder resumes the moment the backlog falls.
    pub async fn recv(&mut self) -> Option<String> {
        let frame = self.rx.recv().await?;
        if let Ok(mut at) = self.progress.lock() {
            *at = Instant::now();
        }
        self.pending.fetch_sub(frame.len(), Ordering::Relaxed);
        self.drain.notify_waiters();
        Some(frame)
    }

    /// Non-blocking [`Self::recv`] for tests.
    #[cfg(test)]
    pub fn try_recv(&mut self) -> Result<String, mpsc::error::TryRecvError> {
        let frame = self.rx.try_recv()?;
        if let Ok(mut at) = self.progress.lock() {
            *at = Instant::now();
        }
        self.pending.fetch_sub(frame.len(), Ordering::Relaxed);
        self.drain.notify_waiters();
        Ok(frame)
    }
}

/// What buffering one output chunk produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOut {
    /// The chunk is buffered and will be sent by the coalescer.
    Buffered,
    /// The consumer is too far behind: drop the buffer and send a snapshot.
    NeedSnapshot,
    /// A snapshot is already in flight and the consumer has not caught up:
    /// drop the chunk, the snapshot already covers it.
    Dropped,
}

/// Per-session, per-connection output coalescer.
pub struct SessionCoal {
    buf: Vec<u8>,
    hi_seq: u64,
    held: Vec<u8>,
    held_seq: u64,
    deadline: Option<Instant>,
    last_send: Option<Instant>,
    window: Duration,
    min_interval: Option<Duration>,
    awaiting_drain: bool,
    /// Output was dropped while a snapshot drained: the next chunk must ask
    /// for a fresh snapshot before any live output, or the hole stays lost.
    /// Set on [`PushOut::Dropped`], cleared when that snapshot is requested.
    dirty: bool,
    /// Wire bytes of an attach snapshot still owed a pass through the byte
    /// budget: output queued behind it is not charged against [`MAX_BYTES`]
    /// until the queue drains below it.
    snapshot_allowance: usize,
}

impl SessionCoal {
    /// A coalescer for one session attached over the local `/sessions/ws`
    /// connection: a [`LOCAL_COALESCE_MS`] window and no rate cap.
    pub fn local() -> Self {
        Self::with_window(LOCAL_COALESCE, None)
    }

    /// A coalescer for one session attached over a remote data channel: a
    /// [`COALESCE_MS`] window and the [`REMOTE_MIN_INTERVAL`] rate cap.
    pub fn remote() -> Self {
        Self::with_window(COALESCE, Some(REMOTE_MIN_INTERVAL))
    }

    /// A coalescer with an explicit window and optional minimum gap between
    /// two sends.
    pub fn with_window(window: Duration, min_interval: Option<Duration>) -> Self {
        Self {
            buf: Vec::new(),
            hi_seq: 0,
            held: Vec::new(),
            held_seq: 0,
            deadline: None,
            last_send: None,
            window,
            min_interval,
            awaiting_drain: false,
            dirty: false,
            snapshot_allowance: 0,
        }
    }

    /// Credit the wire bytes of a snapshot the connection just queued: while
    /// those bytes are still pending they do not count against [`MAX_BYTES`],
    /// so output produced during the snapshot's trip queues behind it instead
    /// of asking for a second snapshot. The credit shrinks with the queue on
    /// every [`Self::push_out`].
    pub fn allow_snapshot(&mut self, wire_bytes: usize) {
        self.snapshot_allowance += wire_bytes;
    }

    /// Minimum gap before the next remote send for this transport backlog:
    /// nothing on a clear link, growing to ~200 ms when the whole byte
    /// budget is still unsent. Replaces the old fixed 50 ms cap, which held
    /// back a fast link for no reason.
    pub(crate) fn remote_pace(backlog: usize) -> Duration {
        if backlog <= BACKLOG_HOLD {
            return Duration::ZERO;
        }
        let over = backlog.saturating_sub(BACKLOG_HOLD) as u64;
        let span = MAX_BYTES.saturating_sub(BACKLOG_HOLD).max(1) as u64;
        Duration::from_millis(200 * over / span)
    }

    /// Refresh the remote pace from the transport backlog, releasing held
    /// output into the send buffer once the backlog drains to
    /// [`BACKLOG_HOLD`]. A no-op for the local connection, which has no
    /// backlog gate. The forwarder calls this on every drain wake so held
    /// output leaves the moment the link drains.
    pub(crate) fn note_backlog(&mut self, backlog: usize) {
        if self.min_interval.is_none() {
            return;
        }
        self.min_interval = Some(Self::remote_pace(backlog));
        if backlog <= BACKLOG_HOLD {
            self.release_held();
        }
    }

    /// Buffer one output chunk (or report that a snapshot is needed).
    ///
    /// A remote connection whose transport backlog tops [`BACKLOG_HOLD`]
    /// holds the chunk off-queue instead, after the snapshot-drain and stale
    /// checks below: output arriving while a snapshot drains is still
    /// dropped, never held past what the client already missed.
    pub fn push_out(&mut self, tx: &ConnTx, seq: u64, chunk: &[u8]) -> PushOut {
        let now = Instant::now();
        self.snapshot_allowance = self.snapshot_allowance.min(tx.pending());
        if self.awaiting_drain {
            if tx.pending() > MAX_BYTES / 2 {
                self.dirty = true;
                return PushOut::Dropped;
            }
            self.awaiting_drain = false;
            if self.dirty {
                self.dirty = false;
                self.reset();
                return PushOut::NeedSnapshot;
            }
        }
        if self.snapshot_allowance == 0 && tx.behind().is_some_and(|behind| behind > STALE) {
            self.reset();
            return PushOut::NeedSnapshot;
        }
        if self.min_interval.is_some() {
            let backlog = tx.transport_backlog();
            self.note_backlog(backlog);
            if backlog > BACKLOG_HOLD {
                return self.push_held(seq, chunk);
            }
        }
        self.append(now, seq, chunk);
        if tx
            .pending()
            .saturating_sub(self.snapshot_allowance)
            .saturating_add(wire_bytes(self.buf.len()))
            > MAX_BYTES
        {
            self.reset();
            return PushOut::NeedSnapshot;
        }
        if self.buf.len() >= COALESCE_MAX {
            self.deadline = Some(now);
        }
        PushOut::Buffered
    }

    fn append(&mut self, now: Instant, seq: u64, chunk: &[u8]) {
        if self.buf.is_empty() {
            // Leading edge: quiet for a whole window since the last send (or
            // never sent) means due now; otherwise the window that send
            // opened closes the batch.
            let due = self
                .last_send
                .map_or(now, |last| (last + self.window).max(now));
            self.deadline = Some(due);
        }
        self.buf.extend_from_slice(chunk);
        self.hi_seq = seq;
    }

    /// Hold one chunk while the transport backlog tops [`BACKLOG_HOLD`]: it
    /// waits off-queue instead of queueing behind data the link has not sent
    /// yet. Past [`HELD_MAX`] the hold is replaced by a snapshot, like any
    /// other over-budget buffer, so a drop is always followed by a snapshot.
    fn push_held(&mut self, seq: u64, chunk: &[u8]) -> PushOut {
        self.held.extend_from_slice(chunk);
        self.held_seq = seq;
        if self.held.len() > HELD_MAX {
            self.reset();
            return PushOut::NeedSnapshot;
        }
        PushOut::Buffered
    }

    /// Move held output back into the send buffer now that the transport has
    /// drained. The hold already batched the burst, so a released batch
    /// leaves at once instead of opening a new window.
    fn release_held(&mut self) {
        if self.held.is_empty() {
            return;
        }
        if self.buf.is_empty() {
            self.deadline = Some(Instant::now());
        }
        let held = std::mem::take(&mut self.held);
        self.buf.extend_from_slice(&held);
        self.hi_seq = self.held_seq;
        if self.buf.len() >= COALESCE_MAX {
            self.deadline = Some(Instant::now());
        }
    }

    /// When the forwarder should wake to flush, if it holds buffered output.
    /// Nothing is due while output is held: the drain wake releases it.
    pub fn next_deadline(&self) -> Option<Instant> {
        if !self.held.is_empty() || self.buf.is_empty() {
            return None;
        }
        let mut at = self.deadline?;
        if let (Some(min), Some(last)) = (self.min_interval, self.last_send) {
            let rate_at = last + min;
            if rate_at > at {
                at = rate_at;
            }
        }
        Some(at)
    }

    /// Take the buffered bytes when a flush is due and the pace allows it.
    /// The buffer keeps its capacity for reuse, releasing it only when it is
    /// idle and above [`SHRINK_AT`]. Held output never flushes from here: it
    /// rejoins the buffer on the drain wake first.
    pub fn take_flush(&mut self) -> Option<(u64, Vec<u8>)> {
        if !self.held.is_empty() || self.buf.is_empty() || !self.flush_ready() {
            return None;
        }
        let seq = self.hi_seq;
        let data = self.buf.clone();
        self.buf.clear();
        self.deadline = None;
        self.last_send = Some(Instant::now());
        if self.buf.capacity() > SHRINK_AT {
            self.buf = Vec::new();
        }
        Some((seq, data))
    }

    fn flush_ready(&self) -> bool {
        let now = Instant::now();
        if self.deadline.is_some_and(|deadline| now < deadline) {
            return false;
        }
        if let (Some(min), Some(last)) = (self.min_interval, self.last_send) {
            if now.duration_since(last) < min {
                return false;
            }
        }
        true
    }

    /// Record that a fresh snapshot was just queued: drop pending output and
    /// stay quiet until the consumer has drained the snapshot.
    pub fn mark_snapshot_sent(&mut self) {
        self.reset();
        self.awaiting_drain = true;
        self.last_send = Some(Instant::now());
    }

    fn reset(&mut self) {
        self.buf.clear();
        self.held.clear();
        self.deadline = None;
        if self.buf.capacity() > SHRINK_AT {
            self.buf = Vec::new();
        }
    }
}
