//! Gamification hooks on `App`.

use std::path::Path;
use std::sync::Arc;

use anyhow::Result;

use crate::application::ports::StateRepository;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::usage_stats::CliUsage;
use crate::tui::agent::AgentStatus;
use crate::tui::gamification::{MissionEvent, MissionManager, MissionSnapshot};

use super::types::App;

const DEEP_RAG_SEARCH_KEY: &str = "gamification:deep_rag_search";
const DIGITAL_ARCHEOLOGIST_KEY: &str = "gamification:digital_archeologist";
const MAX_CPU_FREQ_KEY: &str = "gamification:max_cpu_freq_mhz";
const ACCUMULATED_UPTIME_KEY: &str = "gamification:accumulated_uptime_secs";
/// Persist accumulated uptime in batches, not on every frame.
const UPTIME_PERSIST_INTERVAL_SECS: u64 = 30;

/// Detect primary language from marker files at project root.
pub fn detect_project_language(path: &Path) -> Option<&'static str> {
    const MARKERS: &[(&str, &str)] = &[
        ("Cargo.toml", "rust"),
        ("go.mod", "go"),
        ("package.json", "javascript"),
        ("pnpm-lock.yaml", "javascript"),
        ("requirements.txt", "python"),
        ("pyproject.toml", "python"),
        ("Gemfile", "ruby"),
        ("pom.xml", "java"),
        ("build.gradle", "kotlin"),
        ("CMakeLists.txt", "cpp"),
        ("mix.exs", "elixir"),
    ];
    for (file, lang) in MARKERS {
        if path.join(file).exists() {
            return Some(lang);
        }
    }
    None
}

impl App {
    pub(super) fn init_mission_manager(db: Arc<crate::db::Database>) -> Result<MissionManager> {
        MissionManager::load(db)
    }

    pub fn queue_mission_event(&mut self, event: MissionEvent) {
        self.mission_pending_events.push(event);
    }

    /// Whether a CPU temperature has ever been measurable this session.
    /// False on systems (like WSL) that expose no CPU temperature sensor.
    pub fn cpu_temperature_measurable(&self) -> bool {
        self.cpu_temperature_seen
    }

    /// True when the session was launched in yolo mode. Checks both the
    /// literal "yolo" and the CLI's configured yolo flag, since most
    /// harnesses spell it differently (e.g. `--dangerously-skip-permissions`,
    /// `--trust-all-tools`).
    pub(super) fn session_args_contain_yolo(&self, session_id: &str, cli: &str) -> bool {
        let Some(args) = self
            .db
            .get_interactive_session_args(session_id)
            .ok()
            .flatten()
        else {
            return false;
        };

        if args.contains("yolo") {
            return true;
        }

        let canopy_dir = dirs::home_dir()
            .map(|h| h.join(".canopy"))
            .unwrap_or_default();
        CanopyConfig::load(&canopy_dir)
            .clis
            .iter()
            .find(|c| c.name == cli)
            .and_then(|c| c.yolo_flag.as_deref())
            .is_some_and(|flag| !flag.trim().is_empty() && args.contains(flag.trim()))
    }

    /// Total accumulated Canopy runtime: persisted total plus the not yet
    /// persisted seconds of the current anchor window.
    pub(crate) fn accumulated_uptime_secs(&self) -> u64 {
        let stored: u64 = self
            .db
            .get_state(ACCUMULATED_UPTIME_KEY)
            .ok()
            .flatten()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let pending = self
            .uptime_anchor
            .map(|anchor| anchor.elapsed().as_secs())
            .unwrap_or(0);
        stored + pending
    }

    /// Fold the current anchor window into the persisted uptime total.
    fn tick_uptime_persist(&mut self) {
        let now = std::time::Instant::now();
        let Some(anchor) = self.uptime_anchor else {
            self.uptime_anchor = Some(now);
            return;
        };

        let pending = now.duration_since(anchor).as_secs();
        if pending < UPTIME_PERSIST_INTERVAL_SECS {
            return;
        }

        let total = self.accumulated_uptime_secs();
        let _ = self
            .db
            .set_state(ACCUMULATED_UPTIME_KEY, &total.to_string());
        self.uptime_anchor = Some(now);
    }

    pub(super) fn tick_missions(&mut self) -> Result<()> {
        let events = std::mem::take(&mut self.mission_pending_events);
        let snapshot = self.build_mission_snapshot()?;
        let unlocked =
            self.mission_manager
                .process_refresh(&snapshot, &events, &mut self.whimsg)?;
        for title in &unlocked {
            crate::domain::notification::send_notification(
                title,
                "Mission unlocked",
                crate::domain::notification::NotificationLevel::Success,
            );
        }
        Ok(())
    }

