use super::*;

impl Database {
    /// Mark a spec `unreviewed` (review on) and clear tier/findings.
    pub fn mark_spec_unreviewed(&self, spec_id: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_specs SET review_state = 'unreviewed', review_tier = NULL, review_findings = NULL, updated_at = ?2 WHERE id = ?1",
            params![spec_id, Utc::now().timestamp_millis()],
        )?;
        Ok(rows > 0)
    }

    /// Mark a spec `approved` with no tier (review off / placeholders).
    pub fn mark_spec_review_approved_no_tier(&self, spec_id: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_specs SET review_state = 'approved', review_tier = NULL, review_findings = NULL, updated_at = ?2 WHERE id = ?1",
            params![spec_id, Utc::now().timestamp_millis()],
        )?;
        Ok(rows > 0)
    }

    /// Approve every `unreviewed`/`in_review` spec with no tier when the
    /// global `spec_review.enabled` toggle turns off — except specs bound to
    /// graphs with an explicit `spec_review_mode = 'enabled'`, which keep
    /// their own review policy and stay queued.
    pub fn approve_pending_spec_reviews(&self) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_specs SET review_state = 'approved', review_tier = NULL, review_findings = NULL, updated_at = ?1 WHERE review_state IN ('unreviewed', 'in_review') AND (graph_id IS NULL OR graph_id NOT IN (SELECT id FROM graphs WHERE spec_review_mode = 'enabled'))",
            params![Utc::now().timestamp_millis()],
        )?;
        Ok(rows)
    }

    /// Approve every `unreviewed`/`in_review` spec bound to one graph, with
    /// no tier. Used when that graph's effective review state becomes
    /// `false`, so previously queued specs become immediately runnable.
    pub fn approve_pending_spec_reviews_for_graph(&self, graph_id: &str) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_specs SET review_state = 'approved', review_tier = NULL, review_findings = NULL, updated_at = ?1 WHERE graph_id = ?2 AND review_state IN ('unreviewed', 'in_review')",
            params![Utc::now().timestamp_millis(), graph_id],
        )?;
        Ok(rows)
    }

    /// Requeue `in_review` specs on daemon restart.
    pub fn requeue_in_review_specs(&self) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_specs SET review_state = 'unreviewed', updated_at = ?1 WHERE review_state = 'in_review'",
            params![Utc::now().timestamp_millis()],
        )?;
        Ok(rows)
    }

    /// Claim the next eligible unreviewed spec (oldest first) for review.
    /// When the global switch is on, specs bound to `disabled` graphs are
    /// skipped; when it is off, only specs bound to `enabled` graphs are
    /// claimed.
    pub fn claim_next_eligible_unreviewed_spec(
        &self,
        global_enabled: bool,
    ) -> Result<Option<GraphSpec>> {
        let eligibility = if global_enabled {
            "AND (gs.graph_id IS NULL OR gs.graph_id NOT IN (SELECT id FROM graphs WHERE spec_review_mode = 'disabled'))"
        } else {
            "AND gs.graph_id IN (SELECT id FROM graphs WHERE spec_review_mode = 'enabled')"
        };
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let sql = format!(
            "SELECT gs.id FROM graph_specs gs WHERE gs.review_state = 'unreviewed' {eligibility} ORDER BY gs.updated_at ASC, gs.id ASC LIMIT 1"
        );
        let spec_id: Option<String> = conn.query_row(&sql, [], |row| row.get(0)).optional()?;
        let Some(spec_id) = spec_id else {
            return Ok(None);
        };
        let updated = conn.execute(
            "UPDATE graph_specs SET review_state = 'in_review', updated_at = ?2 WHERE id = ?1 AND review_state = 'unreviewed'",
            params![spec_id, Utc::now().timestamp_millis()],
        )?;
        if updated == 0 {
            return Ok(None);
        }
        drop(conn);
        self.get_graph_spec(&spec_id)
    }

    /// Claim the next unreviewed spec (oldest first) for review.
    pub fn claim_next_unreviewed_spec(&self) -> Result<Option<GraphSpec>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let spec_id: Option<String> = conn
            .query_row(
                "SELECT id FROM graph_specs WHERE review_state = 'unreviewed' ORDER BY updated_at ASC, id ASC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(spec_id) = spec_id else {
            return Ok(None);
        };
        let updated = conn.execute(
            "UPDATE graph_specs SET review_state = 'in_review', updated_at = ?2 WHERE id = ?1 AND review_state = 'unreviewed'",
            params![spec_id, Utc::now().timestamp_millis()],
        )?;
        if updated == 0 {
            return Ok(None);
        }
        drop(conn);
        self.get_graph_spec(&spec_id)
    }

    pub fn count_in_review_specs(&self) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM graph_specs WHERE review_state = 'in_review'",
            [],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    pub fn set_spec_review_result(
        &self,
        spec_id: &str,
        state: crate::domain::graphs::SpecReviewState,
        tier: Option<crate::domain::graphs::SpecReviewTier>,
        findings: Option<&[crate::domain::graphs::SpecReviewFinding]>,
    ) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let findings_json = findings.and_then(|f| serde_json::to_string(f).ok());
        let rows = conn.execute(
            "UPDATE graph_specs SET review_state = ?1, review_tier = ?2, review_findings = ?3, updated_at = ?5 WHERE id = ?4",
            params![
                state.as_str(),
                tier.map(|t| t.as_str()),
                findings_json,
                spec_id,
                Utc::now().timestamp_millis(),
            ],
        )?;
        Ok(rows > 0)
    }
}
