use std::sync::Arc;

use super::*;

impl GraphEngine {
    /// Watch-fire start: like [`Self::start_background_with_trigger`] with a
    /// watch trigger, plus the triggering path/event and the watch graph's
    /// `trigger_prompt` as the run's idea (a spec-less graph cannot launch
    /// on an empty idea). Migrated watch agents render `{{FILE_PATH}}` and
    /// `{{EVENT_TYPE}}` and the watch block from this context. Lives here
    /// rather than in `lifecycle.rs` or `dispatch.rs` so both files stay
    /// under the 800-line gate.
    pub fn start_background_watch_fire(
        self: Arc<Self>,
        graph_id: String,
        idea: Option<String>,
        file_path: String,
        event_type: String,
    ) {
        let mut mode = DispatchMode::fresh().with_daemon_trigger(GraphRunTrigger::Watch);
        mode.watch_fire = Some(WatchFireCtx {
            file_path,
            event_type,
        });
        self.spawn_dispatch(graph_id, None, None, idea, mode);
    }

    /// Best-effort global protocol injection at dispatch start: the
    /// replacement for sandbox mode. Resolves the graph's harness CLI and
    /// the owner's home, then idempotently amends that harness's existing
    /// global instruction file. Missing files, symlinks and non-regular
    /// files are skipped, so HOME credentials and MCP auth material are
    /// never touched; failures only log.
    pub(crate) fn ensure_dispatch_global_protocol(db: &Database, graph_id: &str) {
        let home: Option<std::path::PathBuf> = std::env::var_os("CANOPY_HOME_OVERRIDE")
            .map(std::path::PathBuf::from)
            .or_else(dirs::home_dir);
        let Some(home) = home else {
            return;
        };
        let cli = db
            .get_graph_details(graph_id)
            .ok()
            .flatten()
            .map(|details| {
                let mut agents: Vec<&GraphNode> = details
                    .graph_nodes
                    .iter()
                    .chain(details.specs.iter().flat_map(|s| s.nodes.iter()))
                    .filter(|n| n.kind == GraphNodeKind::Agent)
                    .collect();
                agents.sort_by_key(|n| n.position);
                agents
                    .iter()
                    .find_map(|n| {
                        n.config
                            .get("platform")
                            .or_else(|| n.config.get("cli"))
                            .and_then(|v| v.as_str())
                            .map(str::to_string)
                    })
                    .unwrap_or_else(|| "opencode".to_string())
            })
            .unwrap_or_else(|| "opencode".to_string());
        crate::domain::instruction_file::ensure_global_protocol(
            &cli,
            &home,
            crate::domain::instruction_file::canopy_protocol_block(),
        );
    }
}