    /// Worker-mode missions (FR1/FR4): the same snapshot the sync path builds,
    /// but every database counter comes from `counters` (built off-thread)
    /// instead of fresh queries. Newly awarded missions queue into
    /// `mission_pending_persist` for the worker to persist; the worker's
    /// `confirmed_unlocks` complete them in `apply_snapshot`. No database call
    /// on the calling thread.
    pub(super) fn tick_missions_from_snapshot(
        &mut self,
        counters: &super::snapshot::MissionDbCounters,
    ) -> Result<()> {
        let events = std::mem::take(&mut self.mission_pending_events);
        let snapshot = self.build_mission_snapshot_from_counters(counters);
        let pending = MissionManager::pending_for_snapshot(&snapshot, &events);
        for id in pending {
            if self.mission_manager.is_unlocked(id) || self.mission_pending_persist.contains(&id) {
                continue;
            }
            self.mission_pending_persist.push(id);
        }
        Ok(())
    }

    /// Mission snapshot from worker-built counters plus in-memory state —
    /// mirrors [`Self::build_mission_snapshot`] without any database call.
    /// Daemon one-shot flags are absent on purpose: the worker consumed them
    /// and their events already sit in `mission_pending_events`.
    fn build_mission_snapshot_from_counters(
        &mut self,
        counters: &super::snapshot::MissionDbCounters,
    ) -> MissionSnapshot {
        let canopy_dir = dirs::home_dir()
            .map(|h| h.join(".canopy"))
            .unwrap_or_default();
        let config = CanopyConfig::load(&canopy_dir);
        let registered_harnesses = registered_harness_names(&config);
        let harnesses_used_count = harnesses_used_count(&self.cli_usage, &registered_harnesses);

        // Counted on the worker thread: statting marker files here would put
        // filesystem reads back on the drawing thread every slow tick.
        let distinct_languages = counters.distinct_project_languages;

        // The worker observed the current frequency (sent with the request)
        // and persisted the max; the UI only adopts it.
        self.max_cpu_frequency_seen = counters.max_cpu_frequency_seen;
        if self.system_info.cpu_temperature.is_some() {
            self.cpu_temperature_seen = true;
        }
        let gpu = self.system_info.gpu_info.as_ref();
        let agent_running = self.has_active_agent_work();
        let concurrent_sessions = self
            .interactive_agents
            .iter()
            .filter(|a| a.status == AgentStatus::Running)
            .count() as i64;

        // FR4: monotonic — once true it stays true for the rest of the run.
        let has_parallel_graph = if self.has_parallel_graph {
            true
        } else if counters.has_parallel_graph {
            self.has_parallel_graph = true;
            true
        } else {
            false
        };

        MissionSnapshot {
            canopy_uptime_secs: counters.canopy_uptime_secs,
            interactive_sessions: concurrent_sessions,
            registered_harness_count: registered_harnesses.len(),
            harnesses_used_count,
            intelligence_nodes: counters.intelligence_nodes,
            cross_project_links: counters.cross_project_links,
            indexed_files: self.rag_info.indexed_files,
            rag_chunks: self.rag_info.total_chunks,
            project_count: self.projects.len() as i64,
            distinct_project_languages: distinct_languages,
            gardener_edits: counters.gardener_edits,
            graph_node_count_max: counters.graph_node_count_max,
            completed_graph_runs: counters.completed_graph_runs,
            total_graph_node_runs: counters.total_graph_node_runs,
            has_parallel_graph,
            agent_running,
            cpu_usage: self.system_info.cpu_usage,
            cpu_temperature_c: self.system_info.cpu_temperature,
            cpu_frequency_mhz: self.system_info.cpu_frequency_mhz,
            max_cpu_frequency_seen: self.max_cpu_frequency_seen,
            process_count: self.system_info.process_count,
            swap_used_bytes: self.system_info.swap_used,
            gpu_vram_used: gpu.and_then(|g| g.vram_used),
            gpu_vram_total: gpu.and_then(|g| g.vram_total),
        }
    }

