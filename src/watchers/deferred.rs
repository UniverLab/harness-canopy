//! Deferred watch fire: a watch event skipped because a run is in flight is
//! held in memory and launches the graph once that run has ended. The
//! deferred event lives only while the daemon runs; a restart ends the run
//! and rebuilds the watcher, so the event is not carried over.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::daemon::handler_run_exec::find_in_flight_run;
use crate::db::Database;
use crate::domain::activity::{record, GraphEvent, GraphEventKind};
use crate::domain::graphs::Graph;
use crate::graph_engine::GraphEngine;

use super::launch_watch_graph;

/// Interval between checks of a deferred watch event.
pub(super) const DEFERRED_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// Outcome of one check of a deferred watch event.
enum DeferredCheck {
    /// A run is still in flight, or the graph is not fireable yet.
    Wait,
    /// The event is dropped with the reason named in the `Note`.
    Drop {
        reason: &'static str,
        graph: Option<Graph>,
    },
    /// The graph is idle and fireable: launch it now.
    Launch(Graph),
}

/// Spawn a task that re-checks a deferred watch event every `interval` until
/// it either launches the graph once the in-flight run has ended, or drops
/// the event because the graph is gone, disabled or expired. `pending` is the
/// graph's deferred flag: it is cleared when the task ends.
pub(super) fn spawn_deferred_fire(
    db: Arc<Database>,
    graph_engine: Arc<GraphEngine>,
    graph_id: String,
    file_path: String,
    evt_str: String,
    pending: Arc<AtomicBool>,
    interval: Duration,
) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            let finished = deferred_tick(
                &db,
                &graph_engine,
                &graph_id,
                &file_path,
                &evt_str,
                &pending,
            );
            if finished {
                break;
            }
        }
    });
}

/// Run one check and act on it. Returns true when the deferred event ended.
fn deferred_tick(
    db: &Arc<Database>,
    graph_engine: &Arc<GraphEngine>,
    graph_id: &str,
    file_path: &str,
    evt_str: &str,
    pending: &AtomicBool,
) -> bool {
    match check_deferred(db, graph_id) {
        DeferredCheck::Wait => false,
        DeferredCheck::Drop { reason, graph } => {
            pending.store(false, Ordering::SeqCst);
            write_deferred_note(
                db,
                graph_id,
                graph.as_ref(),
                format!(
                    "watch trigger deferred event dropped: {reason} ({evt_str} on {file_path})"
                ),
            );
            true
        }
        DeferredCheck::Launch(graph) => {
            pending.store(false, Ordering::SeqCst);
            write_deferred_note(
                db,
                graph_id,
                Some(&graph),
                format!("watch trigger fired: {evt_str} on {file_path} (deferred)"),
            );
            launch_watch_graph(
                db,
                Arc::clone(graph_engine),
                graph_id.to_string(),
                evt_str,
                file_path,
            );
            true
        }
    }
}

/// Decide what the deferred event does now. A lookup failure or an in-flight
/// run (or a failed in-flight lookup) keeps the event waiting.
fn check_deferred(db: &Database, graph_id: &str) -> DeferredCheck {
    let graph = match db.get_graph(graph_id) {
        Ok(Some(graph)) => graph,
        Ok(None) => {
            return DeferredCheck::Drop {
                reason: "graph no longer exists",
                graph: None,
            }
        }
        Err(e) => {
            tracing::warn!("Deferred watch graph '{}' lookup failed: {}", graph_id, e);
            return DeferredCheck::Wait;
        }
    };
    if !graph.enabled {
        return DeferredCheck::Drop {
            reason: "graph is disabled",
            graph: Some(graph),
        };
    }
    if graph.is_expired() {
        return DeferredCheck::Drop {
            reason: "graph trigger expired",
            graph: Some(graph),
        };
    }
    if !matches!(find_in_flight_run(db, graph_id), Ok(None)) || !graph.is_fireable() {
        return DeferredCheck::Wait;
    }
    DeferredCheck::Launch(graph)
}

/// Write one `note` event for a deferred watch event. Falls back to the graph
/// id as its name when the graph no longer exists.
fn write_deferred_note(db: &Database, graph_id: &str, graph: Option<&Graph>, message: String) {
    let (name, workdir) = graph.map_or((graph_id, ""), |g| (g.name.as_str(), g.workdir.as_str()));
    record(
        db,
        GraphEvent {
            graph_id,
            graph_name: name,
            workdir,
            spec_id: None,
            node_id: None,
            run_id: None,
            kind: GraphEventKind::Note,
            message,
            payload: None,
        },
    );
}
