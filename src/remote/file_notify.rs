//! `file_received` notifications and the notification centre's live events.
//!
//! A file an agent places on a session's shelf raises one notification per
//! batch: files reaching the same shelf within the window of the first one
//! form a single batch, raised when the window ends. The host shelf is keyed
//! by the empty string and titled "Canopy". Open batches persist in
//! `daemon_state`, so a daemon that stops mid-window raises them at its next
//! start ([`FileBatcher::raise_pending`]).
//!
//! Failures are logged and never fail the file delivery.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::application::ports::StateRepository;
use crate::db::notifications::{NewNotification, NotificationRow};
use crate::db::Database;
use crate::remote::push_notify::store_and_fan_out;
use crate::sessions::HubEvent;

/// How long files reaching the same shelf are batched into one notification.
pub const WINDOW: Duration = Duration::from_secs(10);
/// The shelf key of the host shelf (no session).
const HOST_KEY: &str = "";
/// The title of a notification about the host shelf.
pub const HOST_TITLE: &str = "Canopy";
/// Notification kind of a file an agent sent.
pub const KIND_FILE_RECEIVED: &str = "file_received";
/// `daemon_state` key holding every open batch as one JSON map.
const PENDING_KEY: &str = "pending_file_batches";

/// The live-event sender of the hub, registered once when the shelf is
/// attached to it. Stored notifications are published here as
/// `HubEvent::Notification`, from whichever path raised them.
static EVENTS: Mutex<Option<broadcast::Sender<HubEvent>>> = Mutex::new(None);

/// Register the hub's event sender for notification publishing.
pub fn attach_events(sender: broadcast::Sender<HubEvent>) {
    *EVENTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(sender);
}

/// Broadcast one stored notification, with the unread count after it, to
/// every connected browser that may see it (the owner's, via the bridge).
pub fn publish_stored(db: &Database, row: &NotificationRow) {
    let unread = db.unread_notification_count().unwrap_or_else(|err| {
        tracing::warn!("notifications: could not count unread: {err:#}");
        0
    });
    let sender = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(sender) = sender.as_ref() {
        let _ = sender.send(HubEvent::Notification {
            item: Box::new(row.clone()),
            unread,
        });
    }
}

/// The shelf batch being collected: how many files, the first file's name
/// (shown when there is only one), the last file's id and when it opened
/// (unix milliseconds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Batch {
    count: usize,
    first_name: String,
    last_file_id: String,
    opened_ms: i64,
}

/// Collects agent-sent shelf files into per-shelf batches and raises one
/// `file_received` notification per batch when its window ends.
pub struct FileBatcher {
    window: Duration,
    db: Arc<Database>,
    canopy_dir: PathBuf,
    /// Serialises the read-modify-write of the persisted batch map.
    gate: Mutex<()>,
}

impl FileBatcher {
    /// A batcher with the production [`WINDOW`].
    pub fn new(db: Arc<Database>, canopy_dir: PathBuf) -> Arc<Self> {
        Self::with_window(db, canopy_dir, WINDOW)
    }

    /// A batcher with an explicit window, for tests.
    pub fn with_window(db: Arc<Database>, canopy_dir: PathBuf, window: Duration) -> Arc<Self> {
        Arc::new(Self {
            window,
            db,
            canopy_dir,
            gate: Mutex::new(()),
        })
    }

    /// Record one agent-sent file on `session_id`'s shelf (`None` = host).
    /// A batch opened here starts a timer; every add also arms a timer that
    /// flushes the batch once its window has really ended, so a batch left
    /// by another process still closes on time.
    pub fn add(self: &Arc<Self>, session_id: Option<&str>, name: &str, file_id: &str) {
        let key = session_id.unwrap_or(HOST_KEY).to_string();
        let mut due = None;
        {
            let _gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            let mut batches = self.load();
            let now = now_ms();
            let window_ms = i64::try_from(self.window.as_millis()).unwrap_or(i64::MAX);
            // A batch whose window already ended closes before this file
            // joins anything: it cannot be swept into the old notification.
            if batches
                .get(&key)
                .is_some_and(|batch| now >= batch.opened_ms.saturating_add(window_ms))
            {
                due = batches.remove(&key);
            }
            let batch = batches.entry(key.clone()).or_insert_with(|| Batch {
                count: 0,
                first_name: name.to_string(),
                last_file_id: String::new(),
                opened_ms: now,
            });
            batch.count += 1;
            batch.last_file_id = file_id.to_string();
            self.save(&batches);
        }
        if let Some(batch) = due {
            self.raise(&key, &batch);
        }
        let this = Arc::clone(self);
        std::thread::spawn(move || {
            std::thread::sleep(this.window);
            this.flush_if_due(&key);
        });
    }

