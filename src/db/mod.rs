use anyhow::Result;
use std::sync::Arc;

pub(crate) use connection::ConnLock;

/// Bumped whenever a migration changes table/column names in a way that an
/// older binary's `CREATE TABLE IF NOT EXISTS` / `ADD COLUMN IF NOT EXISTS`
/// guards can't detect (they'd silently recreate the old names as empty
/// rather than erroring) — see `check_schema_version`. Version 4 adds
/// the `activity_log` table (CM20 bitácora).
/// Version 5 renames the loop→graph schema (tables, `loop_id` columns, and
/// `break`→`error` edge conditions) — see `migrate_loop_to_graph_schema` (CC3).
/// Version 6 changes the `ensembles` entry/exit FKs from `ON DELETE CASCADE`
/// / `ON DELETE SET NULL` to `ON DELETE RESTRICT` — see
/// `migrate_cb52_ensemble_fk` (CB52).
/// Version 7 rewrites `activity_log.source` rows that carry the retired
/// `loop:` attribution prefix to `graph:` — see
/// `migrate_activity_attribution_prefix` (CB63).
/// Version 8 adds the `graph_events` durable per-graph event log — see
/// `migrate_graph_events_table` (CM46).
/// Version 10 adds the `crews`/`crew_members` tables and the ensemble
/// binding columns — see `migrate_crews_tables` (CM49).
/// Version 11 adds the `action`/`target_session_id`/`target_session_name`
/// columns to `agents` for `send_to_session` delivery (CM53).
/// Version 12 drops the retired `blueprints` and `ensemble_blueprints`
/// tables — see `migrate_drop_blueprint_tables`.
/// Versions 13 to 15 add the intelligence lifecycle, maintenance and
/// query-event tables — see `migration/lifecycle_schema.rs`,
/// `migration/maintenance_schema.rs` and `migration/query_events_schema.rs`.
/// Version 16 adds the `notifications` table (the Remote's notification
/// centre) — see `migrate_notifications_table`.
const SCHEMA_VERSION: i64 = 16;

/// CM40: how long every daemon SQLite connection waits for a concurrent writer
/// before failing with `SQLITE_BUSY`. Applied once, at open, in
/// `db::connection`; the `graph_edit` busy message renders this same value so
/// the timeout and the message can never disagree.
pub(crate) const DB_BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Thread-safe `SQLite` database wrapper: a `ConnLock` (`Arc<Mutex<Connection>>`)
/// so the handle clones cheaply for sharing across threads (e.g. background
/// file-scanning tasks) while all SQLite writes go through one connection.
#[derive(Clone)]
pub struct Database {
    conn: ConnLock,
    /// Wakes node runs waiting for named mutexes whenever leases or the
    /// waiter queue change (grant path re-checks under the connection lock,
    /// so a notify that lands before the wait is harmless).
    mutex_notify: Arc<tokio::sync::Notify>,
    /// Wakes `VerdictWatch` waiters when a verdict is filed; shared by clones.
    verdict_notify: Arc<tokio::sync::Notify>,
}

use schema_base::BASE_SCHEMA_BATCHES;

