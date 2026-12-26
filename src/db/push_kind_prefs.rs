//! Which push kinds each paired owner device wants, one row per device and
//! kind that it turned off. An absent row means the kind is on: every kind
//! starts on. Kept apart from `push_subscriptions`, whose row is replaced
//! and deleted by subscribing and unsubscribing; only revoking the device
//! deletes these rows.

use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::params;

use crate::db::push_subscriptions::PushSubscription;
use crate::db::Database;

/// The push kinds a device can choose, in the order the frames list them.
pub const PUSH_KINDS: [&str; 6] = [
    "graph_completed",
    "graph_failed",
    "graph_blocked",
    "graph_approval",
    "file_received",
    "agent_message",
];

/// The `push_kind_prefs` table, shared by the base schema and tests.
pub(super) const PUSH_KIND_PREFS_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS push_kind_prefs (
                device_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                enabled INTEGER NOT NULL,
                PRIMARY KEY (device_id, kind)
            );";

impl Database {
    /// Every choosable kind with the device's switch: a kind with no row
    /// reads as on.
    pub fn push_kinds_for(&self, device_id: &str) -> Result<BTreeMap<String, bool>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut stmt =
            conn.prepare("SELECT kind, enabled FROM push_kind_prefs WHERE device_id = ?1")?;
        let rows = stmt.query_map([device_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0))
        })?;
        let mut stored = BTreeMap::new();
        for row in rows {
            let (kind, enabled) = row?;
            stored.insert(kind, enabled);
        }
        Ok(PUSH_KINDS
            .iter()
            .map(|kind| {
                let on = stored.get(*kind).copied().unwrap_or(true);
                ((*kind).to_string(), on)
            })
            .collect())
    }

    /// Store the given switches for one device, leaving every other kind as
    /// it was, in one transaction.
    pub fn set_push_kinds(&self, device_id: &str, kinds: &[(String, bool)]) -> Result<()> {
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let tx = conn.transaction()?;
        for (kind, enabled) in kinds {
            tx.execute(
                "INSERT INTO push_kind_prefs (device_id, kind, enabled) VALUES (?1, ?2, ?3)
                 ON CONFLICT(device_id, kind) DO UPDATE SET enabled = excluded.enabled",
                params![device_id, kind, i64::from(*enabled)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The subscriptions whose device has `kind` on, oldest device first.
    /// A kind outside [`PUSH_KINDS`] has no rows, so every device gets it.
    pub fn list_push_subscriptions_for_kind(&self, kind: &str) -> Result<Vec<PushSubscription>> {
        let conn = self.conn.lock_read().map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut stmt = conn.prepare(
            "SELECT s.device_id, s.endpoint, s.p256dh, s.auth
             FROM push_subscriptions s
             WHERE NOT EXISTS (
                SELECT 1 FROM push_kind_prefs p
                WHERE p.device_id = s.device_id AND p.kind = ?1 AND p.enabled = 0
             )
             ORDER BY s.device_id ASC",
        )?;
        let rows = stmt.query_map([kind], |row| {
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

    /// Delete every switch of one device (revocation). Returns whether any
    /// row was removed.
    pub fn delete_push_kinds(&self, device_id: &str) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
        let removed = conn.execute(
            "DELETE FROM push_kind_prefs WHERE device_id = ?1",
            [device_id],
        )?;
        Ok(removed > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::push_subscriptions::PushSubscription;

    fn test_db(dir: &tempfile::TempDir) -> Database {
        Database::new(&dir.path().join("test.db")).expect("database")
    }

    fn sub(device: &str) -> PushSubscription {
        PushSubscription {
            device_id: device.to_string(),
            endpoint: "https://fcm.googleapis.com/x".to_string(),
            p256dh: vec![0x04; 65],
            auth: vec![0x07; 16],
        }
    }

    fn all_on() -> BTreeMap<String, bool> {
        PUSH_KINDS
            .iter()
            .map(|k| ((*k).to_string(), true))
            .collect()
    }

    fn set(kind: &str, on: bool) -> Vec<(String, bool)> {
        vec![(kind.to_string(), on)]
    }

    #[test]
    fn every_kind_is_on_until_turned_off() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = test_db(&dir);
        assert_eq!(db.push_kinds_for("abc").expect("read"), all_on());
    }

    #[test]
    fn a_partial_set_changes_only_the_named_kinds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = test_db(&dir);
        db.set_push_kinds("abc", &set("graph_failed", false))
            .expect("set");
        let kinds = db.push_kinds_for("abc").expect("read");
        assert!(!kinds["graph_failed"]);
        for kind in PUSH_KINDS.iter().filter(|k| **k != "graph_failed") {
            assert!(kinds[*kind], "{kind} must stay on");
        }
    }

    #[test]
    fn setting_a_kind_again_overwrites_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = test_db(&dir);
        db.set_push_kinds("abc", &set("file_received", false))
            .expect("off");
        db.set_push_kinds("abc", &set("file_received", true))
            .expect("on");
        assert!(db.push_kinds_for("abc").expect("read")["file_received"]);
    }

    #[test]
    fn a_kind_turned_off_is_left_out_of_that_kind_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = test_db(&dir);
        db.upsert_push_subscription(&sub("laptop")).expect("sub");
        db.upsert_push_subscription(&sub("phone")).expect("sub");
        db.set_push_kinds("laptop", &set("graph_blocked", false))
            .expect("off");
        let blocked: Vec<String> = db
            .list_push_subscriptions_for_kind("graph_blocked")
            .expect("list")
            .into_iter()
            .map(|s| s.device_id)
            .collect();
        assert_eq!(blocked, vec!["phone".to_string()]);
        let failed = db
            .list_push_subscriptions_for_kind("graph_failed")
            .expect("list");
        assert_eq!(failed.len(), 2, "the other kinds still reach both devices");
    }

    #[test]
    fn agent_message_is_the_last_choosable_kind() {
        assert_eq!(PUSH_KINDS.len(), 6);
        assert_eq!(PUSH_KINDS[5], "agent_message");
    }

    #[test]
    fn a_kind_outside_the_choosable_six_reaches_every_device() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = test_db(&dir);
        db.upsert_push_subscription(&sub("laptop")).expect("sub");
        db.set_push_kinds("laptop", &set("graph_approval", false))
            .expect("off");
        let all = db
            .list_push_subscriptions_for_kind("workspace_approval")
            .expect("list");
        assert_eq!(all.len(), 1);
    }

    #[test]
    fn choices_survive_a_reopen_and_the_subscription_with_them() {
        let dir = tempfile::tempdir().expect("tempdir");
        {
            let db = test_db(&dir);
            db.upsert_push_subscription(&sub("laptop")).expect("sub");
            db.set_push_kinds("laptop", &set("graph_completed", false))
                .expect("off");
        }
        let db = test_db(&dir);
        assert!(!db.push_kinds_for("laptop").expect("read")["graph_completed"]);
        assert!(db.get_push_subscription("laptop").expect("get").is_some());
    }

    #[test]
    fn subscribing_again_and_unsubscribing_keep_the_choice() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = test_db(&dir);
        db.set_push_kinds("laptop", &set("graph_approval", false))
            .expect("off");
        db.upsert_push_subscription(&sub("laptop")).expect("sub");
        db.upsert_push_subscription(&sub("laptop"))
            .expect("sub again");
        assert!(!db.push_kinds_for("laptop").expect("read")["graph_approval"]);
        db.delete_push_subscription("laptop").expect("unsub");
        assert!(!db.push_kinds_for("laptop").expect("read")["graph_approval"]);
    }

    #[test]
    fn deleting_the_choices_restores_the_defaults() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = test_db(&dir);
        db.set_push_kinds("laptop", &set("graph_failed", false))
            .expect("off");
        assert!(db.delete_push_kinds("laptop").expect("delete"));
        assert_eq!(db.push_kinds_for("laptop").expect("read"), all_on());
        assert!(!db.delete_push_kinds("laptop").expect("delete again"));
    }
}
