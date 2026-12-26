use super::*;

impl GraphEngine {
    /// Stop an ensemble walk before starting the next member when the graph
    /// is `Paused`: settle any active run for `node_id` as interrupted and
    /// return the interrupted execution (no join row, no advance), mirroring
    /// the shutdown loop-head guard.
    pub(crate) fn ensemble_paused_stop(
        &self,
        lp: &Graph,
        node_id: &str,
        ensemble_name: &str,
        kind: &str,
    ) -> Result<Option<NodeExecution>> {
        if self.is_paused(&lp.id)? {
            Ok(Some(self.shutdown_interrupted_member_execution(
                node_id,
                format!(
                    "Ensemble '{ensemble_name}' ({kind} member) interrupted: graph paused before the next member."
                ),
            )))
        } else {
            Ok(None)
        }
    }

    /// Stop an ensemble walk before starting the next member when a newer run
    /// has replaced this dispatch (see `run_generation`): settle the member's
    /// active run and return the interrupted execution, no join row, no advance.
    fn ensemble_stale_stop(
        &self,
        lp: &Graph,
        node_id: &str,
        generation: u64,
        ensemble_name: &str,
        kind: &str,
    ) -> Option<NodeExecution> {
        if self.runs.current(&lp.id) <= generation {
            return None;
        }
        Some(self.shutdown_interrupted_member_execution(
            node_id,
            format!(
                "Ensemble '{ensemble_name}' ({kind} member) interrupted: a newer run replaced it."
            ),
        ))
    }

    /// The loop-head stop shared by the cascade, round-robin and random walks:
    /// a paused graph or a dispatch replaced by a newer run starts no member.
    pub(crate) fn ensemble_walk_stop(
        &self,
        lp: &Graph,
        details: &EnsembleDetails,
        member: &EnsembleMember,
        generation: u64,
        kind: &str,
    ) -> Result<Option<NodeExecution>> {
        let (node_id, name) = (&member.node_id, &details.ensemble.name);
        if let Some(stop) = self.ensemble_paused_stop(lp, node_id, name, kind)? {
            return Ok(Some(stop));
        }
        Ok(self.ensemble_stale_stop(lp, node_id, generation, name, kind))
    }

    /// CB82 loop-head guard shared by the cascade/round-robin walks: settle
    /// the member's active run as interrupted if it has one, and build the
    /// interrupted execution — no join row is written, no advance happens.
    pub(crate) fn shutdown_interrupted_member_execution(
        &self,
        node_id: &str,
        summary: String,
    ) -> NodeExecution {
        if let Ok(Some(active)) = self.db.get_active_graph_run_for_node(node_id) {
            let _ = self.db.update_graph_run_result(
                &active.id,
                GraphRunStatus::Fail,
                Some(&shutdown_interrupted_output()),
                Some(chrono::Utc::now()),
            );
        }
        interrupted_execution(summary)
    }

    /// CB82: stamp the latest join row for `details` as interrupted (it was
    /// written by the ensemble walk just before the shutdown flag was seen).
    /// Member rows need no marker: the ensemble resume cursor is the join.
    pub(crate) fn stamp_ensemble_join_interrupted(
        &self,
        spec: &GraphSpec,
        details: &EnsembleDetails,
    ) -> Result<()> {
        let join_id = details.ensemble.join_node_id.as_str();
        let join = self
            .db
            .list_graph_runs_for_spec(&spec.id)?
            .into_iter()
            .rfind(|run| run.node_id == join_id);
        if let Some(join) = join {
            let _ = self.db.update_graph_run_result(
                &join.id,
                GraphRunStatus::Fail,
                Some(&shutdown_interrupted_output()),
                Some(chrono::Utc::now()),
            );
        }
        Ok(())
    }
}
