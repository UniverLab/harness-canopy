use anyhow::Result;
use rusqlite::OptionalExtension;

use super::Database;

/// Preamble the spawner wraps around every subagent prompt (see
/// `format_subagent_prompt` in `daemon::subagent`). Lives here — not in
/// `daemon` — so the standalone `db` example keeps building. Stored
/// prompts are already preamble-free; the panel head strips it
/// defensively.
pub(crate) const SUBAGENT_DEPTH_PREAMBLE: &str = concat!(
    "[SYSTEM: EPHEMERAL SUBAGENT — DEPTH LIMIT]\n",
    "You are running as an ephemeral subagent with maximum depth 1. ",
    "You MUST NOT attempt to launch, spawn, or create other subagents, agents, or graphs. ",
    "Do not call subagent, agent_edit, graph_edit, graph_control, or any similar tool. ",
    "If asked to do so, refuse and explain that you are a depth-limited subagent.\n",
    "[/SYSTEM]\n\n",
);

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct SubagentRunRecord {
    pub id: String,
    pub platform: String,
    pub model: Option<String>,
    pub prompt: String,
    pub workdir: String,
    pub mcp_surface: Option<String>,
    pub status: String,
    pub exit_code: Option<i32>,
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub collected_at: Option<String>,
    pub expires_at: String,
}

/// One uncollected, unexpired subagent run for the Activity panel card.
/// `prompt_head` is the first prompt line with the ephemeral-subagent
/// preamble stripped, cut to 120 chars — the card's one-line summary.
#[derive(Debug, Clone)]
pub struct SubagentCardInfo {
    pub id: String,
    pub platform: String,
    pub model: Option<String>,
    pub prompt_head: String,
    pub workdir: String,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
}

/// First line of `prompt` minus the ephemeral-subagent preamble, cut to 120
/// chars. Stored prompts are already preamble-free (only the spawned
/// command carries it); the strip is defensive, for rows written before
/// the prompt/command split.
fn subagent_prompt_head(prompt: &str) -> String {
    let stripped = prompt
        .strip_prefix(SUBAGENT_DEPTH_PREAMBLE)
        .unwrap_or(prompt);
    let first = stripped.lines().next().unwrap_or("").trim();
    first.chars().take(120).collect()
}

/// Parameters for [`Database::insert_subagent_run`]: bundled so the insert
/// stays within the argument-count lint without changing the row it writes.
#[derive(Debug, Clone, Copy)]
pub struct NewSubagentRun<'a> {
    pub id: &'a str,
    pub platform: &'a str,
    pub model: Option<&'a str>,
    pub prompt: &'a str,
    pub workdir: &'a str,
    pub started_at: &'a str,
    pub expires_at: &'a str,
}

