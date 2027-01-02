//! The base schema on a fresh database: the ordered `CREATE ... IF NOT EXISTS`
//! batches run by `Database::create_base_schema`. Kept apart from `mod.rs` so
//! that file stays within the size limit; the batches name the sibling table
//! modules through the glob import below.

use super::*;

/// Base schema on a fresh database, split into ordered `execute_batch` chunks
/// (kept out of the function body for clippy fn-length).
pub(super) const BASE_SCHEMA_BATCHES: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS agents (
                id TEXT PRIMARY KEY,
                prompt TEXT NOT NULL,
                trigger_type TEXT,
                trigger_config TEXT,
                cli TEXT NOT NULL,
                model TEXT,
                effort TEXT,
                working_dir TEXT,
                enabled BOOLEAN NOT NULL DEFAULT 1,
                enable_at TEXT,
                created_at TEXT NOT NULL,
                log_path TEXT NOT NULL,
                timeout_minutes INTEGER NOT NULL DEFAULT 15,
                expires_at TEXT,
                last_run_at TEXT,
                last_run_ok BOOLEAN,
                last_triggered_at TEXT,
                trigger_count INTEGER NOT NULL DEFAULT 0,
                notify_on_success BOOLEAN NOT NULL DEFAULT 0,
                migrated_to_graph BOOLEAN NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS runs (
                id TEXT PRIMARY KEY,
                background_agent_id TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending',
                trigger_type TEXT NOT NULL,
                summary TEXT,
                started_at TEXT NOT NULL,
                finished_at TEXT,
                exit_code INTEGER,
                timeout_at TEXT,
                executed_platform TEXT,
                executed_model TEXT
            );

            CREATE TABLE IF NOT EXISTS daemon_state (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS interactive_sessions (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                cli TEXT NOT NULL,
                working_dir TEXT NOT NULL,
                args TEXT,
                started_at TEXT NOT NULL,
                exited_at TEXT,
                exit_code INTEGER,
                status TEXT NOT NULL DEFAULT 'active',
                session_type TEXT NOT NULL DEFAULT 'interactive',
                pid INTEGER,
                boot_id TEXT,
                harness_conversation_id TEXT,
                exit_detail TEXT
            );

            CREATE TABLE IF NOT EXISTS terminal_sessions (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                shell TEXT NOT NULL,
                working_dir TEXT NOT NULL,
                created_at TEXT NOT NULL,
                last_active TEXT,
                status TEXT NOT NULL DEFAULT 'idle'
            );

            CREATE INDEX IF NOT EXISTS idx_interactive_sessions_workdir
                ON interactive_sessions(working_dir, started_at DESC);

            CREATE INDEX IF NOT EXISTS idx_terminal_sessions_workdir
                ON terminal_sessions(working_dir, created_at DESC);

            CREATE TABLE IF NOT EXISTS groups (
                id TEXT PRIMARY KEY,
                orientation TEXT NOT NULL DEFAULT 'horizontal',
                session_a TEXT NOT NULL,
                session_b TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sync_messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                workdir TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                agent_name TEXT NOT NULL,
                kind TEXT NOT NULL,
                message TEXT NOT NULL,
                payload TEXT,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS activity_log (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                workdir TEXT NOT NULL,
                source TEXT NOT NULL,
                source_id TEXT,
                kind TEXT NOT NULL,
                message TEXT NOT NULL,
                payload TEXT,
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_activity_log_workdir_created
                ON activity_log(workdir, created_at DESC);
            CREATE INDEX IF NOT EXISTS idx_activity_log_kind
                ON activity_log(kind);

            CREATE TABLE IF NOT EXISTS sync_locks (
                id TEXT PRIMARY KEY,
                workdir TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                lock_type TEXT NOT NULL,
                resource TEXT NOT NULL,
                acquired_at INTEGER NOT NULL,
                expires_at INTEGER,
                released_at INTEGER
            );

            CREATE TABLE IF NOT EXISTS projects (
                hash TEXT PRIMARY KEY,
                path TEXT NOT NULL,
                name TEXT NOT NULL,
                description TEXT,
                tags TEXT,
                indexed_at INTEGER,
                created_at INTEGER NOT NULL,
                health_status TEXT NOT NULL DEFAULT 'ok',
                last_checked_at INTEGER,
                remap_candidate TEXT
            );

            CREATE TABLE IF NOT EXISTS rag_queue (
                source_path TEXT NOT NULL PRIMARY KEY,
                status TEXT NOT NULL,
                queued_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS rag_file_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_path TEXT NOT NULL,
                event_type TEXT NOT NULL,
                detail TEXT,
                occurred_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_rag_file_events_path
                ON rag_file_events(file_path);

            CREATE TABLE IF NOT EXISTS intelligence_nodes (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'noted',
                title TEXT NOT NULL,
                body TEXT NOT NULL,
                metadata TEXT,
                project_hash TEXT,
                session_id TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                content_touched_at INTEGER NOT NULL DEFAULT 0
            );

            CREATE INDEX IF NOT EXISTS idx_intelligence_nodes_kind_updated
                ON intelligence_nodes(kind, updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_intelligence_nodes_project_hash
                ON intelligence_nodes(project_hash);
            CREATE INDEX IF NOT EXISTS idx_intelligence_nodes_session_id
                ON intelligence_nodes(session_id);

            CREATE TABLE IF NOT EXISTS intelligence_edges (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                from_node_id TEXT NOT NULL,
                to_node_id TEXT NOT NULL,
                relation TEXT NOT NULL,
                weight REAL NOT NULL DEFAULT 1.0,
                created_at INTEGER NOT NULL,
                FOREIGN KEY(from_node_id) REFERENCES intelligence_nodes(id) ON DELETE CASCADE,
                FOREIGN KEY(to_node_id) REFERENCES intelligence_nodes(id) ON DELETE CASCADE
            );

            CREATE INDEX IF NOT EXISTS idx_intelligence_edges_from
                ON intelligence_edges(from_node_id);
            CREATE INDEX IF NOT EXISTS idx_intelligence_edges_to
                ON intelligence_edges(to_node_id);

            CREATE TABLE IF NOT EXISTS operational_sessions (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                body TEXT NOT NULL,
                metadata TEXT,
                project_hash TEXT,
                session_id TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_operational_sessions_project_hash
                ON operational_sessions(project_hash);
            CREATE INDEX IF NOT EXISTS idx_operational_sessions_updated
                ON operational_sessions(updated_at DESC);

            CREATE TABLE IF NOT EXISTS graphs (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                description TEXT,
                workdir TEXT NOT NULL,
                status TEXT NOT NULL,
                trigger_type TEXT,
                trigger_config TEXT,
                created_at INTEGER NOT NULL,
                started_at INTEGER,
                completed_at INTEGER,
                autorun_at INTEGER,
                spec_queue TEXT,
                active_run_queue_id TEXT,
                active_run_idea TEXT,
                active_run_workdir TEXT,
                active_run_branch TEXT,
                blocker TEXT,
                require_spec_type INTEGER NOT NULL DEFAULT 0,
                on_completed TEXT,
                auto_continue_at INTEGER,
                auto_continue_action TEXT,
                hooks TEXT,
                enabled INTEGER NOT NULL DEFAULT 1,
                enable_at INTEGER,
                expires_at INTEGER,
                spec_review_mode TEXT NOT NULL DEFAULT 'inherit',
                approval_mode TEXT NOT NULL DEFAULT 'gate'
            );

            CREATE INDEX IF NOT EXISTS idx_graphs_workdir_created
                ON graphs(workdir, created_at DESC);

            CREATE TABLE IF NOT EXISTS graph_specs (
                id TEXT PRIMARY KEY,
                graph_id TEXT REFERENCES graphs(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                description TEXT,
                intent TEXT,
                position INTEGER NOT NULL,
                parallelizable INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL,
                started_at INTEGER,
                completed_at INTEGER,
                spec_start_head TEXT,
                spec_start_dirty INTEGER,
                workdir TEXT,
                spec_type TEXT,
                spec_scope TEXT,
                spec_code TEXT,
                completed_via TEXT,
                completed_via_reason TEXT,
                completed_via_at INTEGER,
                spec_committed_head TEXT,
                spec_end_dirty INTEGER,
                spec_end_dirty_paths TEXT,
                cross_run_attempts INTEGER NOT NULL DEFAULT 0,
                -- CT17: monotonic change signal for the panel's backlog event.
                -- Milliseconds since epoch; every write to this row refreshes
                -- it (see `insert_graph_spec` and the `UPDATE graph_specs`
                -- writers in `db/graphs.rs`). Never rendered, so the unit is
                -- free — millis make same-tick edits distinguishable where
                -- seconds would tie. Legacy rows backfilled below hold
                -- seconds-scale values and are always smaller.
                updated_at INTEGER NOT NULL DEFAULT 0,
                review_state TEXT NOT NULL DEFAULT 'approved',
                review_findings TEXT, created_by_session TEXT, review_queue_id TEXT
            );

            CREATE UNIQUE INDEX IF NOT EXISTS idx_graph_specs_position
                ON graph_specs(graph_id, position);

            CREATE TABLE IF NOT EXISTS spec_code_counters (
                workdir TEXT NOT NULL,
                spec_type TEXT NOT NULL,
                next INTEGER NOT NULL,
                PRIMARY KEY (workdir, spec_type)
            );

            CREATE TABLE IF NOT EXISTS graph_nodes (
                id TEXT PRIMARY KEY,
                spec_id TEXT REFERENCES graph_specs(id) ON DELETE CASCADE,
                graph_id TEXT REFERENCES graphs(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                config TEXT NOT NULL,
                position INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                CHECK ((spec_id IS NULL) <> (graph_id IS NULL))
            );

            CREATE UNIQUE INDEX IF NOT EXISTS idx_graph_nodes_position
                ON graph_nodes(spec_id, position);

            CREATE TABLE IF NOT EXISTS graph_edges (
                id TEXT PRIMARY KEY,
                spec_id TEXT REFERENCES graph_specs(id) ON DELETE CASCADE,
                graph_id TEXT REFERENCES graphs(id) ON DELETE CASCADE,
                from_node TEXT NOT NULL REFERENCES graph_nodes(id) ON DELETE CASCADE,
                to_node TEXT NOT NULL REFERENCES graph_nodes(id) ON DELETE CASCADE,
                condition TEXT NOT NULL,
                route TEXT,
                CHECK ((spec_id IS NULL) <> (graph_id IS NULL))
            );

            CREATE INDEX IF NOT EXISTS idx_graph_edges_spec_from
                ON graph_edges(spec_id, from_node);

            CREATE TABLE IF NOT EXISTS graph_runs (
                id TEXT PRIMARY KEY,
                graph_id TEXT NOT NULL REFERENCES graphs(id) ON DELETE CASCADE,
                spec_id TEXT NOT NULL REFERENCES graph_specs(id) ON DELETE CASCADE,
                node_id TEXT NOT NULL REFERENCES graph_nodes(id) ON DELETE CASCADE,
                status TEXT NOT NULL,
                input TEXT,
                output TEXT,
                started_at INTEGER NOT NULL,
                completed_at INTEGER,
                iteration INTEGER NOT NULL DEFAULT 1,
                pid INTEGER,
                boot_id TEXT,
                session_id TEXT,
                paused_through INTEGER NOT NULL DEFAULT 0,
                executed_platform TEXT,
                executed_model TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_graph_runs_spec_started
                ON graph_runs(spec_id, started_at ASC);

            CREATE INDEX IF NOT EXISTS idx_graph_runs_node_iteration
                ON graph_runs(node_id, iteration DESC);

            -- Speeds the sidebar's last-activity-per-graph aggregate
            -- (MAX(started_at) GROUP BY graph_id) into a loose index scan
            -- instead of a full table scan.
            CREATE INDEX IF NOT EXISTS idx_graph_runs_graph_started
                ON graph_runs(graph_id, started_at DESC);

            -- Partial: serves latest_graph_run_at's MAX(completed_at) lookup
            -- only. Unfiltered, the planner picked it for the newest-run query
            -- without ANALYZE statistics and read every run of the graph.
            CREATE INDEX IF NOT EXISTS idx_graph_runs_graph_completed
                ON graph_runs(graph_id, completed_at) WHERE completed_at IS NOT NULL;

            -- N2: firings of a graph's `on_completed` hook. Deliberately not
            -- `graph_runs` — that table's spec_id/node_id are NOT NULL FKs into
            -- a spec's graph, which a completion hook (no spec, no graph node)
            -- can never satisfy.
            CREATE TABLE IF NOT EXISTS graph_completion_hook_runs (
                id TEXT PRIMARY KEY,
                graph_id TEXT NOT NULL REFERENCES graphs(id) ON DELETE CASCADE,
                status TEXT NOT NULL,
                output TEXT,
                summary TEXT,
                started_at INTEGER NOT NULL,
                completed_at INTEGER,
                pid INTEGER,
                boot_id TEXT,
                event TEXT NOT NULL DEFAULT 'on_completed',
                hook_index INTEGER NOT NULL DEFAULT 0,
                executed_platform TEXT,
                executed_model TEXT,
                hook_config TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_graph_completion_hook_runs_graph_started
                ON graph_completion_hook_runs(graph_id, started_at ASC);

            -- F1: an ensemble unit -- the members and join are ordinary
            -- graph_nodes/graph_edges rows (the engine's graph-walking code is
            -- reused as-is); this row is what lets graph/graph_ensemble
            -- address the whole ensemble as one thing instead of N+1 nodes.
            CREATE TABLE IF NOT EXISTS ensembles (
                id TEXT PRIMARY KEY,
                spec_id TEXT REFERENCES graph_specs(id) ON DELETE CASCADE,
                graph_id TEXT REFERENCES graphs(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                prompt_template TEXT NOT NULL,
                join_node_id TEXT NOT NULL REFERENCES graph_nodes(id) ON DELETE CASCADE,
                entry_from_node TEXT NOT NULL REFERENCES graph_nodes(id) ON DELETE RESTRICT,
                entry_condition TEXT NOT NULL,
                min_pass INTEGER NOT NULL,
                straggler_timeout_minutes INTEGER,
                quorum_grace_minutes INTEGER,
                timeout_minutes INTEGER NOT NULL,
                infra_retry_limit INTEGER,
                infra_crash_max_seconds INTEGER,
                infra_backoff_seconds INTEGER,
                on_pass_to TEXT NOT NULL REFERENCES graph_nodes(id) ON DELETE RESTRICT,
                on_fail_to TEXT REFERENCES graph_nodes(id) ON DELETE RESTRICT,
                commit_rights INTEGER NOT NULL DEFAULT 0, read_only INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                mutex TEXT,
                CHECK ((spec_id IS NULL) <> (graph_id IS NULL))
            );

            CREATE TABLE IF NOT EXISTS ensemble_members (
                ensemble_id TEXT NOT NULL REFERENCES ensembles(id) ON DELETE CASCADE,
                node_id TEXT NOT NULL REFERENCES graph_nodes(id) ON DELETE CASCADE,
                position INTEGER NOT NULL,
                platform TEXT NOT NULL,
                model TEXT,
                prompt_override TEXT,
                timeout_minutes INTEGER,
                infra_retry_limit INTEGER,
                infra_crash_max_seconds INTEGER,
                infra_backoff_seconds INTEGER,
                PRIMARY KEY (ensemble_id, node_id)
            );

            CREATE UNIQUE INDEX IF NOT EXISTS idx_ensemble_members_position
                ON ensemble_members(ensemble_id, position);

            CREATE INDEX IF NOT EXISTS idx_ensemble_members_node
                ON ensemble_members(node_id);

            CREATE INDEX IF NOT EXISTS idx_ensembles_join_node
                ON ensembles(join_node_id);

            CREATE TABLE IF NOT EXISTS queues (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS queue_members (
                queue_id TEXT NOT NULL REFERENCES queues(id) ON DELETE CASCADE,
                spec_id TEXT NOT NULL REFERENCES graph_specs(id) ON DELETE CASCADE,
                position INTEGER NOT NULL,
                group_name TEXT,
                PRIMARY KEY (queue_id, spec_id)
            );

            CREATE UNIQUE INDEX IF NOT EXISTS idx_queue_members_position
                ON queue_members(queue_id, position);

            CREATE TABLE IF NOT EXISTS spec_review_drains (session_id TEXT PRIMARY KEY, drained_at_ms INTEGER NOT NULL);

            CREATE TABLE IF NOT EXISTS scheduled_prompts (
                id TEXT PRIMARY KEY,
                prompt TEXT NOT NULL,
                target_session_id TEXT NOT NULL,
                fire_at INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                provenance TEXT
            );

            CREATE TABLE IF NOT EXISTS failed_scheduled_prompts (
                id TEXT PRIMARY KEY,
                prompt TEXT NOT NULL,
                target_session_id TEXT NOT NULL,
                workdir TEXT,
                failed_at INTEGER NOT NULL,
                provenance TEXT
            );

            -- U8: the prompt builder's last-sent prompt per project, recalled
            -- with Ctrl+L. Insert-only with a timestamp (rather than one row
            -- per workdir) so this can grow into a browsable history later —
            -- today's reads take the most recent row per workdir (LIMIT 1).
            CREATE TABLE IF NOT EXISTS last_prompts (
                id TEXT PRIMARY KEY,
                workdir TEXT NOT NULL,
                prompt_text TEXT NOT NULL,
                builder_state TEXT,
                created_at INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_last_prompts_workdir_created
                ON last_prompts(workdir, created_at DESC);

            -- CM5: ephemeral subagent runs. Not `agents` (no trigger, no
            -- schedule, no permanent state) and not `graph_runs` (no spec/graph).
            -- A row lives only until it is collected or its TTL (`expires_at`)
            -- passes; the health routine deletes both on its periodic tick.
            -- CB43: `platform`/`model` below mean RESOLVED at dispatch (the
            -- model actually handed to the CLI argv; NULL when the platform's
            -- `model_flag` cannot select one) — never the requested value when
            -- it was not applied.
            CREATE TABLE IF NOT EXISTS subagent_runs (
                id TEXT PRIMARY KEY,
                platform TEXT NOT NULL,
                model TEXT,
                prompt TEXT NOT NULL,
                workdir TEXT NOT NULL,
                mcp_surface TEXT,
                status TEXT NOT NULL DEFAULT 'running',
                exit_code INTEGER,
                stdout TEXT,
                stderr TEXT,
                started_at TEXT NOT NULL,
                finished_at TEXT,
                collected_at TEXT,
                expires_at TEXT NOT NULL,
                pid INTEGER,
                boot_id TEXT
            );",
    "

            -- CM18: tombstones for blocking `subagent` `spawn` deliveries. A
            -- blocking spawn returns its result inline and deletes the
            -- `subagent_runs` row immediately, so a later `subagent` `collect`
            -- would otherwise be indistinguishable from never-existed.
            -- A tombstone records the delivered id until the original
            -- `expires_at`, letting `collect` answer already-delivered.
            -- Async rows never touch this table (no change to async
            -- storage or TTL).
            CREATE TABLE IF NOT EXISTS subagent_delivered_tombstones (
                id TEXT PRIMARY KEY,
                delivered_at TEXT NOT NULL,
                expires_at TEXT NOT NULL
            );

            -- Sandbox mode is removed: no new table is created. A
            -- `migrate_drop_sandbox_runs` migration below drops the table
            -- from existing databases.
            -- CM48: the availability roster. A person or an agent declares
            -- which platform/model pairs can run; the engine skips a pair that
            -- is effectively unavailable when it dispatches a member, node or
            -- hook. `model_pattern` is NULL (every model of the platform), an
            -- exact model id, or a prefix ending in `*`. `until` (RFC3339 UTC)
            -- is evaluated at read time, never by a timer, so a daemon restart
            -- cannot lose an expiry.
            CREATE TABLE IF NOT EXISTS roster_entries (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                platform TEXT NOT NULL,
                model_pattern TEXT,
                state TEXT NOT NULL CHECK(state IN ('available','unavailable')),
                reason TEXT,
                until TEXT,
                updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now')),
                UNIQUE(platform, model_pattern)
            );
            CREATE INDEX IF NOT EXISTS idx_roster_entries_platform
                ON roster_entries(platform);",
    "
            -- CM49: crews — named, ordered member lists that ensembles,
            -- agent nodes and agent hooks bind to. `crew_members.position`
            -- is the meaningful order (cascade tries it, round_robin
            -- rotates through it, a bound agent node takes the first
            -- available member). `version` bumps on every member-list
            -- write; bound ensembles record the version they applied.
            CREATE TABLE IF NOT EXISTS crews (
                id TEXT PRIMARY KEY,
                name TEXT UNIQUE NOT NULL,
                description TEXT,
                version INTEGER NOT NULL DEFAULT 1,
                created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
                updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
            );
            CREATE TABLE IF NOT EXISTS crew_members (
                crew_id TEXT NOT NULL REFERENCES crews(id) ON DELETE CASCADE,
                position INTEGER NOT NULL,
                platform TEXT NOT NULL,
                model TEXT,
                timeout_minutes INTEGER,
                infra_retry_limit INTEGER,
                infra_crash_max_seconds INTEGER,
                infra_backoff_seconds INTEGER,
                model_ref TEXT,
                PRIMARY KEY (crew_id, position)
            );
            CREATE TABLE IF NOT EXISTS crew_models (
                name TEXT PRIMARY KEY,
                platform TEXT NOT NULL,
                model TEXT,
                updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
            );",
    schema::crew_includes::CREW_INCLUDES_SCHEMA,
    "
            -- CM49 import: entry sources of a crew-bound ensemble whose member
            -- nodes are not materialized yet (see
            -- domain/graph_transfer/pending.rs). The sync path reads them
            -- alongside the `ensembles` row and wires the fan-out once the crew
            -- supplies members, then deletes them.
            CREATE TABLE IF NOT EXISTS ensemble_pending_entry_sources (
                ensemble_id TEXT NOT NULL REFERENCES ensembles(id) ON DELETE CASCADE,
                from_node TEXT NOT NULL REFERENCES graph_nodes(id) ON DELETE CASCADE,
                condition TEXT NOT NULL,
                PRIMARY KEY (ensemble_id, from_node, condition)
            );",
    // Web Push subscriptions, one row per paired device (`IF NOT EXISTS` creates it).
    push_subscriptions::PUSH_SUBSCRIPTIONS_SCHEMA,
    // Per-device push kind switches; an absent row means on.
    push_kind_prefs::PUSH_KIND_PREFS_SCHEMA,
    // The session shelf: one row per file (`shelf::SHELF_FILES_SCHEMA`).
    // No FK on `session_id` — files outlive the session by design.
    shelf::SHELF_FILES_SCHEMA,
    mutex_store::MUTEX_TABLES_SCHEMA,
    // Browsers paired as revocable devices (remote control).
    remote_devices::REMOTE_DEVICES_SCHEMA,
    // Trusted GitHub profiles and their session grants (remote guests).
    remote_trust::REMOTE_TRUST_SCHEMA,
    // Scoped Remote MCP bearer tokens: only the SHA-256 hash is stored.
    remote_mcp_tokens::REMOTE_MCP_TOKENS_SCHEMA,
    // One-shot scheduled graph runs.
    graph_scheduled_runs::GRAPH_SCHEDULED_RUNS_SCHEMA,
    // Personal calendar events and per-project milestones.
    calendar::CALENDAR_SCHEMA,
    // Cached read-only external .ics feed items.
    calendar_feeds::CALENDAR_FEEDS_SCHEMA,
];
