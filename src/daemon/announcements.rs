use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::application::notification_service::NotificationService;
use crate::application::ports::StateRepository;
use crate::db::Database;
use crate::domain::announcement_inbox::{self as inbox, Announcement};

const FEED_URL: &str = "https://announcements.univerlab.org/?limit=10";
const POLL_INTERVAL: Duration = Duration::from_secs(3600);
const SEEN_IDS_STATE_KEY: &str = "announcements_seen";
const SEEN_IDS_CAP: usize = 1000;
const SEEN_IDS_PRUNE_TARGET: usize = 500;

/// One page of the public announcements feed, newest first. Unknown
/// fields (`total`, `hasMore`, per-entry extras) are ignored.
#[derive(Debug, Clone, Deserialize)]
struct Feed {
    #[serde(default)]
    entries: Vec<FeedEntry>,
}

/// One feed entry. `id` and `title` stay optional so an entry missing
/// either is skipped while the rest still process; anything extra the
/// service sends is ignored.
#[derive(Debug, Clone, Deserialize)]
struct FeedEntry {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
}

pub(crate) struct AnnouncementsClient {
    store: Arc<dyn StateRepository + Send + Sync>,
    notification_service: Arc<dyn NotificationService>,
    http: reqwest::Client,
    feed_url: String,
}

