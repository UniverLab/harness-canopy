//! Per-graph run generations: which runs are still allowed to start nodes.
//!
//! The engine keeps one in-memory generation number per graph, starting at 0
//! when the daemon starts. An accepted start, `continue`, reset, or
//! interrupting pause increments it; every run remembers the number it started
//! under and is stale once the graph's number moves past it. A stale run starts
//! no node, member or retry. The same lock covers the check and the node-run
//! insert, so a request that lands between them cannot let a stale run start.
//!
//! The same table holds the *waits*: a crashed attempt parked in its infra
//! retry backoff registers a cancellation token. An accepted request settles
//! every waiting run of its graph at once, so the wait ends without waiting
//! for the backoff to finish.
use super::{GraphEngine, SpecStepCtx};
use crate::db::Database;
use crate::domain::graphs::{GraphRunStatus, GraphStatus};
use anyhow::Result;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// How long a new dispatch waits for a stale dispatch to release the graph's
/// claim before it is refused as a duplicate, as today.
const CLAIM_WAIT: Duration = Duration::from_secs(5);
const CLAIM_POLL: Duration = Duration::from_millis(50);

#[derive(Default)]
struct GenerationState {
    generation: HashMap<String, u64>,
    waits: HashMap<String, Vec<(String, CancellationToken)>>,
    /// Graph -> generation of the dispatch holding its run claim.
    holders: HashMap<String, u64>,
}

/// Shared, per-engine table of run generations and retry waits.
#[derive(Default)]
pub(crate) struct RunGenerations {
    state: Mutex<GenerationState>,
}

impl RunGenerations {
    fn lock(&self) -> MutexGuard<'_, GenerationState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// The graph's current generation (0 until its first accepted request).
    pub(crate) fn current(&self, graph_id: &str) -> u64 {
        self.lock().generation.get(graph_id).copied().unwrap_or(0)
    }

    /// Whether a run started under `generation` has been replaced.
    pub(crate) fn is_stale(&self, graph_id: &str, generation: u64) -> bool {
        self.current(graph_id) > generation
    }

    /// Record an accepted start, `continue`, reset or interrupting pause:
    /// bump the graph's generation and settle its waiting runs at once.
    pub(crate) fn accept(&self, db: &Database, graph_id: &str, reason: &str) -> u64 {
        let next = {
            let mut state = self.lock();
            let slot = state.generation.entry(graph_id.to_string()).or_insert(0);
            *slot += 1;
            *slot
        };
        self.settle_waits(db, graph_id, reason);
        next
    }

    /// Register a retry wait for `run_id` under `generation`. `None` when the
    /// run is already stale, so the caller must not wait or retry.
    pub(crate) fn register_wait_if_current(
        &self,
        graph_id: &str,
        generation: u64,
        run_id: &str,
    ) -> Option<CancellationToken> {
        let mut state = self.lock();
        if state.generation.get(graph_id).copied().unwrap_or(0) != generation {
            return None;
        }
        let token = CancellationToken::new();
        state
            .waits
            .entry(graph_id.to_string())
            .or_default()
            .push((run_id.to_string(), token.clone()));
        Some(token)
    }

    /// Drop the wait registered for `run_id` once its backoff has ended.
    pub(crate) fn finish_wait(&self, graph_id: &str, run_id: &str) {
        let mut state = self.lock();
        if let Some(waits) = state.waits.get_mut(graph_id) {
            waits.retain(|(id, _)| id != run_id);
            if waits.is_empty() {
                state.waits.remove(graph_id);
            }
        }
    }

    /// Settle every waiting run of `graph_id` as `interrupted` and cancel its
    /// wait. The waits are taken out under the lock; the database writes and
    /// cancellations run after it is released.
    pub(crate) fn settle_waits(&self, db: &Database, graph_id: &str, reason: &str) {
        let waits = self.lock().waits.remove(graph_id).unwrap_or_default();
        for (run_id, token) in waits {
            let output = serde_json::json!({ "interrupted": true, "reason": reason });
            let _ = db.update_graph_run_result(
                &run_id,
                GraphRunStatus::Interrupted,
                Some(&output),
                Some(chrono::Utc::now()),
            );
            token.cancel();
        }
    }

    /// Run `insert` only while `generation` is still current, holding the
    /// graph's lock across the check and the insert. `Ok(None)` when stale.
    pub(crate) fn insert_if_current<T>(
        &self,
        graph_id: &str,
        generation: u64,
        insert: impl FnOnce() -> Result<T>,
    ) -> Result<Option<T>> {
        let state = self.lock();
        if state.generation.get(graph_id).copied().unwrap_or(0) != generation {
            return Ok(None);
        }
        let value = insert()?;
        drop(state);
        Ok(Some(value))
    }
}

