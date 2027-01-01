//! Owner review state for shelf files: seen marks, comments and decisions.
//!
//! Split from `shelf.rs` for the file-size gate: the review-enriched `list`,
//! the review methods and the [`ShelfItem`] construction with review defaults
//! live here as a second `impl` block. The batched owner-review message for
//! the sending session lives in [`feedback`].

#[path = "shelf_review/feedback.rs"]
pub mod feedback;

use super::ShelfStore;
use crate::db::shelf::ShelfRow;
use crate::sessions::hub::HubEvent;
use crate::sessions::protocol::ShelfItem;

/// A review comment body holds at most 2,000 characters (the database
/// enforces the same cap with a CHECK).
pub const MAX_COMMENT_CHARS: usize = 2000;

impl ShelfStore {
    /// One shelf's items, newest first (`None` = host shelf), enriched with
    /// review state (`seen`/`seen_at`, `comment_count`, `decision`).
    pub fn list(&self, session_id: Option<&str>) -> Vec<ShelfItem> {
        self.db
            .list_shelf_files(session_id)
            .unwrap_or_default()
            .iter()
            .map(|row| {
                let mut item = ShelfItem::from(row);
                if let Ok((seen_at, comment_count, decision)) =
                    self.db.shelf_review_meta(&row.file_id)
                {
                    item.seen = seen_at.is_some();
                    item.seen_at = seen_at;
                    item.comment_count = comment_count;
                    item.decision = decision;
                }
                item
            })
            .collect()
    }

    /// Mark one shelf file as seen at `seen_at`. `false` when no such file
    /// exists. The first mark wins; later marks leave the stored time alone.
    pub fn mark_seen_at(&self, file_id: &str, seen_at: &str) -> anyhow::Result<bool> {
        if self.get(file_id).is_none() {
            return Ok(false);
        }
        self.db.mark_shelf_seen_at(file_id, seen_at)?;
        Ok(true)
    }

    /// Mark one shelf file as seen now. `false` when no such file exists.
    pub fn mark_seen(&self, file_id: &str) -> anyhow::Result<bool> {
        self.mark_seen_at(file_id, &chrono::Utc::now().to_rfc3339())
    }

    /// Check one review comment before it is stored: non-empty, at most
    /// [`MAX_COMMENT_CHARS`] characters, a non-negative time mark only, and
    /// a time mark only on a video or audio file.
    pub fn check_comment(row: &ShelfRow, body: &str, media_sec: Option<i64>) -> Result<(), String> {
        if body.trim().is_empty() {
            return Err("comment body cannot be empty".to_string());
        }
        if body.chars().count() > MAX_COMMENT_CHARS {
            return Err(format!(
                "comment body is at most {MAX_COMMENT_CHARS} characters"
            ));
        }
        let Some(sec) = media_sec else {
            return Ok(());
        };
        if sec < 0 {
            return Err("media_sec must be non-negative".to_string());
        }
        let is_media = row.mime.starts_with("video/") || row.mime.starts_with("audio/");
        if !is_media {
            return Err("media_sec is only for video or audio files".to_string());
        }
        Ok(())
    }

    /// Add one review comment to `file_id`, written from `origin` (the hub
    /// or the paired device's label). `None` when no such file exists;
    /// `Err` when the comment fails [`Self::check_comment`].
    pub fn add_comment(
        &self,
        file_id: &str,
        body: &str,
        media_sec: Option<i64>,
        origin: &str,
    ) -> anyhow::Result<Option<crate::db::shelf::ShelfComment>> {
        let Some(row) = self.get(file_id) else {
            return Ok(None);
        };
        if let Err(message) = Self::check_comment(&row, body, media_sec) {
            anyhow::bail!("{message}");
        }
        Ok(Some(
            self.db
                .add_shelf_comment(file_id, body, media_sec, origin)?,
        ))
    }

    /// Broadcast the file's refreshed review state to the owner's surfaces
    /// (hub and paired owner devices). Guests never receive it.
    pub(crate) fn emit_review(&self, file_id: &str) {
        let Some(row) = self.get(file_id) else {
            return;
        };
        let mut item = ShelfItem::from(&row);
        if let Ok((seen_at, comment_count, decision)) = self.db.shelf_review_meta(file_id) {
            item.seen = seen_at.is_some();
            item.seen_at = seen_at;
            item.comment_count = comment_count;
            item.decision = decision;
        }
        self.emit(HubEvent::ShelfReview {
            item: Box::new(item),
        });
    }

    /// Delete one of the owner's review comments. `false` when no such
    /// file or comment exists.
    pub fn delete_comment(&self, file_id: &str, comment_id: i64) -> anyhow::Result<bool> {
        if self.get(file_id).is_none() {
            return Ok(false);
        }
        self.db.delete_shelf_comment(file_id, comment_id)
    }

    /// List one shelf file's review comments, oldest first.
    pub fn list_comments(
        &self,
        file_id: &str,
    ) -> anyhow::Result<Vec<crate::db::shelf::ShelfComment>> {
        self.db.list_shelf_comments(file_id)
    }

    /// Set (`Some("approved" | "changes_requested")`) or clear (`None`) a
    /// file's decision, written from `origin`. `false` when no such file
    /// exists.
    pub fn set_clear_decision(
        &self,
        file_id: &str,
        decision: Option<&str>,
        origin: &str,
    ) -> anyhow::Result<bool> {
        if self.get(file_id).is_none() {
            return Ok(false);
        }
        self.db
            .set_clear_shelf_decision(file_id, decision, origin)?;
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
            seen_at: None,
            comment_count: 0,
            decision: None,
        }
    }
}