    fn build_mission_snapshot(&mut self) -> Result<MissionSnapshot> {
        let canopy_dir = dirs::home_dir()
            .map(|h| h.join(".canopy"))
            .unwrap_or_default();
        let config = CanopyConfig::load(&canopy_dir);
        let registered_harnesses = registered_harness_names(&config);
        let harnesses_used_count = harnesses_used_count(&self.cli_usage, &registered_harnesses);

        let mut languages = std::collections::HashSet::new();
        for project in &self.projects {
            if let Some(lang) = detect_project_language(Path::new(&project.path)) {
                languages.insert(lang);
            }
        }

        // The Gardener counts distinct projects whose description or tags
        // changed (recorded by the daemon's `project` `update`); the legacy
        // knowledge-dialog counter is gone.
        let gardener_edits = self.db.count_gardener_projects().unwrap_or(0);

        // One-shot flags written by the daemon (MCP tools run there, not in
        // the TUI process); consumed once via the shared DB.
        let daemon_flags = [
            (DEEP_RAG_SEARCH_KEY, MissionEvent::DeepRagSearch),
            (
                DIGITAL_ARCHEOLOGIST_KEY,
                MissionEvent::DigitalArcheologistFind,
            ),
        ];
        for (key, event) in daemon_flags {
            if self.db.get_state(key)?.as_deref() == Some("1") {
                // Commit the "done" write before queueing the event: if it
                // fails (e.g. DB contention), leave the flag at "1" and
                // retry the capture next tick instead of double-firing.
                match self.db.set_state(key, "done") {
                    Ok(()) => self.queue_mission_event(event),
                    Err(e) => tracing::warn!(
                        "Failed to consume daemon flag '{key}', will retry next tick: {e}"
                    ),
                }
            }
        }

        let freq = self.system_info.cpu_frequency_mhz;
        if let Some(f) = freq {
            let stored = self
                .db
                .get_state(MAX_CPU_FREQ_KEY)?
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let max = stored.max(f);
            if max > stored {
                if let Err(e) = self.db.set_state(MAX_CPU_FREQ_KEY, &max.to_string()) {
                    tracing::warn!("Failed to persist max CPU frequency: {e}");
                }
            }
            self.max_cpu_frequency_seen = Some(max);
        } else {
            self.max_cpu_frequency_seen = self
                .db
                .get_state(MAX_CPU_FREQ_KEY)?
                .and_then(|v| v.parse().ok());
        }

        self.tick_uptime_persist();
        // Sticky measurability flag for Nuclear Winter: once a temperature
        // reading exists it stays seen for the session.
        if self.system_info.cpu_temperature.is_some() {
            self.cpu_temperature_seen = true;
        }
        let has_parallel_graph = self.mission_has_parallel_graph();
        let gpu = self.system_info.gpu_info.as_ref();
        let agent_running = self.has_active_agent_work();

        // "Multitasker" requires concurrent sessions, so count the live ones,
        // not the lifetime total stored in the sessions table.
        let concurrent_sessions = self
            .interactive_agents
            .iter()
            .filter(|a| a.status == AgentStatus::Running)
            .count() as i64;

        Ok(MissionSnapshot {
            canopy_uptime_secs: self.accumulated_uptime_secs(),
            interactive_sessions: concurrent_sessions,
            registered_harness_count: registered_harnesses.len(),
            harnesses_used_count,
            intelligence_nodes: self.db.count_intelligence_nodes().unwrap_or(0),
            cross_project_links: self
                .db
                .count_cross_project_intelligence_links()
                .unwrap_or(0),
            indexed_files: self.rag_info.indexed_files,
            rag_chunks: self.rag_info.total_chunks,
            project_count: self.projects.len() as i64,
            distinct_project_languages: languages.len(),
            gardener_edits,
            graph_node_count_max: self.db.max_graph_nodes_in_any_graph().unwrap_or(0),
            completed_graph_runs: self.db.count_completed_graphs().unwrap_or(0),
            total_graph_node_runs: self.db.count_graph_node_runs().unwrap_or(0),
            has_parallel_graph,
            agent_running,
            cpu_usage: self.system_info.cpu_usage,
            cpu_temperature_c: self.system_info.cpu_temperature,
            cpu_frequency_mhz: freq,
            max_cpu_frequency_seen: self.max_cpu_frequency_seen,
            process_count: self.system_info.process_count,
            swap_used_bytes: self.system_info.swap_used,
            gpu_vram_used: gpu.and_then(|g| g.vram_used),
            gpu_vram_total: gpu.and_then(|g| g.vram_total),
        })
    }

    /// Cached `has_parallel_graph_run` (FR4): the mission state is monotonic,
    /// so the three-table join runs at most once per TUI run.
    fn mission_has_parallel_graph(&mut self) -> bool {
        if self.has_parallel_graph {
            return true;
        }
        if self.db.has_parallel_graph_run().unwrap_or(false) {
            self.has_parallel_graph = true;
            return true;
        }
        false
    }

