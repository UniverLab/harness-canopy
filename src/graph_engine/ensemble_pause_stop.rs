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
}
