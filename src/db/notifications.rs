//! `notifications` rows: what the Remote's notification centre lists.
//! Every notification of the four graph kinds and of `file_received` is
//! stored here when it is raised, whether or not a device is subscribed.
//! Only the 30-day cleanup in the health routine removes rows.

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, OptionalExtension};

use crate::db::Database;

/// Notifications per page of the listing.
pub const PAGE_SIZE: usize = 50;

/// A notification to store. Ids and times are assigned on insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewNotification {
    pub kind: String,
    pub title: String,
    pub body: String,
    pub graph_id: Option<String>,
    pub session_id: Option<String>,
    pub file_id: Option<String>,
}

/// Longest body a stored notification keeps, in characters.
pub const BODY_LIMIT: usize = 300;

/// The body cut to at most [`BODY_LIMIT`] characters, at a character boundary.
fn clip_body(body: &str) -> &str {
    body.char_indices()
        .nth(BODY_LIMIT)
        .map_or(body, |(i, _)| &body[..i])
}

/// One stored notification, as the listing and the frames carry it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationRow {
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub graph_id: Option<String>,
    pub session_id: Option<String>,
    pub file_id: Option<String>,
    /// RFC 3339 UTC.
    pub created_at: String,
    /// RFC 3339 UTC, `None` while unread.
    pub read_at: Option<String>,
}

/// One page of the listing: newest first, and whether older rows remain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationPage {
    pub items: Vec<NotificationRow>,
    pub more: bool,
}

const NOTIFICATION_COLUMNS: &str =
    "id, kind, title, body, graph_id, session_id, file_id, created_at, read_at";

fn row_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<NotificationRow> {
    Ok(NotificationRow {
        id: row.get(0)?,
        kind: row.get(1)?,
        title: row.get(2)?,
        body: row.get(3)?,
        graph_id: row.get(4)?,
        session_id: row.get(5)?,
        file_id: row.get(6)?,
        created_at: row.get(7)?,
        read_at: row.get(8)?,
    })
}

impl Database {
    /// Store one notification, stamped with the current time.
    pub fn insert_notification(&self, new: &NewNotification) -> Result<NotificationRow> {
        let created_at = Utc::now().to_rfc3339();
        let body = clip_body(&new.body);
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "INSERT INTO notifications
                (kind, title, body, graph_id, session_id, file_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                new.kind,
                new.title,
                body,
                new.graph_id,
                new.session_id,
                new.file_id,
                created_at
            ],
        )?;
        Ok(NotificationRow {
            id: conn.last_insert_rowid(),
            kind: new.kind.clone(),
            title: new.title.clone(),
            body: body.to_string(),
            graph_id: new.graph_id.clone(),
            session_id: new.session_id.clone(),
            file_id: new.file_id.clone(),
            created_at,
            read_at: None,
        })
    }

    /// One notification by id, or `None`.
    pub fn get_notification(&self, id: i64) -> Result<Option<NotificationRow>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let sql = format!("SELECT {NOTIFICATION_COLUMNS} FROM notifications WHERE id = ?1");
        Ok(conn.query_row(&sql, [id], row_from).optional()?)
    }

    /// The newest page (`before` is `None`) or the page after `before`, the
    /// id of the last item the client received. An unknown `before` yields
    /// an empty page.
    pub fn list_notifications_page(&self, before: Option<i64>) -> Result<NotificationPage> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let limit = i64::try_from(PAGE_SIZE + 1).unwrap_or(i64::MAX);
        let mut items = match before {
            None => {
                let sql = format!(
                    "SELECT {NOTIFICATION_COLUMNS} FROM notifications
                     ORDER BY created_at DESC, id DESC LIMIT ?1"
                );
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map([limit], row_from)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            }
            Some(before) => {
                let sql = format!(
                    "SELECT {NOTIFICATION_COLUMNS} FROM notifications
                     WHERE (created_at, id) < (
                        SELECT created_at, id FROM notifications WHERE id = ?1)
                     ORDER BY created_at DESC, id DESC LIMIT ?2"
                );
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(params![before, limit], row_from)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            }
        };
        let more = items.len() > PAGE_SIZE;
        items.truncate(PAGE_SIZE);
        Ok(NotificationPage { items, more })
    }

    /// How many stored notifications are unread.
    pub fn unread_notification_count(&self) -> Result<i64> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM notifications WHERE read_at IS NULL",
            [],
            |row| row.get(0),
        )?)
    }

    /// Mark one notification read (keeping the first read time). Returns the
    /// row, or `None` when no such notification exists.
    pub fn mark_notification_read(&self, id: i64) -> Result<Option<NotificationRow>> {
        {
            let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
            conn.execute(
                "UPDATE notifications SET read_at = ?2
                 WHERE id = ?1 AND read_at IS NULL",
                params![id, Utc::now().to_rfc3339()],
            )?;
        }
        self.get_notification(id)
    }

    /// Mark every unread notification read. Returns how many changed.
    pub fn mark_all_notifications_read(&self) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(conn.execute(
            "UPDATE notifications SET read_at = ?1 WHERE read_at IS NULL",
            [Utc::now().to_rfc3339()],
        )?)
    }

    /// Delete notifications created more than `days` days ago. Returns how
    /// many were removed.
    pub fn prune_notifications_older_than(&self, days: i64, now: DateTime<Utc>) -> Result<usize> {
        let cutoff = (now - Duration::days(days)).to_rfc3339();
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(conn.execute("DELETE FROM notifications WHERE created_at < ?1", [cutoff])?)
    }
}

#[cfg(test)]
#[path = "notifications_tests.rs"]
mod tests;