impl Database {
    fn init(&self) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow::anyhow!("Lock poisoned: {}", e))?;

        Self::check_schema_version(&conn)?;
        Self::migrate_legacy_queue_schema(&conn)?;
        Self::migrate_loop_to_graph_schema(&conn)?;
        Self::migrate_cb52_ensemble_fk(&conn)?;
        Self::migrate_activity_attribution_prefix(&conn)?;
        Self::migrate_scheduled_prompt_table_names(&conn)?;

        Self::create_base_schema(&conn)?;
        Self::migrate_graph_completed_index_partial(&conn)?;
        Self::migrate_drop_sandbox_runs(&conn)?;
        Self::migrate_operational_sessions_from_intelligence(&conn)?;
        Self::migrate_intelligence_nodes_status_column(&conn)?;
        Self::migrate_scheduled_prompt_columns(&conn)?;
        Self::migrate_interactive_session_columns(&conn)?;
        Self::migrate_interactive_harness_column(&conn)?;
        Self::migrate_interactive_exit_detail_column(&conn)?;
        Self::migrate_agent_optin_columns(&conn)?;
        Self::migrate_agent_migrated_to_graph_column(&conn)?;
        Self::migrate_graph_trigger_columns(&conn)?;
        Self::migrate_graph_trigger_prompt_column(&conn)?;
        Self::migrate_graph_spec_review_mode_column(&conn)?;
        Self::migrate_graph_approval_mode_column(&conn)?;
        Self::migrate_graph_schedule_columns(&conn)?;
        Self::migrate_spec_start_columns(&conn)?;
        Self::migrate_graph_specs_nullable_graph_id(&conn)?;
        Self::migrate_spec_workdir_column(&conn)?;
        Self::migrate_graph_targeting_rebuild(&conn)?;
        Self::migrate_graph_targeting_indexes(&conn)?;
        Self::migrate_graphs_registry_columns(&conn)?;
        Self::migrate_graph_runs_identity_columns(&conn)?;
        Self::migrate_spec_completed_via_columns(&conn)?;
        Self::migrate_queue_member_group_name_column(&conn)?;
        Self::migrate_edge_route_column(&conn)?;
        Self::migrate_ensemble_member_columns(&conn)?;
        Self::migrate_graph_roster_columns(&conn)?;
        Self::migrate_graph_active_run_idea(&conn)?;
        Self::migrate_graph_active_run_workdir(&conn)?;
        Self::migrate_graph_active_run_branch(&conn)?;
        Self::migrate_graph_blocker(&conn)?;
        Self::migrate_spec_commit_evidence_columns(&conn)?;
        Self::migrate_spec_cross_run_attempts_column(&conn)?;
        Self::migrate_spec_type_columns(&conn)?;
        Self::migrate_strip_repeated_spec_prefix(&conn)?;
        Self::migrate_intelligence_touch_columns(&conn)?;
        Self::migrate_ensemble_execution_columns(&conn)?;
        Self::migrate_graph_run_output_tails(&conn)?;
        Self::migrate_run_paused_through_column(&conn)?;
        Self::migrate_graph_hook_event_columns(&conn)?;
        Self::migrate_graph_hook_config_column(&conn)?;
        Self::migrate_hook_launch_tracking(&conn)?;
        Self::migrate_executed_platform_columns(&conn)?;
        Self::migrate_ensemble_infra_columns(&conn)?;
        Self::migrate_graph_events_table(&conn)?;
        Self::migrate_spec_notes_table(&conn)?;
        Self::migrate_roster_entries_table(&conn)?;
        Self::migrate_crews_tables(&conn)?;
        schema::crew_includes::migrate_crew_includes_table(&conn)?;
        Self::migrate_crew_models(&conn)?;
        Self::migrate_remote_devices(&conn)?;
        Self::migrate_remote_trust(&conn)?;
        Self::migrate_remote_mcp_tokens(&conn)?;
        Self::migrate_workspace_approvals(&conn)?;
        Self::migrate_agent_action_columns(&conn)?;
        Self::migrate_ensemble_mutex_column(&conn)?;
        Self::migrate_graph_events_mutex_kinds(&conn)?;
        Self::migrate_graph_events_pause_kinds(&conn)?;
        Self::migrate_graph_events_ensemble_changed_kind(&conn)?;
        Self::migrate_graph_events_approval_kinds(&conn)?;
        Self::migrate_drop_blueprint_tables(&conn)?;
        Self::migrate_sandbox_intelligence_attribution(&conn)?;
        Self::migrate_shelf_files(&conn)?;
        Self::migrate_graph_enabled_columns(&conn)?;
        Self::migrate_graph_scheduled_runs(&conn)?;
        Self::migrate_calendar_tables(&conn)?;
        Self::migrate_calendar_feeds(&conn)?;
        Self::migrate_graph_ideas_table(&conn)?;
        Self::migrate_graph_ideas_parked_status(&conn)?;
        Self::migrate_handoffs_table(&conn)?;
        Self::migrate_gardener_tables(&conn)?;
        Self::migrate_maintenance_state(&conn)?;
        Self::migrate_project_health_columns(&conn)?;
        Self::migrate_notifications_table(&conn)?;

        Self::set_schema_version(&conn)?;

        Ok(())
    }
}

pub use subagent_runs::{NewSubagentRun, SubagentCardInfo, SubagentRunRecord};

pub mod achievements;
pub mod activity_log;
pub mod agent;
pub mod agent_backing;
pub mod calendar;
pub mod calendar_feeds;
pub mod clean;
pub(crate) mod connection;
pub mod crew_binding;
pub mod crew_bindings;
pub(crate) mod crew_member_config;
pub mod crew_models;
pub mod crews;
pub mod ensembles;
pub mod gamification;
pub mod gardener_state;
pub mod graph_crew;
pub mod graph_scheduled_runs;
pub mod graph_transfer;
pub mod graphs;
pub mod group;
pub mod handoffs;
pub mod harness_refs;
pub mod health;
pub mod intelligence;
pub mod last_prompts;
pub mod maintenance_state;
mod migration;
pub mod mutex_store;
pub mod notifications;
pub mod project;
pub mod push_kind_prefs;
pub mod push_subscriptions;
pub mod queues;
pub mod remote_devices;
pub mod remote_mcp_tokens;
pub mod remote_trust;
pub mod retention;
pub(crate) mod roster_entries;
pub mod run;
pub mod sandbox_compat;
pub mod scheduled_prompt_provenance;
pub mod scheduled_prompts;
pub mod scheduled_prompts_agent;
mod schema;
mod schema_base;
mod schema_retired;
mod schema_spec_review;
pub mod session;
mod session_conversation;
pub mod session_finish;
pub mod session_target;
pub mod shelf;
mod spec_intent_migration;
mod spec_name_repair;
mod spec_review_drains;
pub mod state;
pub(crate) mod subagent_runs;
pub mod sync;
mod verdict_notify;
pub mod workspace_approvals;

#[cfg(test)]
pub use crate::application::ports::{AgentRepository, RunRepository, StateRepository};
#[cfg(test)]
mod agent_action_tests;
#[cfg(test)]
mod tests;
