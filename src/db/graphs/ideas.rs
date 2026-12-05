use super::*;
use crate::domain::graphs::{GraphIdea, GraphIdeaStatus};

fn map_graph_idea_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<GraphIdea> {
    Ok(GraphIdea {
        id: row.get(0)?,
        graph_id: row.get(1)?,
        title: row.get(2)?,
        idea: row.get(3)?,
        status: GraphIdeaStatus::from_str(&row.get::<_, String>(4)?),
        position: row.get(5)?,
        created_at: from_timestamp(row.get(6)?)?,
        started_at: row
            .get::<_, Option<i64>>(7)?
            .map(from_timestamp)
            .transpose()?,
        completed_at: row
            .get::<_, Option<i64>>(8)?
            .map(from_timestamp)
            .transpose()?,
        error: row.get(9)?,
    })
}

impl Database {
    /// Append one plain-text idea to a graph's FIFO queue, assigning
    /// `COALESCE(MAX(position), 0) + 1` atomically in a transaction so
    /// concurrent enqueues never share a position.
    pub fn insert_graph_idea(
        &self,
        graph_id: &str,
        idea: &str,
        title: Option<&str>,
    ) -> Result<GraphIdea> {
        let now = Utc::now();
        let id = uuid::Uuid::new_v4().to_string();
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let position: i64 = tx.query_row(
            "SELECT COALESCE(MAX(position), 0) + 1 FROM graph_ideas WHERE graph_id = ?1",
            params![graph_id],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO graph_ideas
                (id, graph_id, title, idea, status, position, created_at)
             VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?6)",
            params![id, graph_id, title, idea, position, now.timestamp()],
        )?;
        tx.commit()?;
        Ok(GraphIdea {
            id,
            graph_id: graph_id.to_string(),
            title: title.map(str::to_string),
            idea: idea.to_string(),
            status: GraphIdeaStatus::Pending,
            position,
            created_at: now,
            started_at: None,
            completed_at: None,
            error: None,
        })
    }

    /// List a graph's ideas in FIFO order, optionally filtered by status.
    pub fn list_graph_ideas(
        &self,
        graph_id: &str,
        status: Option<GraphIdeaStatus>,
    ) -> Result<Vec<GraphIdea>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows: Vec<GraphIdea> = match status {
            Some(status) => {
                let mut stmt = conn.prepare(
                    "SELECT id, graph_id, title, idea, status, position,
                        created_at, started_at, completed_at, error
                     FROM graph_ideas WHERE graph_id = ?1 AND status = ?2
                     ORDER BY position ASC",
                )?;
                let mapped =
                    stmt.query_map(params![graph_id, status.as_str()], map_graph_idea_row)?;
                mapped.collect::<rusqlite::Result<Vec<_>>>()?
            }
            None => {
                let mut stmt = conn.prepare(
                    "SELECT id, graph_id, title, idea, status, position,
                        created_at, started_at, completed_at, error
                     FROM graph_ideas WHERE graph_id = ?1
                     ORDER BY position ASC",
                )?;
                let mapped = stmt.query_map(params![graph_id], map_graph_idea_row)?;
                mapped.collect::<rusqlite::Result<Vec<_>>>()?
            }
        };
        Ok(rows)
    }

    pub fn get_graph_idea(&self, idea_id: &str) -> Result<Option<GraphIdea>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        conn.query_row(
            "SELECT id, graph_id, title, idea, status, position,
                created_at, started_at, completed_at, error
             FROM graph_ideas WHERE id = ?1",
            params![idea_id],
            map_graph_idea_row,
        )
        .optional()
        .map_err(Into::into)
    }

    /// Resolve a full idea id or an unambiguous id prefix within one graph.
    pub fn resolve_graph_idea_id_by_prefix(
        &self,
        graph_id: &str,
        id_prefix: &str,
    ) -> Result<Option<String>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let mut stmt =
            conn.prepare("SELECT id FROM graph_ideas WHERE graph_id = ?1 AND id LIKE ?2")?;
        let pattern = format!("{id_prefix}%");
        let ids: Vec<String> = stmt
            .query_map(params![graph_id, pattern], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if ids.len() == 1 {
            return Ok(Some(ids.into_iter().next().expect("len checked")));
        }
        Ok(None)
    }

    /// The lowest-`position` `pending` idea, or `None` when the queue is empty.
    /// Re-queried live on every drain advance so ideas enqueued mid-run are
    /// picked up without restarting the graph.
    pub fn next_pending_graph_idea(&self, graph_id: &str) -> Result<Option<GraphIdea>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        conn.query_row(
            "SELECT id, graph_id, title, idea, status, position,
                created_at, started_at, completed_at, error
             FROM graph_ideas
             WHERE graph_id = ?1 AND status = 'pending'
             ORDER BY position ASC LIMIT 1",
            params![graph_id],
            map_graph_idea_row,
        )
        .optional()
        .map_err(Into::into)
    }

    /// The current `running` idea, if any. At most one row per graph is
    /// `running` — the drain loop marks the next idea only after the
    /// previous one settles.
    pub fn running_graph_idea(&self, graph_id: &str) -> Result<Option<GraphIdea>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        conn.query_row(
            "SELECT id, graph_id, title, idea, status, position,
                created_at, started_at, completed_at, error
             FROM graph_ideas
             WHERE graph_id = ?1 AND status = 'running'
             ORDER BY position ASC LIMIT 1",
            params![graph_id],
            map_graph_idea_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn has_pending_graph_ideas(&self, graph_id: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM graph_ideas WHERE graph_id = ?1 AND status = 'pending'",
            params![graph_id],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn update_graph_idea_status(
        &self,
        idea_id: &str,
        status: GraphIdeaStatus,
        started_at: Option<DateTime<Utc>>,
        completed_at: Option<DateTime<Utc>>,
        error: Option<&str>,
    ) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_ideas SET status = ?1, started_at = ?2, completed_at = ?3, error = ?4
             WHERE id = ?5 AND (?1 NOT IN ('running', 'skipped') OR status = 'pending')",
            params![
                status.as_str(),
                started_at.map(|t| t.timestamp()),
                completed_at.map(|t| t.timestamp()),
                error,
                idea_id
            ],
        )?;
        Ok(rows > 0)
    }

    /// Delete an idea row. Refuses a `running` idea — a resume continues the
    /// same item, so deleting it mid-run would orphan the dispatch.
    pub fn delete_graph_idea(&self, idea_id: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let status: Option<String> = conn
            .query_row(
                "SELECT status FROM graph_ideas WHERE id = ?1",
                params![idea_id],
                |row| row.get(0),
            )
            .optional()?;
        if status.as_deref() == Some("running") {
            return Ok(false);
        }
        let rows = conn.execute("DELETE FROM graph_ideas WHERE id = ?1", params![idea_id])?;
        Ok(rows > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::graphs::GraphStatus;
    use tempfile::tempdir;

    fn test_db() -> Database {
        let dir = tempdir().unwrap();
        Database::new(&dir.path().join("test.db")).unwrap()
    }

    fn seed_graph(db: &Database, id: &str) {
        db.insert_graph(&crate::domain::graphs::Graph {
            trigger_prompt: None,
            archived: false,
            paused_by_reconciliation: false,
            allow_dirty_start: false,
            infra_node_id: None,
            require_spec_type: false,
            spec_review_mode: Default::default(),
            id: id.to_string(),
            name: format!("Graph {id}"),
            description: None,
            workdir: "/tmp/test".to_string(),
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
            enabled: true,
            enable_at: None,
            expires_at: None,
        })
        .unwrap();
    }

    #[test]
    fn insert_assigns_fifo_positions_and_lists_in_order() {
        let db = test_db();
        seed_graph(&db, "g1");
        let first = db.insert_graph_idea("g1", "alpha", None).unwrap();
        let second = db.insert_graph_idea("g1", "beta", Some("Bee")).unwrap();
        assert_eq!((first.position, second.position), (1, 2));
        assert_eq!(second.title.as_deref(), Some("Bee"));
        let ideas = db.list_graph_ideas("g1", None).unwrap();
        assert_eq!(ideas.len(), 2);
        assert_eq!(ideas[0].idea, "alpha");
        assert_eq!(ideas[1].idea, "beta");
        let pending = db
            .list_graph_ideas("g1", Some(GraphIdeaStatus::Pending))
            .unwrap();
        assert_eq!(pending.len(), 2);
        let running = db
            .list_graph_ideas("g1", Some(GraphIdeaStatus::Running))
            .unwrap();
        assert!(running.is_empty());
    }

    #[test]
    fn next_pending_and_running_pick_fifo_rows() {
        let db = test_db();
        seed_graph(&db, "g1");
        let first = db.insert_graph_idea("g1", "alpha", None).unwrap();
        db.insert_graph_idea("g1", "beta", None).unwrap();
        assert!(!db.has_pending_graph_ideas("nope").unwrap());
        assert!(db.has_pending_graph_ideas("g1").unwrap());
        let next = db.next_pending_graph_idea("g1").unwrap().unwrap();
        assert_eq!(next.id, first.id);
        assert!(db.running_graph_idea("g1").unwrap().is_none());
        db.update_graph_idea_status(&first.id, GraphIdeaStatus::Running, None, None, None)
            .unwrap();
        let running = db.running_graph_idea("g1").unwrap().unwrap();
        assert_eq!(running.id, first.id);
        let next = db.next_pending_graph_idea("g1").unwrap().unwrap();
        assert_eq!(next.idea, "beta");
    }

    #[test]
    fn prefix_resolve_needs_unique_match() {
        let db = test_db();
        seed_graph(&db, "g1");
        let row = db.insert_graph_idea("g1", "alpha", None).unwrap();
        let prefix = &row.id[..8];
        assert_eq!(
            db.resolve_graph_idea_id_by_prefix("g1", prefix).unwrap(),
            Some(row.id.clone())
        );
        assert_eq!(
            db.resolve_graph_idea_id_by_prefix("g1", "zzz").unwrap(),
            None
        );
        assert_eq!(
            db.resolve_graph_idea_id_by_prefix("other", prefix).unwrap(),
            None
        );
    }

    #[test]
    fn delete_refuses_running_but_removes_pending() {
        let db = test_db();
        seed_graph(&db, "g1");
        let pending = db.insert_graph_idea("g1", "alpha", None).unwrap();
        let live = db.insert_graph_idea("g1", "beta", None).unwrap();
        db.update_graph_idea_status(&live.id, GraphIdeaStatus::Running, None, None, None)
            .unwrap();
        assert!(!db.delete_graph_idea(&live.id).unwrap());
        assert!(db.delete_graph_idea(&pending.id).unwrap());
        assert!(!db.delete_graph_idea(&pending.id).unwrap());
    }

    #[test]
    fn graph_idea_skip_transition_only_updates_pending_rows() {
        let db = test_db();
        seed_graph(&db, "g1");
        let row = db.insert_graph_idea("g1", "alpha", None).unwrap();
        db.update_graph_idea_status(&row.id, GraphIdeaStatus::Running, None, None, None)
            .unwrap();
        assert!(!db
            .update_graph_idea_status(
                &row.id,
                GraphIdeaStatus::Skipped,
                None,
                Some(Utc::now()),
                None,
            )
            .unwrap());
        assert_eq!(
            db.get_graph_idea(&row.id).unwrap().unwrap().status,
            GraphIdeaStatus::Running
        );
        assert!(!db
            .update_graph_idea_status(&row.id, GraphIdeaStatus::Running, None, None, None)
            .unwrap());
    }

    #[test]
    fn status_round_trips_through_strings() {
        assert!(GraphIdeaStatus::Completed.is_terminal());
        assert!(GraphIdeaStatus::Failed.is_terminal());
        assert!(GraphIdeaStatus::Skipped.is_terminal());
        assert!(!GraphIdeaStatus::Pending.is_terminal());
        assert!(!GraphIdeaStatus::Running.is_terminal());
        for status in [
            GraphIdeaStatus::Pending,
            GraphIdeaStatus::Running,
            GraphIdeaStatus::Completed,
            GraphIdeaStatus::Failed,
            GraphIdeaStatus::Skipped,
        ] {
            assert_eq!(GraphIdeaStatus::from_str(status.as_str()), status);
        }
    }
}