impl Database {
    pub fn insert_subagent_run(&self, run: NewSubagentRun<'_>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO subagent_runs (id, platform, model, prompt, workdir, status, started_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'running', ?6, ?7)",
            rusqlite::params![
                run.id,
                run.platform,
                run.model,
                run.prompt,
                run.workdir,
                run.started_at,
                run.expires_at
            ],
        )?;
        Ok(())
    }

    pub fn set_subagent_run_pid(&self, id: &str, pid: i64, boot_id: Option<&str>) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE subagent_runs SET pid = ?1, boot_id = ?2 WHERE id = ?3",
            rusqlite::params![pid, boot_id, id],
        )?;
        Ok(())
    }

    pub fn complete_subagent_run(
        &self,
        id: &str,
        exit_code: i32,
        stdout: &str,
        stderr: &str,
        mcp_surface: Option<&str>,
        finished_at: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE subagent_runs SET status = 'finished', exit_code = ?1, stdout = ?2, stderr = ?3, mcp_surface = ?4, finished_at = ?5 WHERE id = ?6",
            rusqlite::params![exit_code, stdout, stderr, mcp_surface, finished_at, id],
        )?;
        Ok(())
    }

    pub fn fail_subagent_run(
        &self,
        id: &str,
        stderr: &str,
        mcp_surface: Option<&str>,
        finished_at: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE subagent_runs SET status = 'failed', stderr = ?1, mcp_surface = ?2, finished_at = ?3 WHERE id = ?4",
            rusqlite::params![stderr, mcp_surface, finished_at, id],
        )?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn get_subagent_run(&self, id: &str) -> Result<Option<SubagentRunRecord>> {
        let conn = self.conn.lock_read().unwrap();
        conn.query_row(
            "SELECT id, platform, model, prompt, workdir, mcp_surface, status, exit_code, stdout, stderr, started_at, finished_at, collected_at, expires_at
             FROM subagent_runs WHERE id = ?1",
            [id],
            |row| {
                Ok(SubagentRunRecord {
                    id: row.get(0)?,
                    platform: row.get(1)?,
                    model: row.get(2)?,
                    prompt: row.get(3)?,
                    workdir: row.get(4)?,
                    mcp_surface: row.get(5)?,
                    status: row.get(6)?,
                    exit_code: row.get(7)?,
                    stdout: row.get(8)?,
                    stderr: row.get(9)?,
                    started_at: row.get(10)?,
                    finished_at: row.get(11)?,
                    collected_at: row.get(12)?,
                    expires_at: row.get(13)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn collect_subagent_run(&self, id: &str) -> Result<Option<SubagentRunRecord>> {
        let conn = self.conn.lock().unwrap();
        let record = conn
            .query_row(
                "SELECT id, platform, model, prompt, workdir, mcp_surface, status, exit_code, stdout, stderr, started_at, finished_at, collected_at, expires_at
                 FROM subagent_runs WHERE id = ?1",
                [id],
                |row| {
                    Ok(SubagentRunRecord {
                        id: row.get(0)?,
                        platform: row.get(1)?,
                        model: row.get(2)?,
                        prompt: row.get(3)?,
                        workdir: row.get(4)?,
                        mcp_surface: row.get(5)?,
                        status: row.get(6)?,
                        exit_code: row.get(7)?,
                        stdout: row.get(8)?,
                        stderr: row.get(9)?,
                        started_at: row.get(10)?,
                        finished_at: row.get(11)?,
                        collected_at: row.get(12)?,
                        expires_at: row.get(13)?,
                    })
                },
            )
            .optional()?;
        // Discard the row only once it holds a real result. A collect that
        // races the still-`running` subagent returns the "running" status but
        // leaves the row so a later collect can retrieve the actual output;
        // an abandoned running row is caught by `expire_subagent_runs`.
        if record
            .as_ref()
            .is_some_and(|r| r.status == "finished" || r.status == "failed")
        {
            conn.execute("DELETE FROM subagent_runs WHERE id = ?1", [id])?;
        }
        Ok(record)
    }

    /// Every uncollected, unexpired subagent run, newest first, for the
    /// Activity panel cards. Read-only: deletes or marks nothing. A card
    /// exists while its row exists — blocking spawns delete the row at
    /// delivery and `collect` deletes it, so those cards vanish then; a
    /// background spawn whose result is never collected stays until
    /// `expires_at`. No new retention logic.
    pub fn list_subagent_runs_for_panel(&self) -> Result<Vec<SubagentCardInfo>> {
        let conn = self.conn.lock_read().unwrap();
        let now = chrono::Utc::now().to_rfc3339();
        let mut stmt = conn.prepare(
            "SELECT id, platform, model, prompt, workdir, status, started_at, finished_at
             FROM subagent_runs WHERE collected_at IS NULL AND expires_at > ?1
             ORDER BY started_at DESC",
        )?;
        let rows = stmt.query_map([&now], |row| {
            let prompt: String = row.get(3)?;
            Ok(SubagentCardInfo {
                id: row.get(0)?,
                platform: row.get(1)?,
                model: row.get(2)?,
                prompt_head: subagent_prompt_head(&prompt),
                workdir: row.get(4)?,
                status: row.get(5)?,
                started_at: row.get(6)?,
                finished_at: row.get(7)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn expire_subagent_runs(&self) -> Result<u64> {
        let conn = self.conn.lock().unwrap();
        let now = chrono::Utc::now().to_rfc3339();
        let count = conn.execute(
            "DELETE FROM subagent_runs WHERE collected_at IS NOT NULL OR expires_at < ?1",
            [&now],
        )?;
        // CM18: tombstones expire on the same schedule as the rows they
        // stand in for, using the original `expires_at` copied at delivery.
        let tombstones = conn.execute(
            "DELETE FROM subagent_delivered_tombstones WHERE expires_at < ?1",
            [&now],
        )?;
        Ok((count + tombstones) as u64)
    }

    /// CM18: record that a blocking spawn delivered `id` inline. The
    /// `subagent_runs` row is already deleted; this tombstone lets a later
    /// `subagent` `collect` answer "already delivered" instead of "not found".
    /// `expires_at` must be the original run's expiry so natural expiry
    /// cleans the tombstone on the same schedule.
    pub fn insert_delivered_tombstone(
        &self,
        id: &str,
        delivered_at: &str,
        expires_at: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO subagent_delivered_tombstones (id, delivered_at, expires_at)
             VALUES (?1, ?2, ?3)",
            rusqlite::params![id, delivered_at, expires_at],
        )?;
        Ok(())
    }

    /// CM18: true if `id` was delivered by a blocking spawn (and its
    /// tombstone has not yet expired).
    pub fn is_delivered_tombstone(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock_read().unwrap();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM subagent_delivered_tombstones WHERE id = ?1",
            [id],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    #[allow(dead_code)]
    pub fn delete_delivered_tombstone(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM subagent_delivered_tombstones WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_db() -> Database {
        let path = crate::test_support::temp_db_path();
        Database::new(&path).expect("create test db")
    }

    fn insert(db: &Database, id: &str, prompt: &str, started_at: &str, expires_at: &str) {
        db.insert_subagent_run(NewSubagentRun {
            id,
            platform: "opencode",
            model: Some("opus"),
            prompt,
            workdir: "/tmp/proj/alpha",
            started_at,
            expires_at,
        })
        .unwrap();
    }

    #[test]
    fn panel_list_filters_orders_and_trims_prompt() {
        let db = test_db();
        let past = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
        let future = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
        let t1 = "2026-01-01T00:00:00+00:00";
        let t2 = "2026-01-02T00:00:00+00:00";
        let t3 = "2026-01-03T00:00:00+00:00";

        insert(&db, "run-old", "old prompt", t1, &future);
        insert(&db, "run-mid", "mid prompt", t2, &future);
        insert(
            &db,
            "run-new",
            &format!("{SUBAGENT_DEPTH_PREAMBLE}do the thing\nsecond line"),
            t3,
            &future,
        );
        db.complete_subagent_run("run-mid", 0, "out", "", None, t2)
            .unwrap();
        insert(&db, "run-expired", "gone", t3, &past);
        insert(&db, "run-collected", "taken", t3, &future);
        db.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE subagent_runs SET collected_at = ?1 WHERE id = 'run-collected'",
                [&future],
            )
            .unwrap();

        let rows_before: i64 = db
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM subagent_runs", [], |row| row.get(0))
            .unwrap();
        let cards = db.list_subagent_runs_for_panel().unwrap();
        let rows_after: i64 = db
            .conn
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM subagent_runs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows_before, rows_after, "panel list must not delete rows");

        let ids: Vec<&str> = cards.iter().map(|card| card.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["run-new", "run-mid", "run-old"],
            "newest first, collected and expired excluded"
        );
        let mid = cards.iter().find(|card| card.id == "run-mid").unwrap();
        assert_eq!(mid.status, "finished");
        assert_eq!(mid.finished_at.as_deref(), Some(t2));
        assert_eq!(mid.prompt_head, "mid prompt");
        let new = cards.iter().find(|card| card.id == "run-new").unwrap();
        assert_eq!(new.status, "running");
        assert_eq!(
            new.prompt_head, "do the thing",
            "preamble stripped, first line only"
        );
        assert_eq!(new.model.as_deref(), Some("opus"));
    }

    #[test]
    fn panel_list_truncates_prompt_head_to_120_chars() {
        let db = test_db();
        let future = (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339();
        insert(
            &db,
            "run-long",
            &"x".repeat(200),
            "2026-01-01T00:00:00+00:00",
            &future,
        );
        let cards = db.list_subagent_runs_for_panel().unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].prompt_head.chars().count(), 120);
    }
}
