use super::*;

use super::run_sql::{LAST_GRAPH_RUN_SUMMARY_SQL, LATEST_GRAPH_RUN_COMPLETED_SQL};

impl Database {
    /// Most recent run per graph: `(graph_id, started_at, ok)` where `ok`
    /// reflects the newest node run's status. Derived from `graph_runs`.
    /// Same-second node runs tie on `started_at` (second precision), so the
    /// newest row wins by `iteration`, then `rowid` — the same tiebreak the
    /// newest-run query below uses — instead of an arbitrary tied row.
    pub fn list_graph_last_run_info(&self) -> Result<Vec<(String, DateTime<Utc>, bool)>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT r.graph_id, r.started_at, r.status
             FROM graph_runs r
             WHERE r.rowid = (
                 SELECT r2.rowid FROM graph_runs r2
                 WHERE r2.graph_id = r.graph_id
                 ORDER BY r2.started_at DESC, r2.iteration DESC, r2.rowid DESC
                 LIMIT 1
             )",
        )?;
        let rows = stmt.query_map([], |row| {
            let graph_id: String = row.get(0)?;
            let started_at = from_timestamp(row.get(1)?)?;
            let status: String = row.get(2)?;
            let ok = matches!(GraphRunStatus::from_str(&status), GraphRunStatus::Pass);
            Ok((graph_id, started_at, ok))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Newest run of `graph_id` without its output JSON: the id, node, status
    /// and a `has_blocker` flag computed in SQL. TUI list paths that only need
    /// the tail of a graph's history use this instead of
    /// [`Self::list_graph_runs_for_graph`], which loads every row's output.
    pub fn last_graph_run_summary(&self, graph_id: &str) -> Result<Option<LastGraphRunSummary>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow!("{e}"))?;
        conn.query_row(LAST_GRAPH_RUN_SUMMARY_SQL, params![graph_id], |row| {
            Ok(LastGraphRunSummary {
                id: row.get(0)?,
                node_id: row.get(1)?,
                status: GraphRunStatus::from_str(&row.get::<_, String>(2)?),
                has_blocker: row.get(3)?,
            })
        })
        .optional()
        .map_err(Into::into)
    }

    /// Per-spec queue rows for a graph's live queue, with each spec's latest
    /// run status and timestamp — no descriptions, no run outputs. One query
    /// replaces the per-member `get_graph_spec` + `list_graph_runs_for_spec`
    /// fan-out in `build_spec_queue`. `queue_id` selects the queue members;
    /// when `None` the graph's own bound specs are used instead.
    pub fn graph_queue_spec_states(
        &self,
        graph_id: &str,
        queue_id: Option<&str>,
    ) -> Result<Vec<GraphSpecQueueState>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow!("{e}"))?;
        match queue_id {
            Some(queue_id) => query_queue_member_rows(&conn, queue_id),
            None => query_bound_spec_rows(&conn, graph_id),
        }
    }
}

/// Newest run of a graph, without its output JSON.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct LastGraphRunSummary {
    pub id: String,
    pub node_id: String,
    pub status: GraphRunStatus,
    /// True when the newest run's output JSON carries a `blocker` field.
    pub has_blocker: bool,
}

/// One spec's queue row plus its latest run state — no descriptions, no
/// outputs. Carries every field `build_spec_queue` needs for the live view.
/// (`latest_run_*` is query contract asserted by tests; the live view reads
/// the spec fields.)
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct GraphSpecQueueState {
    pub spec_id: String,
    pub spec_name: String,
    pub status: GraphSpecStatus,
    pub latest_run_status: Option<GraphRunStatus>,
    pub latest_run_started_at: Option<i64>,
    pub latest_failed_at: Option<i64>,
    pub spec_code: Option<String>,
    pub spec_type: Option<crate::domain::spec_type::SpecType>,
    pub spec_scope: Option<String>,
    pub completed_via_reason: Option<String>,
}

/// Latest-run columns, resolved inside SQLite per spec row: the newest run's
/// status and start time without its output JSON. Served by the
/// `graph_runs(spec_id, started_at)` index.
const LATEST_RUN_COLUMNS: &str = "(SELECT status FROM graph_runs WHERE spec_id = s.id
             ORDER BY started_at DESC, iteration DESC, rowid DESC LIMIT 1),
         (SELECT started_at FROM graph_runs WHERE spec_id = s.id
             ORDER BY started_at DESC, iteration DESC, rowid DESC LIMIT 1),
         (SELECT COALESCE(completed_at, started_at) FROM graph_runs
             WHERE spec_id = s.id AND status IN ('fail', 'error', 'interrupted')
             ORDER BY COALESCE(completed_at, started_at) DESC, started_at DESC, iteration DESC, rowid DESC LIMIT 1)";

