//! Spec-level run records for a node dispatch: start, end and attempt
//! rows, split from `node_attempt.rs`.
use super::*;
use crate::db::connection::{is_busy_error, with_busy_retry};

impl GraphEngine {
    /// Record the spec's `spec_started` event carrying its resolved baseline
    /// (`spec_start_head`/`spec_start_dirty`), so a directed start after a
    /// pause — where reconcile cleared the columns — reuses this run's first
    /// baseline instead of capturing a fresh one. Called after
    /// [`Self::resolve_spec_baseline`], still before any node runs or the
    /// status update.
    pub(crate) fn record_spec_started(
        &self,
        lp: &Graph,
        spec: &GraphSpec,
        workdir: &str,
        head: Option<&str>,
        dirty: Option<i64>,
    ) {
        activity::record(
            &self.db,
            activity::GraphEvent {
                graph_id: &lp.id,
                graph_name: &lp.name,
                workdir,
                spec_id: Some(&spec.id),
                node_id: None,
                run_id: None,
                kind: activity::GraphEventKind::SpecStarted,
                message: format!("Spec {} started.", activity::spec_label(spec)),
                payload: Some(serde_json::json!({
                    "spec_start_head": head,
                    "spec_start_dirty": dirty,
                })),
            },
        );
    }

    pub(crate) async fn record_spec_end_dirty(
        &self,
        spec_id: &str,
        workdir: &str,
    ) -> (Option<i64>, Vec<String>) {
        let (dirty, paths) = capture_workdir_dirty_with_paths(workdir).await;
        if let Err(e) = with_busy_retry("set_graph_spec_end_state", || {
            self.db.set_graph_spec_end_state(spec_id, dirty, &paths)
        }) {
            tracing::warn!(
                "Failed to record spec end dirty state for '{}': {}",
                spec_id,
                e
            );
        }
        (dirty, paths)
    }

    /// C19: called from [`Self::run_spec`] every time a spec is about to end
    /// this attempt as `Failed`, with `is_infra_failure` (from
    /// [`execution_is_infra_failure`]) telling it whether the terminating
    /// execution reflects a genuine verdict or an infrastructure failure
    /// that never produced one — an infra failure touches nothing and
    /// returns `None` immediately.
    ///
    /// A genuine failure increments the spec's own persisted
    /// `cross_run_attempts` counter (`graph_specs.cross_run_attempts`) —
    /// unlike the per-node `iterations` map `run_spec` builds fresh on every
    /// call, this survives `graph_control`, a relaunch, and a daemon restart,
    /// which is the entire point: an unsatisfiable spec must not get a
    /// fresh budget every time an operator resets and relaunches after a
    /// quota failure. Once the count reaches `self.spec_attempt_limit`,
    /// returns `Some(blocker text)` naming the spec, the attempt count, and
    /// `summary` (the last failure) — the caller is responsible for
    /// recording it and converting this attempt's outcome to `Blocked`
    /// instead of `Failed`.
    pub(crate) fn record_spec_attempt(
        &self,
        spec: &GraphSpec,
        summary: &str,
        is_infra_failure: bool,
    ) -> Result<Option<String>> {
        if is_infra_failure {
            return Ok(None);
        }
        let attempts = match with_busy_retry("increment_graph_spec_cross_run_attempts", || {
            self.db.increment_graph_spec_cross_run_attempts(&spec.id)
        }) {
            Ok(attempts) => attempts,
            Err(error) if is_busy_error(&error) => {
                tracing::warn!("{error:#}; skipping the cross-run budget this attempt");
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if (attempts as usize) < self.spec_attempt_limit {
            return Ok(None);
        }
        Ok(Some(format!(
            "Spec '{}' failed {} time(s) across separate graph executions (limit {}); last \
             failure: {}. To clear the limit: `graph_control reset` with `specs: [{}]` clears this \
             spec's execution count (the worktree is not touched); then `graph_control run` or \
             `graph_control continue` with mode `run_from_node`.",
            spec.name, attempts, self.spec_attempt_limit, summary, spec.id
        )))
    }
}