impl AnnouncementsClient {
    pub(crate) fn new(
        db: Arc<Database>,
        notification_service: Arc<dyn NotificationService>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(format!("canopy/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            store: db,
            notification_service,
            http,
            feed_url: FEED_URL.to_string(),
        }
    }

    #[cfg(test)]
    fn with_feed_url(mut self, url: &str) -> Self {
        self.feed_url = url.to_string();
        self
    }

    #[cfg(test)]
    fn with_store(mut self, store: Arc<dyn StateRepository + Send + Sync>) -> Self {
        self.store = store;
        self
    }

    pub(crate) fn start(self: Arc<Self>) -> CancellationToken {
        let cancel = CancellationToken::new();
        let cancel_run = cancel.clone();
        let client = Arc::clone(&self);
        tokio::spawn(async move {
            tracing::info!("Announcements client started");
            client.run_loop(cancel_run).await;
            tracing::info!("Announcements client stopped");
        });
        cancel
    }

    async fn run_loop(&self, cancel: CancellationToken) {
        // The first tick fires immediately, so the feed is read once at
        // startup and then once an hour.
        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        let mut already_warned = false;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = ticker.tick() => self.poll_once(&mut already_warned).await,
            }
        }
    }

    async fn poll_once(&self, already_warned: &mut bool) {
        let entries = match self.fetch_feed().await {
            Ok(feed) => {
                *already_warned = false;
                feed.entries
            }
            Err(reason) => {
                if !*already_warned {
                    tracing::warn!(
                        "Announcements feed read failed ({reason}); will retry at the normal interval"
                    );
                    *already_warned = true;
                }
                return;
            }
        };

        if self.never_polled_successfully() {
            // First successful read of this installation: remember what is
            // there and notify nothing.
            let ids: Vec<String> = entries.iter().filter_map(|e| e.id.clone()).collect();
            self.save_seen_ids(&ids);
            return;
        }

        // The feed arrives newest first; keep oldest first.
        let mut seen = self.load_seen_ids();
        let mut fresh = Vec::new();
        for entry in entries.iter().rev() {
            let (Some(id), Some(title)) = (entry.id.as_deref(), entry.title.as_deref()) else {
                continue;
            };
            if seen.iter().any(|s| s == id) {
                continue;
            }
            seen.push(id.to_string());
            let body = entry.body.as_deref().unwrap_or_default();
            fresh.push(Announcement::sanitized(id, title, body));
        }
        if fresh.is_empty() {
            return;
        }

        // The pending list is the record that the person will see the
        // announcement, so it is saved first: a failed save leaves the ids
        // unseen and the next poll tries again.
        let mut pending = inbox::load(self.store.as_ref());
        inbox::append_new(&mut pending, fresh.iter().cloned());
        if let Err(reason) = inbox::save(self.store.as_ref(), &pending) {
            tracing::warn!(
                "Announcements could not be queued ({reason}); will retry at the next read"
            );
            return;
        }
        self.save_seen_ids(&seen);

        // A desktop notification is best effort and never changes what is seen.
        for announcement in &fresh {
            self.notification_service
                .notify_announcement(&announcement.title, &announcement.body);
        }
    }

    async fn fetch_feed(&self) -> Result<Feed, String> {
        let response = self
            .http
            .get(&self.feed_url)
            .send()
            .await
            .map_err(|e| format!("request failed: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("unexpected status: {status}"));
        }
        response
            .json::<Feed>()
            .await
            .map_err(|e| format!("unreadable feed body: {e}"))
    }

    fn never_polled_successfully(&self) -> bool {
        self.store
            .get_state(SEEN_IDS_STATE_KEY)
            .ok()
            .flatten()
            .is_none()
    }

    #[cfg(test)]
    fn is_already_seen(&self, id: &str) -> bool {
        self.load_seen_ids().iter().any(|seen| seen == id)
    }

    #[cfg(test)]
    fn mark_seen(&self, id: &str) {
        let mut seen = self.load_seen_ids();
        if seen.iter().any(|s| s == id) {
            return;
        }
        seen.push(id.to_string());
        self.save_seen_ids(&seen);
    }

    /// Seen announcement IDs in the order they were first observed: oldest at
    /// the front. Order matters so pruning can drop the oldest and keep the
    /// most recent — a `HashSet` round-trip would lose it and prune at random.
    fn load_seen_ids(&self) -> Vec<String> {
        self.store
            .get_state(SEEN_IDS_STATE_KEY)
            .ok()
            .flatten()
            .and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok())
            .unwrap_or_default()
    }

    fn save_seen_ids(&self, ids: &[String]) {
        let pruned: &[String] = if ids.len() > SEEN_IDS_CAP {
            &ids[ids.len() - SEEN_IDS_PRUNE_TARGET..]
        } else {
            ids
        };
        if let Ok(json) = serde_json::to_string(pruned) {
            let _ = self.store.set_state(SEEN_IDS_STATE_KEY, &json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::graph_install::stub::{StubCatalogue, StubRoute};
    use super::*;
    use crate::application::notification_service::{GraphFinishOutcome, NotificationService};
    use crate::db::Database;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tempfile::tempdir;

    fn test_db() -> Database {
        let dir = tempdir().unwrap();
        Database::new(&dir.path().join("test.db")).unwrap()
    }

    fn feed_url(stub: &StubCatalogue) -> String {
        format!("{}/?limit=10", stub.base_url())
    }

    fn routes(pairs: Vec<(&str, StubRoute)>) -> HashMap<String, StubRoute> {
        pairs
            .into_iter()
            .map(|(path, route)| (path.to_string(), route))
            .collect()
    }

    fn client(db: Arc<Database>, url: &str) -> (AnnouncementsClient, Arc<RecordingService>) {
        let notifications = Arc::new(RecordingService::default());
        let client =
            AnnouncementsClient::new(db, Arc::clone(&notifications) as Arc<_>).with_feed_url(url);
        (client, notifications)
    }

    #[derive(Default)]
    struct RecordingService {
        announcements: Mutex<Vec<(String, String)>>,
        /// When set, desktop sends fail silently: nothing is delivered.
        desktop_fails: bool,
    }

    /// Store whose pending-list write always fails; every other key passes through.
    struct FailingPending(Arc<Database>);

    impl StateRepository for FailingPending {
        fn set_state(&self, key: &str, value: &str) -> anyhow::Result<()> {
            if key == inbox::PENDING_STATE_KEY {
                anyhow::bail!("disk full");
            }
            self.0.set_state(key, value)
        }

        fn get_state(&self, key: &str) -> anyhow::Result<Option<String>> {
            self.0.get_state(key)
        }
    }

    impl RecordingService {
        fn announcement_count(&self) -> usize {
            self.announcements.lock().unwrap().len()
        }

        fn titles(&self) -> Vec<String> {
            self.announcements
                .lock()
                .unwrap()
                .iter()
                .map(|(title, _)| title.clone())
                .collect()
        }
    }

    impl NotificationService for RecordingService {
        fn notify_task_completed(&self, _t: &str, _s: bool, _e: Option<i32>) {}
        fn notify_task_failed(&self, _t: &str, _e: i32, _m: &str) {}
        fn notify_watcher_triggered(&self, _w: &str, _p: &str, _e: &str) {}
        fn notify_agent_failed(&self, _a: &str, _c: &str, _e: i32, _o: &str) {}
        fn notify_graph_started(&self, _l: &str, _s: usize, _r: bool, _f: Option<&str>) {}
        fn notify_spec_completed(
            &self,
            _l: &str,
            _s: &str,
            _d: usize,
            _t: usize,
            _n: Option<&str>,
        ) {
        }
        fn notify_graph_finished(&self, _l: &str, _o: GraphFinishOutcome<'_>) {}
        fn notify_graph_completion_hook_failed(&self, _l: &str, _e: &str) {}
        fn notify_announcement(&self, title: &str, body: &str) {
            if self.desktop_fails {
                return;
            }
            self.announcements
                .lock()
                .unwrap()
                .push((title.to_string(), body.to_string()));
        }
    }

    fn entry(id: &str, title: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "date": "2026-09-01T12:00:00Z",
            "title": title,
            "body": format!("body of {title}"),
            "type": "tip",
            "topic": "general",
        })
    }

    #[test]
    fn feed_entry_parse_ignores_extras_and_skips_id_or_title_less_entries() {
        let json = serde_json::json!({
            "entries": [
                {"id": "a", "date": "2026-01-01", "title": "A", "body": "x",
                 "title_es": "A es", "body_es": "x es", "type": "tip",
                 "topic": "t", "link": "l", "roadmap_id": "r",
                 "future_field": 42},
                {"date": "2026-01-02", "title": "NoId", "body": "x"},
                {"id": "no-title", "date": "2026-01-03", "body": "x"},
                {"id": "b", "date": "2026-01-04", "title": "B"},
            ],
            "total": 4,
            "hasMore": false,
            "next_page_token": "zzz",
        });
        let feed: Feed = serde_json::from_value(json).expect("feed parses with extras");
        assert_eq!(feed.entries.len(), 4);
        assert_eq!(feed.entries[0].id.as_deref(), Some("a"));
        assert_eq!(feed.entries[0].title.as_deref(), Some("A"));
        assert!(feed.entries[1].id.is_none());
        assert!(feed.entries[2].title.is_none());
        // A missing body defaults to none rather than failing the entry.
        assert!(feed.entries[3].body.is_none());
    }

    #[tokio::test]
    async fn unseen_entries_notify_oldest_first_with_title_and_body() {
        let stub = StubCatalogue::start(routes(vec![(
            "/",
            StubRoute::ok(
                &serde_json::json!({ "entries": [entry("new", "New"), entry("mid", "Mid"), entry("old", "Old")],
                    "total": 3, "hasMore": false })
                .to_string(),
            ),
        )]));
        let db = Arc::new(test_db());
        let (client, notifications) = client(Arc::clone(&db), &feed_url(&stub));
        // Pretend an earlier poll already saw the oldest entry.
        client.save_seen_ids(&["old".to_string()]);

        client.poll_once(&mut false).await;

        assert_eq!(
            notifications.titles(),
            vec!["Mid".to_string(), "New".to_string()]
        );
        let bodies: Vec<String> = notifications
            .announcements
            .lock()
            .unwrap()
            .iter()
            .map(|(_, body)| body.clone())
            .collect();
        assert_eq!(
            bodies,
            vec!["body of Mid".to_string(), "body of New".to_string()]
        );
        assert!(client.is_already_seen("mid"));
        assert!(client.is_already_seen("new"));
    }

    #[tokio::test]
    async fn id_or_title_less_entries_are_skipped_and_the_rest_still_process() {
        let stub = StubCatalogue::start(routes(vec![(
            "/",
            StubRoute::ok(
                &serde_json::json!({ "entries": [
                        {"date": "2026-01-02", "title": "NoId", "body": "x"},
                        {"id": "no-title", "date": "2026-01-03", "body": "x"},
                        entry("good", "Good"),
                    ], "total": 3, "hasMore": false })
                .to_string(),
            ),
        )]));
        let db = Arc::new(test_db());
        let (client, notifications) = client(Arc::clone(&db), &feed_url(&stub));
        client.save_seen_ids(&[]);

        client.poll_once(&mut false).await;

        assert_eq!(notifications.titles(), vec!["Good".to_string()]);
        assert_eq!(notifications.announcement_count(), 1);
    }

    #[tokio::test]
    async fn first_successful_read_seeds_seen_ids_without_notifying() {
        let stub = StubCatalogue::start(routes(vec![(
            "/",
            StubRoute::ok(
                &serde_json::json!({ "entries": [entry("n1", "First"), entry("n2", "Second")],
                    "total": 2, "hasMore": false })
                .to_string(),
            ),
        )]));
        let db = Arc::new(test_db());
        let (client, notifications) = client(Arc::clone(&db), &feed_url(&stub));

        client.poll_once(&mut false).await;

        assert_eq!(notifications.announcement_count(), 0);
        assert!(client.is_already_seen("n1"));
        assert!(client.is_already_seen("n2"));

        // The next poll sees nothing new, so it stays silent too.
        client.poll_once(&mut false).await;
        assert_eq!(notifications.announcement_count(), 0);
    }

    #[tokio::test]
    async fn error_status_and_garbage_body_notify_nothing_and_change_no_ids() {
        let failing = StubCatalogue::start(routes(vec![(
            "/",
            StubRoute {
                status: 500,
                headers: Vec::new(),
                body: b"boom".to_vec(),
            },
        )]));
        let garbage = StubCatalogue::start(routes(vec![("/", StubRoute::ok("this is not json"))]));
        let db = Arc::new(test_db());
        let seed = AnnouncementsClient::new(Arc::clone(&db), Arc::new(RecordingService::default()));
        seed.save_seen_ids(&["old".to_string()]);

        let (bad_status, bad_notifications) = client(Arc::clone(&db), &feed_url(&failing));
        let mut warned = false;
        bad_status.poll_once(&mut warned).await;
        // A second failure stays silent in the log: the flag is already set.
        bad_status.poll_once(&mut warned).await;
        assert!(warned);

        let (bad_body, _) = client(Arc::clone(&db), &feed_url(&garbage));
        bad_body.poll_once(&mut warned).await;

        assert_eq!(bad_notifications.announcement_count(), 0);
        assert_eq!(seed.load_seen_ids(), vec!["old".to_string()]);

        // The next read at the normal interval works again.
        let healthy = StubCatalogue::start(routes(vec![(
            "/",
            StubRoute::ok(
                &serde_json::json!({ "entries": [entry("fresh", "Fresh")],
                    "total": 1, "hasMore": false })
                .to_string(),
            ),
        )]));
        let (recovered, recovered_notifications) = client(Arc::clone(&db), &feed_url(&healthy));
        recovered.poll_once(&mut warned).await;
        assert!(!warned);
        assert_eq!(recovered_notifications.titles(), vec!["Fresh".to_string()]);
    }

    #[test]
    fn seen_ids_persisted_via_db_state() {
        let db = test_db();
        let client = AnnouncementsClient::new(Arc::new(db), Arc::new(RecordingService::default()));

        client.save_seen_ids(&["id-1".to_string(), "id-2".to_string()]);

        let loaded = client.load_seen_ids();
        assert!(loaded.iter().any(|s| s == "id-1"));
        assert!(loaded.iter().any(|s| s == "id-2"));
        assert_eq!(loaded.len(), 2);

        client.mark_seen("id-3");
        let loaded2 = client.load_seen_ids();
        assert!(loaded2.iter().any(|s| s == "id-1"));
        assert!(loaded2.iter().any(|s| s == "id-2"));
        assert!(loaded2.iter().any(|s| s == "id-3"));
        assert_eq!(loaded2.len(), 3);

        // Re-marking a known id is a no-op, not a duplicate.
        client.mark_seen("id-3");
        assert_eq!(client.load_seen_ids().len(), 3);
    }

    #[test]
    fn save_seen_ids_prunes_oldest_and_keeps_most_recent() {
        let db = test_db();
        let client = AnnouncementsClient::new(Arc::new(db), Arc::new(RecordingService::default()));

        let ids: Vec<String> = (0..SEEN_IDS_CAP + 10).map(|i| format!("id-{i}")).collect();
        client.save_seen_ids(&ids);

        let loaded = client.load_seen_ids();
        assert_eq!(loaded.len(), SEEN_IDS_PRUNE_TARGET);
        assert!(loaded
            .iter()
            .any(|s| s == &format!("id-{}", SEEN_IDS_CAP + 9)));
        assert!(!loaded.iter().any(|s| s == "id-0"));
    }

    #[test]
    fn is_already_seen_returns_false_for_unknown_id() {
        let db = test_db();
        let client = AnnouncementsClient::new(Arc::new(db), Arc::new(RecordingService::default()));
        assert!(!client.is_already_seen("unknown-id"));
    }

    #[test]
    fn mark_seen_makes_id_seen() {
        let db = test_db();
        let client = AnnouncementsClient::new(Arc::new(db), Arc::new(RecordingService::default()));
        client.mark_seen("new-id");
        assert!(client.is_already_seen("new-id"));
    }

    #[tokio::test]
    async fn request_sends_the_canopy_user_agent_and_hits_the_feed_path() {
        let stub = StubCatalogue::start(routes(vec![(
            "/",
            StubRoute::ok(r#"{"entries":[],"total":0,"hasMore":false}"#),
        )]));
        let db = Arc::new(test_db());
        let (client, _) = client(Arc::clone(&db), &feed_url(&stub));

        client.poll_once(&mut false).await;

        let hits = stub.hits();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].target, "/?limit=10");
        let agent = hits[0].user_agent.clone().expect("User-Agent is sent");
        assert!(agent.starts_with("canopy/"), "{agent}");
    }

    #[tokio::test]
    async fn announcement_with_duplicate_id_is_not_notified_twice() {
        let stub = StubCatalogue::start(routes(vec![(
            "/",
            StubRoute::ok(
                &serde_json::json!({ "entries": [entry("dup", "Hello")],
                    "total": 1, "hasMore": false })
                .to_string(),
            ),
        )]));
        let db = Arc::new(test_db());
        let (client, notifications) = client(Arc::clone(&db), &feed_url(&stub));
        client.save_seen_ids(&[]);

        client.poll_once(&mut false).await;
        client.poll_once(&mut false).await;

        assert_eq!(notifications.announcement_count(), 1);
    }

    #[tokio::test]
    async fn first_read_queues_nothing_for_the_panel() {
        let stub = StubCatalogue::start(routes(vec![(
            "/",
            StubRoute::ok(
                &serde_json::json!({ "entries": [entry("old-1", "Old")],
                    "total": 1, "hasMore": false })
                .to_string(),
            ),
        )]));
        let db = Arc::new(test_db());
        let (client, _) = client(Arc::clone(&db), &feed_url(&stub));

        client.poll_once(&mut false).await;

        assert!(inbox::load(db.as_ref()).is_empty());
    }

    #[tokio::test]
    async fn new_entries_land_in_pending_oldest_first_and_in_seen() {
        let stub = StubCatalogue::start(routes(vec![(
            "/",
            StubRoute::ok(
                &serde_json::json!({ "entries": [entry("new", "New"), entry("old", "Old")],
                    "total": 2, "hasMore": false })
                .to_string(),
            ),
        )]));
        let db = Arc::new(test_db());
        let (client, notifications) = client(Arc::clone(&db), &feed_url(&stub));
        client.save_seen_ids(&["seeded".to_string()]);

        client.poll_once(&mut false).await;

        let pending: Vec<String> = inbox::load(db.as_ref())
            .into_iter()
            .map(|item| item.id)
            .collect();
        assert_eq!(pending, vec!["old".to_string(), "new".to_string()]);
        assert!(client.is_already_seen("old"));
        assert!(client.is_already_seen("new"));
        assert_eq!(notifications.titles().len(), 2);
    }

    #[tokio::test]
    async fn pending_text_has_control_characters_removed() {
        let stub = StubCatalogue::start(routes(vec![(
            "/",
            StubRoute::ok(
                &serde_json::json!({ "entries": [
                        {"id": "esc", "date": "2026-09-01", "title": "Hi\u{1b}[2J", "body": "line\none"},
                    ], "total": 1, "hasMore": false })
                .to_string(),
            ),
        )]));
        let db = Arc::new(test_db());
        let (client, _) = client(Arc::clone(&db), &feed_url(&stub));
        client.save_seen_ids(&[]);

        client.poll_once(&mut false).await;

        let pending = inbox::load(db.as_ref());
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].title, "Hi[2J");
        assert_eq!(pending[0].body, "lineone");
    }

    #[tokio::test]
    async fn failed_pending_save_leaves_seen_unchanged() {
        let stub = StubCatalogue::start(routes(vec![(
            "/",
            StubRoute::ok(
                &serde_json::json!({ "entries": [entry("new", "New")],
                    "total": 1, "hasMore": false })
                .to_string(),
            ),
        )]));
        let db = Arc::new(test_db());
        let (client, notifications) = client(Arc::clone(&db), &feed_url(&stub));
        let client = client.with_store(Arc::new(FailingPending(Arc::clone(&db))));
        client.save_seen_ids(&["seeded".to_string()]);

        client.poll_once(&mut false).await;

        assert!(!client.is_already_seen("new"));
        assert_eq!(client.load_seen_ids(), vec!["seeded".to_string()]);
        assert_eq!(notifications.announcement_count(), 0);
        assert!(inbox::load(db.as_ref()).is_empty());
    }

    #[tokio::test]
    async fn failed_desktop_send_does_not_change_seen_or_pending() {
        let stub = StubCatalogue::start(routes(vec![(
            "/",
            StubRoute::ok(
                &serde_json::json!({ "entries": [entry("new", "New")],
                    "total": 1, "hasMore": false })
                .to_string(),
            ),
        )]));
        let db = Arc::new(test_db());
        let silent = Arc::new(RecordingService {
            desktop_fails: true,
            ..Default::default()
        });
        let client = AnnouncementsClient::new(Arc::clone(&db), Arc::clone(&silent) as Arc<_>)
            .with_feed_url(&feed_url(&stub));
        client.save_seen_ids(&["seeded".to_string()]);

        client.poll_once(&mut false).await;

        assert!(client.is_already_seen("new"));
        let pending: Vec<String> = inbox::load(db.as_ref())
            .into_iter()
            .map(|item| item.id)
            .collect();
        assert_eq!(pending, vec!["new".to_string()]);
        assert_eq!(silent.announcement_count(), 0);
    }
}
