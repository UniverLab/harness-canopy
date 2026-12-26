use super::*;

impl Database {
    /// Mark a spec `unreviewed` (review on) and clear findings.
    pub fn mark_spec_unreviewed(&self, spec_id: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_specs SET review_state = 'unreviewed', review_findings = NULL, updated_at = ?2 WHERE id = ?1",
            params![spec_id, Utc::now().timestamp_millis()],
        )?;
        Ok(rows > 0)
    }

    /// Mark a spec `approved` with no findings (review off / placeholders).
    pub fn mark_spec_review_approved(&self, spec_id: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_specs SET review_state = 'approved', review_findings = NULL, updated_at = ?2 WHERE id = ?1",
            params![spec_id, Utc::now().timestamp_millis()],
        )?;
        Ok(rows > 0)
    }

    /// Approve every `unreviewed`/`in_review` spec when the global
    /// `spec_review.enabled` toggle turns off — except specs bound to
    /// graphs with an explicit `spec_review_mode = 'enabled'`, which keep
    /// their own review policy and stay queued.
    pub fn approve_pending_spec_reviews(&self) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_specs SET review_state = 'approved', review_findings = NULL, updated_at = ?1 WHERE review_state IN ('unreviewed', 'in_review') AND (graph_id IS NULL OR graph_id NOT IN (SELECT id FROM graphs WHERE spec_review_mode = 'enabled'))",
            params![Utc::now().timestamp_millis()],
        )?;
        Ok(rows)
    }

    /// Approve every `unreviewed`/`in_review` spec bound to one graph. Used
    /// when that graph's effective review state becomes
    /// `false`, so previously queued specs become immediately runnable.
    pub fn approve_pending_spec_reviews_for_graph(&self, graph_id: &str) -> Result<usize> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_specs SET review_state = 'approved', review_findings = NULL, updated_at = ?1 WHERE graph_id = ?2 AND review_state IN ('unreviewed', 'in_review')",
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
            .lock_read()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM graph_specs WHERE review_state = 'in_review'",
            [],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    /// Persist the auto-enqueue target for a spec awaiting review
    /// (`spec_edit create` with `queue_id` while the review is active). Read
    /// back and cleared by [`Database::take_spec_review_queue`] when the
    /// verdict lands.
    pub fn set_spec_review_queue(&self, spec_id: &str, queue_id: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_specs SET review_queue_id = ?1, updated_at = ?3 WHERE id = ?2",
            params![queue_id, spec_id, Utc::now().timestamp_millis()],
        )?;
        Ok(rows > 0)
    }

    /// Read and clear the auto-enqueue target stored by
    /// [`Database::set_spec_review_queue`]. `None` means no target was
    /// stored (a create without `queue_id`, or an already-consumed verdict).
    pub fn take_spec_review_queue(&self, spec_id: &str) -> Result<Option<String>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let queue_id: Option<String> = conn
            .query_row(
                "SELECT review_queue_id FROM graph_specs WHERE id = ?1",
                params![spec_id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        if queue_id.is_some() {
            conn.execute(
                "UPDATE graph_specs SET review_queue_id = NULL WHERE id = ?1",
                params![spec_id],
            )?;
        }
        Ok(queue_id)
    }

    pub fn set_spec_review_result(
        &self,
        spec_id: &str,
        state: crate::domain::graphs::SpecReviewState,
        findings: Option<&[crate::domain::graphs::SpecReviewFinding]>,
    ) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let findings_json = findings.and_then(|f| serde_json::to_string(f).ok());
        let rows = conn.execute(
            "UPDATE graph_specs SET review_state = ?1, review_findings = ?2, updated_at = ?4 WHERE id = ?3",
            params![
                state.as_str(),
                findings_json,
                spec_id,
                Utc::now().timestamp_millis(),
            ],
        )?;
        Ok(rows > 0)
    }

    /// [`Self::set_spec_review_result`] gated on the spec still being
    /// `in_review`: a verdict that lands after an operator override (or any
    /// other state change) writes nothing and returns `false`, so the two
    /// can never both win.
    pub fn set_spec_review_result_if_in_review(
        &self,
        spec_id: &str,
        state: crate::domain::graphs::SpecReviewState,
        findings: Option<&[crate::domain::graphs::SpecReviewFinding]>,
    ) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let findings_json = findings.and_then(|f| serde_json::to_string(f).ok());
        let rows = conn.execute(
            "UPDATE graph_specs SET review_state = ?1, review_findings = ?2, updated_at = ?4 WHERE id = ?3 AND review_state = 'in_review'",
            params![
                state.as_str(),
                findings_json,
                spec_id,
                Utc::now().timestamp_millis(),
            ],
        )?;
        Ok(rows > 0)
    }

    /// Operator override for a review that did not converge: in one
    /// transaction, re-check that the spec's review is still `in_review`,
    /// `rejected` or `review_error` and that it is not bound to a `running`
    /// graph, then set `review_state = 'approved'`, replace the findings
    /// with the single `info` finding `approved by operator: <reason>`,
    /// and read-and-clear the pending `review_queue_id`.
    ///
    /// Move one spec from `unreviewed` to `in_review`. Used by
    /// [`crate::graph_engine::spec_review::review_one`] so a direct call
    /// (without a prior claim) still reaches the conditional verdict
    /// write; the worker's claim path is a no-op here. Returns whether a
    /// row changed.
    pub fn mark_spec_in_review_if_unreviewed(&self, spec_id: &str) -> Result<bool> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let rows = conn.execute(
            "UPDATE graph_specs SET review_state = 'in_review', updated_at = ?2 WHERE id = ?1 AND review_state = 'unreviewed'",
            params![spec_id, Utc::now().timestamp_millis()],
        )?;
        Ok(rows > 0)
    }

    /// Returns `None` when the spec is gone or either re-check fails (the
    /// caller changes nothing and asks the operator to retry); otherwise
    /// `Some(queue id)` where the inner `Option` is the queue id the
    /// transaction consumed (`None` when no queue was pending).
    pub fn approve_spec_review_by_operator(
        &self,
        spec_id: &str,
        reason: &str,
    ) -> Result<Option<Option<String>>> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        let tx = conn.unchecked_transaction()?;
        let row: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT review_state, review_queue_id FROM graph_specs WHERE id = ?1",
                params![spec_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((review_state, queue_id)) = row else {
            return Ok(None);
        };
        if !matches!(
            review_state.as_str(),
            "in_review" | "rejected" | "review_error"
        ) {
            return Ok(None);
        }
        let bound_to_running: bool = tx.query_row(
            "SELECT COUNT(*) FROM graph_specs gs JOIN graphs g ON g.id = gs.graph_id WHERE gs.id = ?1 AND g.status = 'running'",
            params![spec_id],
            |row| row.get::<_, i64>(0),
        )? > 0;
        if bound_to_running {
            return Ok(None);
        }
        let findings = [crate::domain::graphs::SpecReviewFinding {
            severity: "info".to_string(),
            text: format!("approved by operator: {reason}"),
        }];
        let findings_json = serde_json::to_string(&findings)?;
        tx.execute(
            "UPDATE graph_specs SET review_state = 'approved', review_findings = ?2, review_queue_id = NULL, updated_at = ?3 WHERE id = ?1",
            params![spec_id, findings_json, Utc::now().timestamp_millis()],
        )?;
        tx.commit()?;
        Ok(Some(queue_id))
    }
}