fn query_queue_member_rows(
    conn: &rusqlite::Connection,
    queue_id: &str,
) -> Result<Vec<GraphSpecQueueState>> {
    let sql = format!(
        "SELECT s.id, s.name, s.status, s.spec_code, s.spec_type, s.spec_scope, s.completed_via_reason,
         {LATEST_RUN_COLUMNS}
         FROM graph_specs s JOIN queue_members q ON q.spec_id = s.id
         WHERE q.queue_id = ?1 ORDER BY q.position ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![queue_id], map_graph_spec_queue_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn query_bound_spec_rows(
    conn: &rusqlite::Connection,
    graph_id: &str,
) -> Result<Vec<GraphSpecQueueState>> {
    let sql = format!(
        "SELECT s.id, s.name, s.status, s.spec_code, s.spec_type, s.spec_scope, s.completed_via_reason,
         {LATEST_RUN_COLUMNS}
         FROM graph_specs s
         WHERE s.graph_id = ?1 ORDER BY s.position ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![graph_id], map_graph_spec_queue_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn map_graph_spec_queue_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<GraphSpecQueueState> {
    let latest_status: Option<String> = row.get(7)?;
    let latest_started_at: Option<i64> = row.get(8)?;
    let latest_failed_at: Option<i64> = row.get(9)?;
    Ok(GraphSpecQueueState {
        spec_id: row.get(0)?,
        spec_name: row.get(1)?,
        status: GraphSpecStatus::from_str(&row.get::<_, String>(2)?),
        latest_run_status: latest_status.map(|s| GraphRunStatus::from_str(&s)),
        latest_run_started_at: latest_started_at,
        latest_failed_at,
        spec_code: row.get(3)?,
        spec_type: row
            .get::<_, Option<String>>(4)?
            .and_then(|s| crate::domain::spec_type::SpecType::parse(&s)),
        spec_scope: row.get(5)?,
        completed_via_reason: row.get(6)?,
    })
}

impl Database {
    pub fn insert_graph_run(&self, run: &GraphNodeRun) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "INSERT INTO graph_runs (id, graph_id, spec_id, node_id, status, input, output, started_at, completed_at, iteration, pid, boot_id, session_id, executed_platform, executed_model)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                &run.id,
                &run.graph_id,
                &run.spec_id,
                &run.node_id,
                run.status.as_str(),
                run.input
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                run.output
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                run.started_at.timestamp(),
                run.completed_at.map(|value| value.timestamp()),
                run.iteration,
                run.pid,
                &run.boot_id,
                &run.session_id,
                &run.executed_platform,
                &run.executed_model,
            ],
        )?;
        Ok(())
    }

    /// Record the OS process-group leader spawned for `run_id`'s node
    /// execution, and the boot it was spawned under. Called right after a
    /// successful `spawn()` — before that, the run row (inserted by the
    /// caller before execution starts) has `pid = NULL`, meaning "no live
    /// process to kill" (e.g. a gate node, or an agent/check node that
    /// hasn't finished spawning yet).
    pub fn set_graph_run_pid(&self, run_id: &str, pid: i64, boot_id: Option<&str>) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_runs SET pid = ?1, boot_id = ?2 WHERE id = ?3",
            params![pid, boot_id, run_id],
        )?;
        Ok(rows > 0)
    }

    /// Record the harness session id captured for a node run (RS1), so the
    /// session can be resumed later (RS2/RS3).
    pub fn set_graph_run_session_id(&self, run_id: &str, session_id: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_runs SET session_id = ?1 WHERE id = ?2",
            params![session_id, run_id],
        )?;
        Ok(rows > 0)
    }

    /// RS2/CM26: the earlier run this run's session was continued from, if any.
    /// A resumed run's own row carries the SAME session_id it continued
    /// (`run_agent_process` writes it back verbatim, never a fresh uuid — see
    /// its RS2 comment), while a cold-started run always mints a brand-new
    /// session id (or none) that can never collide with an earlier row's. So a
    /// match here can only mean this run resumed that earlier one. Ordered by
    /// `rowid` (insertion order) rather than `started_at` (only second-
    /// granularity) to disambiguate deterministically when two runs on the same
    /// node start within the same second. Display-only — never consulted by the
    /// engine's own resume logic, which uses `resumable_sessions` in-memory.
    pub fn find_resumed_from_run_id(
        &self,
        run_id: &str,
        node_id: &str,
        session_id: &str,
    ) -> Result<Option<String>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let found: Option<String> = conn
            .query_row(
                "SELECT id FROM graph_runs
                 WHERE session_id = ?1 AND node_id = ?2 AND id != ?3
                   AND rowid < (SELECT rowid FROM graph_runs WHERE id = ?3)
                 ORDER BY rowid DESC LIMIT 1",
                params![session_id, node_id, run_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found)
    }

    /// The active (`running`) node run for `spec_id`, if any. Mirrors
    /// [`Self::get_active_graph_run_for_node`] but scoped to a whole spec —
    /// used by `graph_control`, which resets a spec wholesale rather than one
    /// node at a time.
    pub fn get_active_graph_run_for_spec(&self, spec_id: &str) -> Result<Option<GraphNodeRun>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        active_graph_run_for_spec_locked(&conn, spec_id).map_err(Into::into)
    }

    /// Every node run still `running` (or `waiting` for a mutex) across
    /// every graph — used at daemon shutdown to terminate every process this
    /// boot owns before exiting.
    pub fn list_all_running_graph_runs(&self) -> Result<Vec<GraphNodeRun>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT id, graph_id, spec_id, node_id, status, input, output, started_at, completed_at, iteration, pid, boot_id, session_id, executed_platform, executed_model
             FROM graph_runs WHERE status IN ('running', 'waiting')",
        )?;
        let rows = stmt.query_map(params![], map_graph_run_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// The graph's most recent node-run activity: the newest `completed_at`
    /// — or `started_at` for a run still in flight — across its runs. The
    /// "last activity" stamp the remote graph list filters and sorts by.
    pub fn latest_graph_run_at(&self, graph_id: &str) -> Result<Option<DateTime<Utc>>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        // Two index lookups instead of a scan of the graph's runs: each MAX
        // is served by an index on (graph_id, column). A NULL (no run, or
        // only runs still in flight for completed_at) is ignored.
        let started: Option<i64> = conn.query_row(
            "SELECT MAX(started_at) FROM graph_runs WHERE graph_id = ?1",
            params![graph_id],
            |row| row.get(0),
        )?;
        let completed: Option<i64> =
            conn.query_row(LATEST_GRAPH_RUN_COMPLETED_SQL, params![graph_id], |row| {
                row.get(0)
            })?;
        let latest = started.into_iter().chain(completed).max();
        latest.map(from_timestamp).transpose().map_err(Into::into)
    }

    pub fn list_graph_runs_for_spec(&self, spec_id: &str) -> Result<Vec<GraphNodeRun>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        // `started_at` has second granularity: `rowid` breaks ties in
        // insertion order so "last" is deterministically the latest row.
        let mut stmt = conn.prepare(
            "SELECT id, graph_id, spec_id, node_id, status, input, output, started_at, completed_at, iteration, pid, boot_id, session_id, executed_platform, executed_model
             FROM graph_runs WHERE spec_id = ?1 ORDER BY started_at ASC, iteration ASC, rowid ASC",
        )?;
        let rows = stmt.query_map(params![spec_id], map_graph_run_row)?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// All node runs recorded against `graph_id`, regardless of whether the
    /// spec they belong to is bound (`graph_specs.graph_id`) or was picked up
    /// live from a queue (queue members always keep `graph_id: None` on their
    /// own row — see `GraphEngine::run_graph`). `graph_runs.graph_id` is set on
    /// every insert either way, so this is the only reliable way to find a
    /// queue-driven graph's current/recent activity without a queue id in hand.
    pub fn list_graph_runs_for_graph(&self, graph_id: &str) -> Result<Vec<GraphNodeRun>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT id, graph_id, spec_id, node_id, status, input, output, started_at, completed_at, iteration, pid, boot_id, session_id, executed_platform, executed_model
             FROM graph_runs WHERE graph_id = ?1 ORDER BY started_at ASC, iteration ASC, rowid ASC",
        )?;
        let rows = stmt.query_map(params![graph_id], map_graph_run_row)?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Page through a graph's node runs, most-recent-first, optionally
    /// narrowed to one spec and/or one node — the query a failure
    /// investigation needs (`graph`): find what ran, in what
    /// order, without knowing a node id ahead of time. Unlike
    /// [`Self::list_graph_runs_for_graph`] (oldest-first, unbounded — built for
    /// the engine replaying a whole run), this is bounded by `limit`/`offset`
    /// so a graph with hundreds of runs stays a usable response.
    ///
    /// `graph_id` alone rides `idx_graph_runs_graph_started(graph_id,
    /// started_at DESC)` directly, matching this query's default order.
    /// Adding `spec_id`/`node_id` applies as a residual filter on top of that
    /// same index scan — both columns already carry their own index
    /// (`idx_graph_runs_spec_started`, `idx_graph_runs_node_iteration`) for
    /// other call sites, but the scan here is bounded by `graph_id` first
    /// either way, so no additional composite index is needed.
    pub fn list_graph_node_runs(
        &self,
        graph_id: &str,
        spec_id: Option<&str>,
        node_id: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<GraphNodeRun>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;

        let mut sql = String::from(
            "SELECT id, graph_id, spec_id, node_id, status, input, output, started_at, completed_at, iteration, pid, boot_id, session_id, executed_platform, executed_model
             FROM graph_runs WHERE graph_id = ?",
        );
        let mut query_params: Vec<&dyn rusqlite::ToSql> = vec![&graph_id];
        if let Some(spec_id) = spec_id.as_ref() {
            sql.push_str(" AND spec_id = ?");
            query_params.push(spec_id);
        }
        if let Some(node_id) = node_id.as_ref() {
            sql.push_str(" AND node_id = ?");
            query_params.push(node_id);
        }
        sql.push_str(" ORDER BY started_at DESC, iteration DESC, rowid DESC LIMIT ? OFFSET ?");
        query_params.push(&limit);
        query_params.push(&offset);

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(query_params.as_slice(), map_graph_run_row)?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    pub fn count_graph_node_runs_filtered(
        &self,
        graph_id: &str,
        spec_id: Option<&str>,
        node_id: Option<&str>,
    ) -> Result<i64> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;

        let mut sql = String::from("SELECT COUNT(*) FROM graph_runs WHERE graph_id = ?");
        let mut query_params: Vec<&dyn rusqlite::ToSql> = vec![&graph_id];
        if let Some(spec_id) = spec_id.as_ref() {
            sql.push_str(" AND spec_id = ?");
            query_params.push(spec_id);
        }
        if let Some(node_id) = node_id.as_ref() {
            sql.push_str(" AND node_id = ?");
            query_params.push(node_id);
        }

        conn.query_row(&sql, query_params.as_slice(), |row| row.get(0))
            .map_err(Into::into)
    }

    pub fn get_graph_run(&self, run_id: &str) -> Result<Option<GraphNodeRun>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT id, graph_id, spec_id, node_id, status, input, output, started_at, completed_at, iteration, pid, boot_id, session_id, executed_platform, executed_model
             FROM graph_runs WHERE id = ?1",
        )?;

        stmt.query_row(params![run_id], map_graph_run_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn get_active_graph_run_for_node(&self, node_id: &str) -> Result<Option<GraphNodeRun>> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt = conn.prepare(
            "SELECT id, graph_id, spec_id, node_id, status, input, output, started_at, completed_at, iteration, pid, boot_id, session_id, executed_platform, executed_model
             FROM graph_runs
             WHERE node_id = ?1 AND status IN ('running', 'waiting')
             ORDER BY started_at DESC, rowid DESC
             LIMIT 1",
        )?;

        stmt.query_row(params![node_id], map_graph_run_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn update_graph_run_result(
        &self,
        run_id: &str,
        status: GraphRunStatus,
        output: Option<&Value>,
        completed_at: Option<DateTime<Utc>>,
    ) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_runs
             SET status = ?1,
                 output = COALESCE(?2, output),
                 completed_at = COALESCE(?3, completed_at),
                 pid = NULL
             WHERE id = ?4",
            params![
                status.as_str(),
                output.map(serde_json::to_string).transpose()?,
                completed_at.map(|value| value.timestamp()),
                run_id,
            ],
        )?;
        // A terminal run holds no mutex: release its leases (and drop its
        // queue entry) in the same locked write, so no waiter can observe the
        // run ended but the resource still held.
        let terminal = !matches!(status, GraphRunStatus::Running | GraphRunStatus::Waiting);
        if terminal && rows > 0 {
            Self::release_mutexes_locked(&conn, run_id)?;
        }
        drop(conn);
        if terminal && rows > 0 {
            self.notify_mutex_waiters();
        }
        // A filed verdict wakes `VerdictWatch::verdict_filed` waiters at
        // once instead of on their next poll. Only `Pass`/`Fail` carry a
        // verdict; `Interrupted` (operator stop) and `Error` do not.
        if rows > 0 && matches!(status, GraphRunStatus::Pass | GraphRunStatus::Fail) {
            self.notify_verdict_waiters();
        }
        Ok(rows > 0)
    }

    /// Mark a running (or mutex-waiting) node run as interrupted by an
    /// operator. Does NOT kill the process — the caller is responsible for
    /// termination. Releases the run's mutex leases, if any.
    pub fn interrupt_graph_run(&self, run_id: &str, reason: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_runs
             SET status = ?1,
                 output = ?2,
                 completed_at = ?3,
                 pid = NULL
             WHERE id = ?4 AND status IN ('running', 'waiting')",
            params![
                GraphRunStatus::Interrupted.as_str(),
                serde_json::to_string(&serde_json::json!({
                    "interrupted": true,
                    "reason": reason
                }))?,
                chrono::Utc::now().timestamp(),
                run_id,
            ],
        )?;
        if rows > 0 {
            Self::release_mutexes_locked(&conn, run_id)?;
        }
        drop(conn);
        if rows > 0 {
            self.notify_mutex_waiters();
        }
        Ok(rows > 0)
    }

    /// CB31: flag every run of `node_ids` under `spec_id` at `iteration` as
    /// `paused_through` — the node(s) finalized with their own verdict while a
    /// wait-for-completion `graph_control` was pending. A single node has one such
    /// row; an ensemble step has one per member plus its join. The flag tells
    /// [`Self::last_spec_node_run_was_operator_paused`] that `graph_control`
    /// re-executing this cursor must reuse the same iteration number rather
    /// than spend a fresh one. Returns the number of rows flagged.
    pub fn mark_spec_node_runs_paused_through(
        &self,
        spec_id: &str,
        node_ids: &[String],
        iteration: i64,
    ) -> Result<usize> {
        if node_ids.is_empty() {
            return Ok(0);
        }
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let placeholders = vec!["?"; node_ids.len()].join(",");
        let sql = format!(
            "UPDATE graph_runs SET paused_through = 1
             WHERE spec_id = ?1 AND iteration = ?2 AND node_id IN ({placeholders})"
        );
        let mut sql_params: Vec<Box<dyn rusqlite::ToSql>> =
            vec![Box::new(spec_id.to_string()), Box::new(iteration)];
        for id in node_ids {
            sql_params.push(Box::new(id.clone()));
        }
        let refs: Vec<&dyn rusqlite::ToSql> = sql_params.iter().map(|b| b.as_ref()).collect();
        let rows = conn.execute(&sql, refs.as_slice())?;
        Ok(rows)
    }

    /// CB31: whether the most recent run among `node_ids` under `spec_id` was
    /// ended by an operator rather than by the node's own work — recorded
    /// `Interrupted` (explicit `graph_control(interrupt: true)`), or finalized
    /// with its own verdict while a wait-for-completion pause was pending
    /// (`paused_through`). The engine consults this before incrementing the
    /// per-node iteration counter on a resumed dispatch: an operator pause or
    /// interrupt is not a node attempt and must not consume one of the node's
    /// `DEFAULT_MAX_ITERATIONS_PER_NODE`.
    pub fn last_spec_node_run_was_operator_paused(
        &self,
        spec_id: &str,
        node_ids: &[String],
    ) -> Result<bool> {
        if node_ids.is_empty() {
            return Ok(false);
        }
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let placeholders = vec!["?"; node_ids.len()].join(",");
        let sql = format!(
            "SELECT status, paused_through FROM graph_runs
             WHERE spec_id = ?1 AND node_id IN ({placeholders})
             ORDER BY started_at DESC, rowid DESC LIMIT 1"
        );
        let mut sql_params: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(spec_id.to_string())];
        for id in node_ids {
            sql_params.push(Box::new(id.clone()));
        }
        let refs: Vec<&dyn rusqlite::ToSql> = sql_params.iter().map(|b| b.as_ref()).collect();
        let row = conn
            .query_row(&sql, refs.as_slice(), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })
            .optional()?;
        Ok(match row {
            Some((status, paused_through)) => {
                GraphRunStatus::from_str(&status) == GraphRunStatus::Interrupted
                    || paused_through != 0
            }
            None => false,
        })
    }

    /// CT3: append one live-output chunk for a running check node. Called
    /// from the engine's stdout/stderr reader tasks; `stream` must be
    /// `stdout` or `stderr` (enforced by the table CHECK constraint).
    pub fn append_graph_run_output(&self, run_id: &str, stream: &str, chunk: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "INSERT INTO graph_run_output (run_id, stream, chunk) VALUES (?1, ?2, ?3)",
            params![run_id, stream, chunk],
        )?;
        Ok(())
    }

    /// CT3: live tail for the tail dialog. Reads each stream's chunks
    /// newest-first and stops once it has [`TAIL_MAX_BYTES`] of that stream,
    /// so a node that has emitted gigabytes still costs only a few dozen row
    /// reads per poll (NFR: following a very chatty node must not block the
    /// TUI or consume unbounded memory). Keeps the last `max_lines` lines of
    /// each stream; when neither stream has any chunks (after completion when
    /// only the snapshot remains, or a zero-output hang) falls back to the
    /// `graph_runs.stdout_tail`/`stderr_tail` snapshot columns.
    pub fn get_graph_run_tail(&self, run_id: &str, max_lines: usize) -> Result<(String, String)> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;

        // Pull one stream's trailing chunks in reverse insertion order,
        // stopping as soon as we hold enough bytes to satisfy the byte cap
        // that `take_last_bytes` would apply anyway. Bounds the scan to
        // O(TAIL_MAX_BYTES) regardless of how much total output exists.
        let read_stream_tail = |stream: &str| -> Result<(String, bool)> {
            let mut stmt = conn.prepare(
                "SELECT chunk FROM graph_run_output
                 WHERE run_id = ?1 AND stream = ?2
                 ORDER BY id DESC",
            )?;
            let mut rows = stmt.query(params![run_id, stream])?;
            let mut parts: Vec<String> = Vec::new();
            let mut bytes = 0usize;
            let mut any = false;
            while let Some(row) = rows.next()? {
                any = true;
                let chunk: String = row.get(0)?;
                bytes += chunk.len();
                parts.push(chunk);
                if bytes >= TAIL_MAX_BYTES {
                    break;
                }
            }
            parts.reverse();
            Ok((parts.concat(), any))
        };

        let (stdout_buf, any_stdout) = read_stream_tail("stdout")?;
        let (stderr_buf, any_stderr) = read_stream_tail("stderr")?;

        if !any_stdout && !any_stderr {
            let (snap_out, snap_err): (Option<String>, Option<String>) = conn
                .query_row(
                    "SELECT stdout_tail, stderr_tail FROM graph_runs WHERE id = ?1",
                    params![run_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap_or((None, None));
            return Ok((
                take_last_lines(snap_out.as_deref().unwrap_or(""), max_lines),
                take_last_lines(snap_err.as_deref().unwrap_or(""), max_lines),
            ));
        }
        Ok((
            take_last_lines(take_last_bytes(&stdout_buf), max_lines),
            take_last_lines(take_last_bytes(&stderr_buf), max_lines),
        ))
    }

    /// CT28: terminal bookkeeping for a run's live output, in one write
    /// transaction: cache the truncated per-stream tails on the run row (the
    /// post-completion fallback `get_graph_run_tail` already reads), then
    /// delete the run's `graph_run_output` chunks so the table never grows
    /// without bound. Supersedes `set_graph_run_tail_snapshot` for engine
    /// completion paths.
    pub fn finish_graph_run_output(
        &self,
        run_id: &str,
        stdout_tail: Option<&str>,
        stderr_tail: Option<&str>,
    ) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE graph_runs SET stdout_tail = ?1, stderr_tail = ?2 WHERE id = ?3",
            params![stdout_tail, stderr_tail, run_id],
        )?;
        tx.execute(
            "DELETE FROM graph_run_output WHERE run_id = ?1",
            params![run_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// CT28: raw `graph_run_output` row count for a run. Exists so engine
    /// tests can assert that completion paths actually deleted the chunks
    /// (`get_graph_run_tail` cannot tell: it serves the same text from the
    /// snapshot fallback whether or not the rows are gone).
    #[cfg(test)]
    pub(crate) fn count_graph_run_output_chunks(&self, run_id: &str) -> Result<i64> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM graph_run_output WHERE run_id = ?1",
            params![run_id],
            |row| row.get(0),
        )?;
        Ok(count)
    }

    /// CT28: delete live-output chunks whose run has finished — leftovers from
    /// a crash, since completion paths delete their own chunks. Returns the
    /// number of chunk rows removed.
    pub fn delete_graph_run_output_for_non_running(&self) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "DELETE FROM graph_run_output WHERE run_id IN (SELECT id FROM graph_runs WHERE status <> 'running')",
            [],
        )?;
        Ok(rows)
    }

    /// CT3: cache the final truncated per-stream tails on the run row at
    /// completion, so the dialog can show post-completion output without
    /// scanning the chunk table. Kept for its DB test.
    #[allow(dead_code)]
    pub fn set_graph_run_tail_snapshot(
        &self,
        run_id: &str,
        stdout_tail: Option<&str>,
        stderr_tail: Option<&str>,
    ) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "UPDATE graph_runs SET stdout_tail = ?1, stderr_tail = ?2 WHERE id = ?3",
            params![stdout_tail, stderr_tail, run_id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod last_run_info_tests {
    use super::*;
    use crate::domain::graphs::{
        Graph, GraphNode, GraphNodeKind, GraphNodeRun, GraphRunStatus, GraphSpec, GraphSpecStatus,
        GraphStatus,
    };
    use chrono::{Duration, Utc};
    use tempfile::tempdir;

    fn graph(id: &str) -> Graph {
        Graph {
            trigger_prompt: None,
            id: id.to_string(),
            name: id.to_string(),
            description: None,
            workdir: "/tmp".to_string(),
            status: GraphStatus::Draft,
            trigger: None,
            created_at: Utc::now(),
            started_at: None,
            completed_at: None,
            autorun_at: None,
            auto_continue_at: None,
            auto_continue_action: None,
            active_run_queue_id: None,
            hooks: std::collections::BTreeMap::new(),
            archived: false,
            paused_by_reconciliation: false,
            infra_node_id: None,
            allow_dirty_start: false,
            approval_mode: crate::domain::graphs::ApprovalMode::Gate,
            require_spec_type: false,
            spec_review_mode: Default::default(),
            enabled: true,
            enable_at: None,
            expires_at: None,
        }
    }

    fn seed_spec_and_node(db: &Database) {
        db.insert_graph_spec(&GraphSpec {
            intent: None,
            id: "s".to_string(),
            graph_id: Some("g".to_string()),
            name: "s".to_string(),
            description: None,
            position: 0,
            parallelizable: false,
            status: GraphSpecStatus::Pending,
            started_at: None,
            completed_at: None,
            spec_start_head: None,
            spec_start_dirty: None,
            spec_end_dirty: None,
            spec_end_dirty_paths: None,
            spec_committed_head: None,
            workdir: None,
            completed_via: None,
            completed_via_reason: None,
            completed_via_at: None,
            spec_type: None,
            spec_scope: None,
            spec_code: None,
            review_state: crate::domain::graphs::SpecReviewState::Approved,
            review_findings: None,
            created_by_session: None,
        })
        .unwrap();
        db.insert_graph_node(&GraphNode {
            id: "n".to_string(),
            spec_id: Some("s".to_string()),
            graph_id: None,
            name: "n".to_string(),
            kind: GraphNodeKind::Agent,
            config: serde_json::json!({}),
            position: 0,
            created_at: Utc::now(),
        })
        .unwrap();
    }

    #[test]
    fn list_graph_last_run_info_uses_newest_run_any_source() {
        let dir = tempdir().unwrap();
        let db = Database::new(&dir.path().join("t.db")).unwrap();
        db.insert_graph(&graph("g")).unwrap();
        seed_spec_and_node(&db);
        let t1 = Utc::now();
        let t2 = t1 + Duration::seconds(5);
        db.insert_graph_run(&GraphNodeRun {
            id: "r1".to_string(),
            graph_id: "g".to_string(),
            spec_id: "s".to_string(),
            node_id: "n".to_string(),
            status: GraphRunStatus::Fail,
            input: None,
            output: None,
            started_at: t1,
            completed_at: Some(t1),
            iteration: 1,
            pid: None,
            boot_id: None,
            session_id: None,
            executed_platform: None,
            executed_model: None,
        })
        .unwrap();
        db.insert_graph_run(&GraphNodeRun {
            id: "r2".to_string(),
            graph_id: "g".to_string(),
            spec_id: "s".to_string(),
            node_id: "n".to_string(),
            status: GraphRunStatus::Pass,
            input: None,
            output: None,
            started_at: t2,
            completed_at: Some(t2),
            iteration: 2,
            pid: None,
            boot_id: None,
            session_id: None,
            executed_platform: None,
            executed_model: None,
        })
        .unwrap();

        let info = db.list_graph_last_run_info().unwrap();
        assert_eq!(info.len(), 1);
        assert_eq!(info[0].0, "g");
        assert_eq!(info[0].1.timestamp(), t2.timestamp());
        assert!(info[0].2, "newest run should determine last_run_ok");
    }

    #[test]
    fn list_graph_last_run_info_breaks_same_second_ties_by_iteration() {
        // Node runs persist second-precision timestamps, so two nodes in one
        // dispatch tie: the higher iteration (later node) must win, not an
        // arbitrary tied row.
        let dir = tempdir().unwrap();
        let db = Database::new(&dir.path().join("t.db")).unwrap();
        db.insert_graph(&graph("g")).unwrap();
        seed_spec_and_node(&db);
        let at = Utc::now();
        for (id, iteration, status) in [
            ("r1", 1, GraphRunStatus::Fail),
            ("r2", 2, GraphRunStatus::Pass),
        ] {
            db.insert_graph_run(&GraphNodeRun {
                id: id.to_string(),
                graph_id: "g".to_string(),
                spec_id: "s".to_string(),
                node_id: "n".to_string(),
                status,
                input: None,
                output: None,
                started_at: at,
                completed_at: Some(at),
                iteration,
                pid: None,
                boot_id: None,
                session_id: None,
                executed_platform: None,
                executed_model: None,
            })
            .unwrap();
        }

        let info = db.list_graph_last_run_info().unwrap();
        assert_eq!(info.len(), 1);
        assert!(info[0].2, "tied newest run (higher iteration) is a pass");
    }
}

#[cfg(test)]
mod metrics_tests {
    use super::super::metrics::GRAPH_METRICS_SQL;
    use super::super::*;
    use crate::domain::graphs::{
        Graph, GraphNode, GraphNodeKind, GraphNodeRun, GraphRunStatus, GraphSpec, GraphSpecStatus,
        GraphStatus,
    };
    use chrono::{Duration, Utc};
    use tempfile::tempdir;

    fn graph(id: &str, name: &str) -> Graph {
        Graph {
            trigger_prompt: None,
            id: id.to_string(),
            name: name.to_string(),
            description: None,
            workdir: "/tmp".to_string(),
            status: GraphStatus::Draft,
            trigger: None,
            created_at: Utc::now(),
            started_at: None,
            completed_at: None,
            autorun_at: None,
            auto_continue_at: None,
            auto_continue_action: None,
            active_run_queue_id: None,
            hooks: std::collections::BTreeMap::new(),
            archived: false,
            paused_by_reconciliation: false,
            infra_node_id: None,
            allow_dirty_start: false,
            approval_mode: crate::domain::graphs::ApprovalMode::Gate,
            require_spec_type: false,
            spec_review_mode: Default::default(),
            enabled: true,
            enable_at: None,
            expires_at: None,
        }
    }

    fn seed(db: &Database, graph_id: &str, spec_id: &str, node_id: &str) {
        db.insert_graph_spec(&GraphSpec {
            intent: None,
            id: spec_id.to_string(),
            graph_id: Some(graph_id.to_string()),
            name: spec_id.to_string(),
            description: None,
            position: 0,
            parallelizable: false,
            status: GraphSpecStatus::Pending,
            started_at: None,
            completed_at: None,
            spec_start_head: None,
            spec_start_dirty: None,
            spec_end_dirty: None,
            spec_end_dirty_paths: None,
            spec_committed_head: None,
            workdir: None,
            completed_via: None,
            completed_via_reason: None,
            completed_via_at: None,
            spec_type: None,
            spec_scope: None,
            spec_code: None,
            review_state: crate::domain::graphs::SpecReviewState::Approved,
            review_findings: None,
            created_by_session: None,
        })
        .unwrap();
        db.insert_graph_node(&GraphNode {
            id: node_id.to_string(),
            spec_id: Some(spec_id.to_string()),
            graph_id: None,
            name: node_id.to_string(),
            kind: GraphNodeKind::Agent,
            config: serde_json::json!({}),
            position: 0,
            created_at: Utc::now(),
        })
        .unwrap();
    }

    #[derive(Clone, Copy)]
    struct RunSeed<'a> {
        id: &'a str,
        graph_id: &'a str,
        spec_id: &'a str,
        node_id: &'a str,
        status: GraphRunStatus,
        started_at: chrono::DateTime<Utc>,
        completed_at: Option<chrono::DateTime<Utc>>,
        platform: Option<&'a str>,
        model: Option<&'a str>,
    }

    fn insert_run(db: &Database, s: RunSeed<'_>) {
        db.insert_graph_run(&GraphNodeRun {
            id: s.id.to_string(),
            graph_id: s.graph_id.to_string(),
            spec_id: s.spec_id.to_string(),
            node_id: s.node_id.to_string(),
            status: s.status,
            input: Some(serde_json::json!({"big":"input"})),
            output: Some(serde_json::json!({"big":"output"})),
            started_at: s.started_at,
            completed_at: s.completed_at,
            iteration: 1,
            pid: None,
            boot_id: None,
            session_id: None,
            executed_platform: s.platform.map(str::to_string),
            executed_model: s.model.map(str::to_string),
        })
        .unwrap();
    }

    #[test]
    fn graph_metrics_sql_has_no_input_output() {
        let upper = GRAPH_METRICS_SQL.to_uppercase();
        assert!(!upper.contains("INPUT"));
        assert!(!upper.contains("OUTPUT"));
        assert!(upper.contains("GRAPH_ID"));
        assert!(upper.contains("EXECUTED_PLATFORM"));
    }

    #[test]
    fn list_graph_metrics_rows_window_and_graph_filter() {
        let dir = tempdir().unwrap();
        let db = Database::new(&dir.path().join("t.db")).unwrap();
        db.insert_graph(&graph("g1", "G1")).unwrap();
        db.insert_graph(&graph("g2", "G2")).unwrap();
        seed(&db, "g1", "s1", "n1");
        seed(&db, "g2", "s2", "n2");

        let now = Utc::now();
        let in_window = now - Duration::hours(1);
        let old = now - Duration::days(30);

        insert_run(
            &db,
            RunSeed {
                id: "r1",
                graph_id: "g1",
                spec_id: "s1",
                node_id: "n1",
                status: GraphRunStatus::Pass,
                started_at: in_window,
                completed_at: Some(in_window + Duration::seconds(5)),
                platform: Some("opencode"),
                model: Some("m1"),
            },
        );
        insert_run(
            &db,
            RunSeed {
                id: "r2",
                graph_id: "g2",
                spec_id: "s2",
                node_id: "n2",
                status: GraphRunStatus::Fail,
                started_at: in_window,
                completed_at: Some(in_window + Duration::seconds(3)),
                platform: Some("claude"),
                model: Some("m2"),
            },
        );
        insert_run(
            &db,
            RunSeed {
                id: "r_old",
                graph_id: "g1",
                spec_id: "s1",
                node_id: "n1",
                status: GraphRunStatus::Pass,
                started_at: old,
                completed_at: Some(old + Duration::seconds(1)),
                platform: None,
                model: None,
            },
        );

        let since = (now - Duration::days(7)).timestamp();
        let until = (now + Duration::seconds(1)).timestamp();
        let all = db.list_graph_metrics_rows(since, until, None).unwrap();
        assert_eq!(all.len(), 2, "old run excluded by window");

        let g1_only = db
            .list_graph_metrics_rows(since, until, Some("g1"))
            .unwrap();
        assert_eq!(g1_only.len(), 1);
        assert_eq!(g1_only[0].graph_id, "g1");
    }

    #[test]
    fn list_graph_metrics_rows_seeded_statuses_sum_to_runs() {
        let dir = tempdir().unwrap();
        let db = Database::new(&dir.path().join("t.db")).unwrap();
        db.insert_graph(&graph("g1", "G1")).unwrap();
        seed(&db, "g1", "s1", "n1");
        let now = Utc::now();
        let t = now - Duration::minutes(10);
        let cases = [
            ("p", GraphRunStatus::Pass, Some(t + Duration::seconds(10))),
            ("f", GraphRunStatus::Fail, Some(t + Duration::seconds(10))),
            (
                "i",
                GraphRunStatus::Interrupted,
                Some(t + Duration::seconds(10)),
            ),
            ("w", GraphRunStatus::Waiting, None),
            ("e", GraphRunStatus::Error, Some(t + Duration::seconds(10))),
            ("r", GraphRunStatus::Running, None),
        ];
        for (id, status, completed) in cases {
            insert_run(
                &db,
                RunSeed {
                    id,
                    graph_id: "g1",
                    spec_id: "s1",
                    node_id: "n1",
                    status,
                    started_at: t,
                    completed_at: completed,
                    platform: None,
                    model: None,
                },
            );
        }
        // unknown legacy status written directly
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO graph_runs (id, graph_id, spec_id, node_id, status, started_at, iteration) VALUES ('legacy','g1','s1','n1','bogus',?1,1)",
                rusqlite::params![t.timestamp()],
            )
            .unwrap();
        }

        let rows = db
            .list_graph_metrics_rows(
                (now - Duration::days(1)).timestamp(),
                (now + Duration::seconds(1)).timestamp(),
                None,
            )
            .unwrap();
        assert_eq!(rows.len(), 7);

        use std::collections::HashMap;
        let mut names = HashMap::new();
        names.insert("g1".to_string(), "G1".to_string());
        let groups = crate::daemon::handler_run_history::aggregate_graph_metrics(
            &rows,
            "graph",
            &names,
            &HashMap::new(),
        );
        let g = &groups[0];
        let runs = g["runs"].as_u64().unwrap();
        let sum = g["passed"].as_u64().unwrap()
            + g["failed"].as_u64().unwrap()
            + g["interrupted"].as_u64().unwrap()
            + g["waiting"].as_u64().unwrap()
            + g["error"].as_u64().unwrap()
            + g["running"].as_u64().unwrap();
        assert_eq!(runs, sum);
        assert_eq!(g["running"].as_u64().unwrap(), 2); // running + legacy
    }

    #[test]
    fn list_graph_metrics_rows_grouping_by_each_key() {
        let dir = tempdir().unwrap();
        let db = Database::new(&dir.path().join("t.db")).unwrap();
        db.insert_graph(&graph("g1", "Alpha")).unwrap();
        db.insert_graph(&graph("g2", "Beta")).unwrap();
        seed(&db, "g1", "s1", "n1");
        seed(&db, "g2", "s2", "n2");
        let now = Utc::now();
        let t = now - Duration::minutes(5);
        insert_run(
            &db,
            RunSeed {
                id: "r1",
                graph_id: "g1",
                spec_id: "s1",
                node_id: "n1",
                status: GraphRunStatus::Pass,
                started_at: t,
                completed_at: Some(t + Duration::seconds(10)),
                platform: Some("opencode"),
                model: Some("m1"),
            },
        );
        insert_run(
            &db,
            RunSeed {
                id: "r2",
                graph_id: "g2",
                spec_id: "s2",
                node_id: "n2",
                status: GraphRunStatus::Fail,
                started_at: t,
                completed_at: Some(t + Duration::seconds(20)),
                platform: Some("claude"),
                model: Some("m2"),
            },
        );
        let rows = db
            .list_graph_metrics_rows(
                (now - Duration::hours(1)).timestamp(),
                (now + Duration::seconds(1)).timestamp(),
                None,
            )
            .unwrap();
        let mut graph_names = std::collections::HashMap::new();
        graph_names.insert("g1".to_string(), "Alpha".to_string());
        graph_names.insert("g2".to_string(), "Beta".to_string());
        let mut node_names = std::collections::HashMap::new();
        node_names.insert("n1".to_string(), "N1".to_string());
        node_names.insert("n2".to_string(), "N2".to_string());

        let by_graph = crate::daemon::handler_run_history::aggregate_graph_metrics(
            &rows,
            "graph",
            &graph_names,
            &node_names,
        );
        assert_eq!(by_graph.len(), 2);
        let by_node = crate::daemon::handler_run_history::aggregate_graph_metrics(
            &rows,
            "node",
            &graph_names,
            &node_names,
        );
        assert!(by_node.iter().any(|g| g["key"] == "Alpha/N1"));
        assert!(by_node.iter().any(|g| g["key"] == "Beta/N2"));
        let by_model = crate::daemon::handler_run_history::aggregate_graph_metrics(
            &rows,
            "model",
            &graph_names,
            &node_names,
        );
        assert!(by_model.iter().any(|g| g["key"] == "opencode/m1"));
        assert!(by_model.iter().any(|g| g["key"] == "claude/m2"));
    }
}
