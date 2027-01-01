//! Owner review state for shelf files: seen marks, comments and decisions.
//!
//! Split from `shelf.rs` for the file-size gate: the review-enriched `list`,
//! the review methods and the [`ShelfItem`] construction with review defaults
//! live here as a second `impl` block.

use super::ShelfStore;
use crate::db::shelf::ShelfRow;
use crate::sessions::protocol::ShelfItem;

impl ShelfStore {
    /// One shelf's items, newest first (`None` = host shelf), enriched with
    /// review state (`seen`, `comment_count`, `decision`).
    pub fn list(&self, session_id: Option<&str>) -> Vec<ShelfItem> {
        self.db
            .list_shelf_files(session_id)
            .unwrap_or_default()
            .iter()
            .map(|row| {
                let mut item = ShelfItem::from(row);
                if let Ok((seen, comment_count, decision)) = self.db.shelf_review_meta(&row.file_id)
                {
                    item.seen = seen;
                    item.comment_count = comment_count;
                    item.decision = decision;
                }
                item
            })
            .collect()
    }

    /// Mark one shelf file as seen. `false` when no such file exists.
    pub fn mark_seen(&self, file_id: &str) -> anyhow::Result<bool> {
        if self.get(file_id).is_none() {
            return Ok(false);
        }
        self.db.mark_shelf_seen(file_id)?;
        Ok(true)
    }

    /// Add one review comment to `file_id`. `None` when no such file exists.
    pub fn add_comment(
        &self,
        file_id: &str,
        body: &str,
        media_sec: Option<i64>,
    ) -> anyhow::Result<Option<crate::db::shelf::ShelfComment>> {
        if self.get(file_id).is_none() {
            return Ok(None);
        }
        Ok(Some(self.db.add_shelf_comment(file_id, body, media_sec)?))
    }

    /// List one shelf file's review comments, oldest first.
    pub fn list_comments(
        &self,
        file_id: &str,
    ) -> anyhow::Result<Vec<crate::db::shelf::ShelfComment>> {
        self.db.list_shelf_comments(file_id)
    }

    /// Set (`Some("approved" | "changes")`) or clear (`None`) a file's decision.
    /// `false` when no such file exists.
    pub fn set_clear_decision(
        &self,
        file_id: &str,
        decision: Option<&str>,
    ) -> anyhow::Result<bool> {
        if self.get(file_id).is_none() {
            return Ok(false);
        }
        self.db.set_clear_shelf_decision(file_id, decision)?;
        Ok(true)
    }
}

impl From<&ShelfRow> for ShelfItem {
    fn from(row: &ShelfRow) -> Self {
        Self {
            file_id: row.file_id.clone(),
            session_id: row.session_id.clone(),
            name: row.name.clone(),
            mime: row.mime.clone(),
            size: row.size,
            caption: row.caption.clone(),
            from_label: row.from_label.clone(),
            created_at: row.created_at.clone(),
            seen: false,
            comment_count: 0,
            decision: None,
        }
    }
}
