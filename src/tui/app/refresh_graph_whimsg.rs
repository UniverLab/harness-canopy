//! Graph-event detection for the header, kept in its own file so `refresh.rs`
//! stays under the 800-code-line cap.

use super::*;
use crate::tui::whimsg::events::GraphSnapshot;

impl App {
    /// Turn the previous per-graph snapshot into header events by diffing it
    /// against the graph state this refresh just read. The first call only
    /// primes the snapshot (so a graph already running isn't re-announced).
    pub(crate) fn notify_whimsg_for_graphs(&mut self) {
        use crate::tui::whimsg::events::diff_graphs;

        let worker_mode = self.snapshot_worker.is_some();
        let curr: HashMap<String, GraphSnapshot> = self
            .graphs
            .iter()
            .map(|lp| {
                let blocked = self
                    .graph_sidebar_meta
                    .get(&lp.id)
                    .is_some_and(|meta| meta.blocked);
                // Worker mode reads the header inputs the snapshot built
                // off-thread (same per-status conditions as the sync path);
                // without a worker the queries run inline as before.
                let cached = worker_mode
                    .then(|| self.graph_whim_cache.get(&lp.id))
                    .flatten();
                let node = if blocked || lp.status == GraphStatus::Failed {
                    match cached {
                        Some(info) => info.node.clone(),
                        None if worker_mode => None,
                        None => self.whimsg_graph_node(&lp.id),
                    }
                } else {
                    None
                };
                let (done_specs, failed_specs) = match cached {
                    Some(info) => (info.done_specs.clone(), info.failed_specs.clone()),
                    None if worker_mode => (Vec::new(), Vec::new()),
                    None => (
                        graph_live_state::completed_spec_labels(&self.db, lp),
                        graph_live_state::failed_spec_labels(&self.db, lp),
                    ),
                };
                (
                    lp.id.clone(),
                    GraphSnapshot {
                        name: lp.name.clone(),
                        status: lp.status,
                        blocked,
                        node,
                        done_specs,
                        failed_specs,
                    },
                )
            })
            .collect();

        let events = self
            .whimsg_graphs
            .as_ref()
            .map(|prev| diff_graphs(prev, &curr))
            .unwrap_or_default();
        for ev in events {
            use crate::tui::whimsg::events::EventKind;
            let summary = match ev.kind {
                EventKind::SpecCompleted => ev
                    .detail
                    .as_deref()
                    .map(|spec| format!("spec completed: {spec}")),
                EventKind::GraphBlocked => Some(format!("graph blocked: {}", ev.subject)),
                // Graph completion/failure rows use the graph's recorded
                // completed_at below; recording both would duplicate them.
                EventKind::GraphCompleted | EventKind::GraphFailed => None,
                _ => None,
            };
            if let Some(summary) = summary {
                self.record_recent_activity(summary);
            }
            self.whimsg.notify_event(ev);
        }
        // Failed specs have no header event of their own, but the Activity
        // panel's recent feed names them: record each newly failed spec once.
        let newly_failed = self
            .whimsg_graphs
            .as_ref()
            .map(|prev| newly_failed_specs(prev, &curr))
            .unwrap_or_default();
        for summary in newly_failed {
            self.record_recent_activity(summary);
        }
        self.note_spec_review_sends();
        self.whimsg_graphs = Some(curr);
    }

    /// Record each newly enqueued spec-review drain send once: the daemon
    /// enqueues one `spec_review`-provenance scheduled prompt per finished
    /// review batch, and delivery deletes it, so first sight is the event.
    /// With a snapshot worker attached the rows arrive with the snapshot
    /// (see `note_spec_review_sends_from_snapshot`); this sync query runs
    /// only without one.
    fn note_spec_review_sends(&mut self) {
        if self.snapshot_worker.is_some() {
            return;
        }
        let pending: Vec<(String, String)> = match self.db.list_all_pending_scheduled_prompts() {
            Ok(prompts) => prompts
                .into_iter()
                .filter(|prompt| {
                    prompt
                        .provenance
                        .as_ref()
                        .is_some_and(|provenance| provenance.kind == "spec_review")
                })
                .map(|prompt| {
                    let first_line = prompt
                        .prompt
                        .lines()
                        .next()
                        .unwrap_or("spec review finished")
                        .trim()
                        .to_string();
                    (prompt.id, first_line)
                })
                .collect(),
            Err(error) => {
                tracing::warn!("Failed to read pending spec-review notifications: {error}");
                return;
            }
        };
        let mut fresh = Vec::new();
        for (id, first_line) in &pending {
            if !self.seen_spec_review_prompt_ids.contains(id) {
                fresh.push(first_line.clone());
            }
        }
        for summary in fresh {
            self.record_recent_activity(summary);
        }
        self.seen_spec_review_prompt_ids = pending.into_iter().map(|(id, _)| id).collect();
    }

    /// Snapshot-mode spec-review feed: the same exactly-once recording as
    /// `note_spec_review_sends`, over rows the worker built. Called from
    /// `apply_snapshot` — no database call on the calling thread.
    pub(crate) fn note_spec_review_sends_from_snapshot(&mut self, pending: &[(String, String)]) {
        let mut fresh = Vec::new();
        for (id, first_line) in pending {
            if !self.seen_spec_review_prompt_ids.contains(id) {
                fresh.push(first_line.clone());
            }
        }
        for summary in fresh {
            self.record_recent_activity(summary);
        }
        self.seen_spec_review_prompt_ids = pending.iter().map(|(id, _)| id.clone()).collect();
    }

    /// The node a graph last ran, for a blocked/failed `{node}` template.
    fn whimsg_graph_node(&self, graph_id: &str) -> Option<String> {
        self.db
            .last_graph_run_summary(graph_id)
            .ok()
            .flatten()
            .map(|summary| summary.node_id)
    }
}

/// Failed-spec labels that appeared since the previous snapshot, oldest
/// graph id first. Flat iterators keep the nesting lint quiet.
fn newly_failed_specs(
    prev: &HashMap<String, GraphSnapshot>,
    curr: &HashMap<String, GraphSnapshot>,
) -> Vec<String> {
    let mut ids: Vec<&String> = curr.keys().filter(|id| prev.contains_key(*id)).collect();
    ids.sort();
    ids.into_iter()
        .filter_map(|id| Some((&prev.get(id)?.failed_specs, &curr.get(id)?.failed_specs)))
        .flat_map(|(before, after)| {
            after
                .iter()
                .filter(|spec| !before.contains(spec))
                .map(|spec| format!("spec failed: {spec}"))
        })
        .collect()
}
