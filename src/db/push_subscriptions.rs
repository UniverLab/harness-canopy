//! Web Push subscriptions, one row per paired device.
//!
//! A `push_subscribe` frame from an owner device stores (or replaces) its
//! row; `push_unsubscribe` and device revocation delete it. The push
//! service's endpoint plus the device's `p256dh`/`auth` keys are the only
//! thing the host needs to encrypt (RFC 8291) and post a notification.

use anyhow::Result;
use rusqlite::{params, OptionalExtension};

use crate::db::Database;

/// The `push_subscriptions` table, shared by the base schema and tests.
pub(super) const PUSH_SUBSCRIPTIONS_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS push_subscriptions (
                device_id TEXT PRIMARY KEY,
                endpoint TEXT NOT NULL,
                p256dh BLOB NOT NULL,
                auth BLOB NOT NULL
            );";

/// One device's push subscription: where to post and how to encrypt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushSubscription {
    /// Paired-device id (first 16 hex chars of SHA-256 over its SPKI DER).
    pub device_id: String,
    /// The push service URL the browser gave (`https` allowlisted host).
    pub endpoint: String,
    /// The device's uncompressed P-256 public key (65 bytes, `0x04` first).
    pub p256dh: Vec<u8>,
    /// The device's 16-byte authentication secret.
    pub auth: Vec<u8>,
}

impl Database {
    /// Store a device's subscription, replacing a previous one.
    pub fn upsert_push_subscription(&self, sub: &PushSubscription) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        conn.execute(
            "INSERT INTO push_subscriptions (device_id, endpoint, p256dh, auth)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(device_id) DO UPDATE SET
                endpoint = excluded.endpoint,
                p256dh = excluded.p256dh,
                auth = excluded.auth",
            params![sub.device_id, sub.endpoint, sub.p256dh, sub.auth],
        )?;
        Ok(())
    }

    /// Delete a device's subscription. Returns whether a row was removed.
    pub fn delete_push_subscription(&self, device_id: &str) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let removed = conn.execute(
            "DELETE FROM push_subscriptions WHERE device_id = ?1",
            [device_id],
        )?;
        Ok(removed > 0)
    }

    /// One device's subscription, or `None` when it never subscribed.
    pub fn get_push_subscription(&self, device_id: &str) -> Result<Option<PushSubscription>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let sub = conn
            .query_row(
                "SELECT device_id, endpoint, p256dh, auth
                 FROM push_subscriptions WHERE device_id = ?1",
                [device_id],
                |row| {
                    Ok(PushSubscription {
                        device_id: row.get(0)?,
                        endpoint: row.get(1)?,
                        p256dh: row.get(2)?,
                        auth: row.get(3)?,
                    })
                },
            )
            .optional()?;
        Ok(sub)
    }

    /// Every stored subscription, oldest device first (tests only: the
    /// fan-out lists per kind, see `list_push_subscriptions_for_kind`).
    #[cfg(test)]
    pub fn list_push_subscriptions(&self) -> Result<Vec<PushSubscription>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut stmt = conn.prepare(
            "SELECT device_id, endpoint, p256dh, auth
             FROM push_subscriptions ORDER BY device_id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(PushSubscription {
                device_id: row.get(0)?,
                endpoint: row.get(1)?,
                p256dh: row.get(2)?,
                auth: row.get(3)?,
            })
        })?;
        let mut subs = Vec::new();
        for row in rows {
            subs.push(row?);
        }
        Ok(subs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_db() -> Database {
        let dir = tempfile::tempdir().expect("tempdir");
        Database::new(&dir.path().join("test.db")).expect("database")
    }

    fn sub(device: &str, endpoint: &str) -> PushSubscription {
        PushSubscription {
            device_id: device.to_string(),
            endpoint: endpoint.to_string(),
            p256dh: vec![0x04; 65],
            auth: vec![0x07; 16],
        }
    }

    #[test]
    fn subscribe_stores_and_unsubscribe_deletes() {
        let db = test_db();
        assert!(db.get_push_subscription("abc").expect("get").is_none());
        db.upsert_push_subscription(&sub("abc", "https://fcm.googleapis.com/x"))
            .expect("subscribe");
        let stored = db.get_push_subscription("abc").expect("get").expect("row");
        assert_eq!(stored.endpoint, "https://fcm.googleapis.com/x");
        assert!(db.delete_push_subscription("abc").expect("delete"));
        assert!(db.get_push_subscription("abc").expect("get").is_none());
        assert!(!db.delete_push_subscription("abc").expect("delete again"));
    }

    #[test]
    fn subscribe_replaces_the_previous_row() {
        let db = test_db();
        db.upsert_push_subscription(&sub("abc", "https://fcm.googleapis.com/old"))
            .expect("subscribe");
        db.upsert_push_subscription(&sub("abc", "https://fcm.googleapis.com/new"))
            .expect("re-subscribe");
        let stored = db.get_push_subscription("abc").expect("get").expect("row");
        assert_eq!(stored.endpoint, "https://fcm.googleapis.com/new");
        assert_eq!(db.list_push_subscriptions().expect("list").len(), 1);
    }
}