    fn has_active_agent_work(&self) -> bool {
        !self.active_runs.is_empty()
            || self
                .interactive_agents
                .iter()
                .any(|a| a.status == AgentStatus::Running)
            || self
                .terminal_agents
                .iter()
                .any(|a| a.status == AgentStatus::Running)
    }
}

fn registered_harness_names(config: &CanopyConfig) -> Vec<String> {
    if !config.clis.is_empty() {
        // FR2: a configured harness whose command is another harness's does not count.
        let installed = crate::domain::cli_strategy::ownership::installed_names(&config.clis);
        return config
            .clis
            .iter()
            .filter(|c| installed.contains(&c.name))
            .map(|c| c.name.clone())
            .collect();
    }
    crate::domain::models::Cli::detect_available()
        .iter()
        .map(|cli| cli.as_str().to_string())
        .collect()
}

/// Distinct *registered* harnesses with at least one recorded launch.
/// Stale usage entries for unregistered CLIs must not count toward
/// "use every registered harness".
fn harnesses_used_count(usage: &CliUsage, registered: &[String]) -> usize {
    registered
        .iter()
        .filter(|name| usage.counts.get(*name).copied().unwrap_or(0) > 0)
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn test_app_with_gardener_projects(hashes: &[&str]) -> App {
        let path = crate::test_support::temp_db_path();
        let db = Arc::new(crate::db::Database::new(&path).unwrap());
        for hash in hashes {
            db.record_gardener_project(hash).unwrap();
        }
        let data_dir = tempfile::tempdir().unwrap();
        App::new(
            Arc::clone(&db),
            data_dir.path(),
            &crate::domain::canopy_config::CanopyConfig::default(),
        )
        .unwrap()
    }

    #[test]
    fn gardener_snapshot_counts_distinct_projects() {
        let mut app = test_app_with_gardener_projects(&["hash-a", "hash-b", "hash-a"]);
        let snapshot = app.build_mission_snapshot().unwrap();
        assert_eq!(snapshot.gardener_edits, 2);
    }

    #[test]
    fn gardener_snapshot_unlocks_after_five_projects() {
        use crate::domain::gamification::MissionId;
        use crate::tui::gamification::{MissionEvent, MissionSnapshot};
        use crate::tui::whimsg::Whimsg;

        // Four projects: still locked after the construction refresh.
        let mut app = test_app_with_gardener_projects(&["a", "b", "c", "d"]);
        assert!(!app.mission_manager.is_unlocked(MissionId::TheGardener));
        // The fifth distinct project unlocks it on the next refresh.
        app.db.record_gardener_project("e").unwrap();
        let snapshot = MissionSnapshot {
            gardener_edits: app.build_mission_snapshot().unwrap().gardener_edits,
            ..Default::default()
        };
        assert_eq!(snapshot.gardener_edits, 5);
        let mut whimsg = Whimsg::new();
        let unlocked = app
            .mission_manager
            .process_refresh(&snapshot, &[] as &[MissionEvent], &mut whimsg)
            .unwrap();
        assert!(
            unlocked.iter().any(|title| title == "The Gardener"),
            "five distinct gardener projects must unlock The Gardener: {unlocked:?}"
        );
        assert!(app.mission_manager.is_unlocked(MissionId::TheGardener));
    }

    #[test]
    fn harnesses_used_ignores_unregistered_clis() {
        let mut usage = CliUsage::default();
        usage.record("claude");
        usage.record("removed-cli");

        let registered = vec!["claude".to_string(), "gemini".to_string()];
        assert_eq!(harnesses_used_count(&usage, &registered), 1);
    }

    #[test]
    fn harnesses_used_requires_all_registered_for_master() {
        let mut usage = CliUsage::default();
        usage.record("claude");
        usage.record("gemini");

        let registered = vec!["claude".to_string(), "gemini".to_string()];
        assert_eq!(harnesses_used_count(&usage, &registered), registered.len());
    }

    #[test]
    fn mission_snapshot_from_counters_uses_worker_language_count() {
        // The worker counted three languages off-thread; this app holds no
        // projects with marker files, so statting here would count zero.
        // The UI-side merge must use the worker's count and touch no files.
        let mut app = test_app_with_gardener_projects(&[]);
        let counters = crate::tui::app::snapshot::MissionDbCounters {
            distinct_project_languages: 3,
            ..Default::default()
        };
        let snapshot = app.build_mission_snapshot_from_counters(&counters);
        assert_eq!(snapshot.distinct_project_languages, 3);
    }
}