    /// Open batches (for tests).
    #[cfg(test)]
    pub fn pending(&self) -> usize {
        self.load().len()
    }

    /// Raise every batch still open from an earlier run, now. Called once at
    /// daemon start: the window of a batch cut short by a stop has ended.
    pub fn raise_pending(&self) {
        let leftovers = {
            let _gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            let batches = self.load();
            self.save(&HashMap::new());
            batches
        };
        for (key, batch) in leftovers {
            self.raise(&key, &batch);
        }
    }

    /// Close one shelf's batch if its window has ended, and raise it.
    fn flush_if_due(&self, key: &str) {
        let due = {
            let _gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            let mut batches = self.load();
            let window_ms = i64::try_from(self.window.as_millis()).unwrap_or(i64::MAX);
            match batches.get(key) {
                Some(batch) if now_ms() >= batch.opened_ms.saturating_add(window_ms) => {
                    let batch = batch.clone();
                    batches.remove(key);
                    self.save(&batches);
                    Some(batch)
                }
                _ => None,
            }
        };
        if let Some(batch) = due {
            self.raise(key, &batch);
        }
    }

    /// Store and send the notification of one closed batch.
    fn raise(&self, key: &str, batch: &Batch) {
        let session_id = (key != HOST_KEY).then(|| key.to_string());
        let new = NewNotification {
            kind: KIND_FILE_RECEIVED.to_string(),
            title: self.title_for(session_id.as_deref()),
            body: body_for(batch),
            graph_id: None,
            session_id,
            file_id: Some(batch.last_file_id.clone()),
        };
        // `store_and_fan_out` publishes the stored row to the browsers.
        store_and_fan_out(&self.db, &self.canopy_dir, &new);
    }

    /// The persisted batch map; an unreadable map starts empty (logged).
    fn load(&self) -> HashMap<String, Batch> {
        match self.db.get_state(PENDING_KEY) {
            Ok(Some(raw)) => serde_json::from_str(&raw).unwrap_or_else(|err| {
                tracing::warn!("notifications: pending file batches unreadable: {err}");
                HashMap::new()
            }),
            Ok(None) => HashMap::new(),
            Err(err) => {
                tracing::warn!("notifications: could not read pending file batches: {err:#}");
                HashMap::new()
            }
        }
    }

    /// Persist the batch map; a failure is logged.
    fn save(&self, batches: &HashMap<String, Batch>) {
        let raw = serde_json::to_string(batches).unwrap_or_else(|_| "{}".to_string());
        if let Err(err) = self.db.set_state(PENDING_KEY, &raw) {
            tracing::warn!("notifications: could not persist pending file batches: {err:#}");
        }
    }

    /// The session's name, or "Canopy" for the host shelf.
    fn title_for(&self, session_id: Option<&str>) -> String {
        let Some(id) = session_id else {
            return HOST_TITLE.to_string();
        };
        match self.db.get_interactive_session(id) {
            Ok(Some(session)) if !session.name.is_empty() => session.name,
            Ok(_) => "unnamed session".to_string(),
            Err(err) => {
                tracing::warn!("notifications: could not read session name: {err:#}");
                "unnamed session".to_string()
            }
        }
    }
}

/// Current time in unix milliseconds.
fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// "Sent you <name>" for one file, "Sent you <n> files" for more.
fn body_for(batch: &Batch) -> String {
    if batch.count == 1 {
        format!("Sent you {}", batch.first_name)
    } else {
        format!("Sent you {} files", batch.count)
    }
}

#[cfg(test)]
#[path = "file_notify_tests.rs"]
mod tests;