/// The run claim of one dispatch. Dropping it (any exit path) releases the
/// graph for the next dispatch. A claim left behind by a replaced dispatch
/// also moves the graph off `running`, so the replacement can claim it.
pub(crate) struct DispatchClaim<'a> {
    runs: &'a RunGenerations,
    db: &'a Database,
    graph_id: String,
    pub(crate) generation: u64,
}

impl Drop for DispatchClaim<'_> {
    fn drop(&mut self) {
        self.runs.release(self.db, &self.graph_id, self.generation);
    }
}

impl RunGenerations {
    /// Claim the graph's row and record `generation` as its holder in one
    /// step. The table's lock covers both, so a replaced dispatch releasing its
    /// own claim never sees the new `running` status under the old holder.
    fn claim(
        &self,
        db: &Database,
        graph_id: &str,
        claimed_at: chrono::DateTime<chrono::Utc>,
        generation: u64,
    ) -> Result<bool> {
        let mut state = self.lock();
        let claimed = db.claim_graph_for_run(graph_id, claimed_at)?;
        if claimed {
            state.holders.insert(graph_id.to_string(), generation);
        }
        Ok(claimed)
    }

    /// Release the claim the dispatch at `generation` holds. Nothing happens
    /// when a newer dispatch already holds the graph. A replaced dispatch also
    /// moves the graph off `running`, so its replacement can claim it.
    fn release(&self, db: &Database, graph_id: &str, generation: u64) {
        let mut state = self.lock();
        if state.holders.get(graph_id) != Some(&generation) {
            return;
        }
        if state.generation.get(graph_id).copied().unwrap_or(0) > generation {
            let running = matches!(
                db.get_graph(graph_id),
                Ok(Some(g)) if g.status == GraphStatus::Running
            );
            if running {
                let _ = db.update_graph_status(graph_id, GraphStatus::Paused, None, None);
            }
        }
        state.holders.remove(graph_id);
    }

    /// Whether the claim holder of `graph_id` was started under an older
    /// generation than the graph's current one (it has been replaced).
    fn holder_is_stale(&self, graph_id: &str) -> bool {
        let state = self.lock();
        match state.holders.get(graph_id) {
            Some(held) => state.generation.get(graph_id).copied().unwrap_or(0) > *held,
            None => false,
        }
    }
}

impl GraphEngine {
    /// Claim `graph_id` for a new dispatch. A replaced dispatch that is still
    /// winding down holds the claim only briefly, so wait for it to release
    /// rather than dropping the request. `None` when the graph is held by a
    /// live run, as today, or when `pinned` names a generation already
    /// replaced (the dispatch then starts nothing).
    pub(crate) async fn claim_for_dispatch(
        &self,
        graph_id: &str,
        claimed_at: chrono::DateTime<chrono::Utc>,
        pinned: Option<u64>,
    ) -> Result<Option<DispatchClaim<'_>>> {
        let deadline = Instant::now() + CLAIM_WAIT;
        loop {
            let current = self.runs.current(graph_id);
            let generation = pinned.unwrap_or(current);
            if generation < current {
                return Ok(None);
            }
            if self
                .runs
                .claim(&self.db, graph_id, claimed_at, generation)?
            {
                return Ok(Some(DispatchClaim {
                    runs: &self.runs,
                    db: &self.db,
                    graph_id: graph_id.to_string(),
                    generation,
                }));
            }
            if !self.runs.holder_is_stale(graph_id) || Instant::now() >= deadline {
                return Ok(None);
            }
            tokio::time::sleep(CLAIM_POLL).await;
        }
    }

    /// Whether the dispatch this step belongs to has been replaced: its
    /// generation is behind the graph's current one.
    pub(crate) fn is_run_stale(&self, ctx: &SpecStepCtx<'_>) -> bool {
        self.runs.is_stale(&ctx.lp.id, ctx.run_activity.generation)
    }

    /// Accept an operator start, `continue`, reset or interrupting pause:
    /// bump the graph's generation and settle its waiting runs.
    pub(crate) fn accept_run_request(&self, graph_id: &str, reason: &str) -> u64 {
        self.runs.accept(&self.db, graph_id, reason)
    }

    /// The graph's current run generation, read before an approval decision
    /// settles so the resumed dispatch can be pinned to it.
    pub(crate) fn run_generation(&self, graph_id: &str) -> u64 {
        self.runs.current(graph_id)
    }
}
