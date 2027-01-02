//! CM51: a hand edit to `config.toml` takes effect without a restart.
//!
//! The watcher never writes the file. It re-reads it, validates every key and
//! keeps the previous effective value for anything invalid, then publishes a
//! `settings_changed` revision so a running TUI re-reads what it renders.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use crate::application::ports::StateRepository;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;
use crate::domain::settings::apply_env_overrides;
use crate::domain::settings::inspect;

/// DB state row publishing "the settings changed": `<n>|<key1,key2>`.
pub const SETTINGS_REVISION_KEY: &str = "settings_revision";

/// Test-only count of config-touching events the watcher reacted to, per
/// canopy dir, so a test can prove reads trigger nothing even though an
/// unchanged file publishes no revision either way.
#[cfg(test)]
static CONFIG_EVENTS: Mutex<std::collections::BTreeMap<PathBuf, usize>> =
    Mutex::new(std::collections::BTreeMap::new());

/// Quiet period that must pass before a burst of file events is acted on.
const DEBOUNCE: Duration = Duration::from_secs(1);

/// Bump the settings revision, carrying the changed keys so a consumer knows
/// what to re-read (D4).
pub fn publish_revision(db: &Database, keys: &[String]) {
    let next = db
        .get_state(SETTINGS_REVISION_KEY)
        .ok()
        .flatten()
        .and_then(|value| value.split('|').next().and_then(|n| n.parse::<u64>().ok()))
        .unwrap_or(0)
        + 1;
    let _ = db.set_state(SETTINGS_REVISION_KEY, &format!("{next}|{}", keys.join(",")));
}

/// Watch `config.toml` for hand edits and publish the changed keys.
pub fn spawn(canopy_dir: PathBuf, db: Arc<Database>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let watcher = match RecommendedWatcher::new(
        move |res: Result<notify::Event, notify::Error>| {
            let _ = tx.send(res);
        },
        notify::Config::default(),
    ) {
        Ok(watcher) => watcher,
        Err(error) => {
            eprintln!("config watch: could not start watcher: {error}");
            return;
        }
    };
    let Some(watcher) = watch_dir(watcher, &canopy_dir) else {
        return;
    };

    std::thread::spawn(move || {
        // Holding the watcher alive for the life of the thread.
        let _watcher: RecommendedWatcher = watcher;
        let prev = Mutex::new(CanopyConfig::load(&canopy_dir));
        while let Ok(event) = rx.recv() {
            if !crate::domain::config_cache::touches_config(&event, &canopy_dir) {
                continue;
            }
            #[cfg(test)]
            count_config_event(&canopy_dir);
            drain_until_quiet(&rx);
            apply_hand_edit(&canopy_dir, &db, &prev);
        }
    });
}

fn watch_dir(mut watcher: RecommendedWatcher, canopy_dir: &Path) -> Option<RecommendedWatcher> {
    if let Err(error) = watcher.watch(canopy_dir, RecursiveMode::NonRecursive) {
        eprintln!(
            "config watch: cannot watch {}: {error}",
            canopy_dir.display()
        );
        return None;
    }
    Some(watcher)
}

/// Wait out the burst of events an editor's save produces.
fn drain_until_quiet(rx: &std::sync::mpsc::Receiver<Result<notify::Event, notify::Error>>) {
    let deadline = std::time::Instant::now() + DEBOUNCE;
    loop {
        let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
            return;
        };
        if rx.recv_timeout(remaining).is_err() {
            return;
        }
    }
}

/// Record one event the watcher accepted as a config change. Test-only.
#[cfg(test)]
fn count_config_event(canopy_dir: &Path) {
    let mut counts = CONFIG_EVENTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *counts.entry(canopy_dir.to_path_buf()).or_insert(0) += 1;
}

/// How many config-touching events the watcher reacted to for `canopy_dir`.
/// Test-only.
#[cfg(test)]
fn config_events(canopy_dir: &Path) -> usize {
    CONFIG_EVENTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(canopy_dir)
        .copied()
        .unwrap_or(0)
}

fn apply_hand_edit(canopy_dir: &Path, db: &Database, prev: &Mutex<CanopyConfig>) {
    let path = canopy_dir.join("config.toml");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let mut guard = prev.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (mut effective, problems) = inspect::effective_after_hand_edit(&guard, &text);
    for problem in &problems {
        eprintln!("config: {} invalid: {}", problem.key, problem.reason);
    }
    apply_env_overrides(&mut effective, &|key| std::env::var(key).ok());
    let changed = inspect::diff_keys(&guard, &effective);
    *guard = effective;
    drop(guard);

    if !changed.is_empty() {
        eprintln!("config: settings_changed [{}]", changed.join(", "));
        publish_revision(db, &changed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::settings::apply_env_overrides;
    use crate::domain::settings::inspect::effective_after_hand_edit;
    use tempfile::TempDir;

    #[test]
    fn an_invalid_hand_edit_changes_no_effective_value() {
        let prev = CanopyConfig {
            spec_attempt_limit: 5,
            ..Default::default()
        };
        let (effective, problems) = effective_after_hand_edit(&prev, "spec_attempt_limit = 0\n");
        assert_eq!(problems.len(), 1);
        assert!(
            inspect::diff_keys(&prev, &effective).is_empty(),
            "an invalid value must not count as a change"
        );
    }

    #[test]
    fn env_override_does_not_spuriously_bump_revision_on_hand_edit() {
        let env = |key: &str| match key {
            crate::domain::settings::ENV_RETRY_DELAY_MINUTES => Some("5".to_string()),
            _ => None,
        };
        let mut prev = CanopyConfig {
            scheduler: crate::domain::canopy_config::SchedulerConfig {
                retry_delay_minutes: 10,
                ..Default::default()
            },
            ..Default::default()
        };
        apply_env_overrides(&mut prev, &env);
        let (mut effective, _problems) =
            effective_after_hand_edit(&prev, "scheduler.retry_delay_minutes = 10\n");
        apply_env_overrides(&mut effective, &env);
        let changed = inspect::diff_keys(&prev, &effective);
        assert!(
            changed.is_empty(),
            "an env-driven value that matches the file must not count as a change, got: {changed:?}"
        );
    }

    #[test]
    fn publish_revision_carries_the_changed_keys_and_increments() {
        let dir = TempDir::new().unwrap();
        let db = Database::new(&dir.path().join("state.db")).unwrap();
        publish_revision(&db, &["theme".to_string()]);
        assert_eq!(
            db.get_state(SETTINGS_REVISION_KEY).unwrap().as_deref(),
            Some("1|theme")
        );
        publish_revision(&db, &["theme".to_string(), "pinned_panel_face".to_string()]);
        assert_eq!(
            db.get_state(SETTINGS_REVISION_KEY).unwrap().as_deref(),
            Some("2|theme,pinned_panel_face")
        );
    }

    /// A value the registry accepts that differs from its default, so the
    /// hand edit is a real change.
    const CHANGED_ATTEMPT_LIMIT: usize = 5;

    /// Start the real watcher on a fresh dir and its state DB. `initial` is
    /// written before the watcher starts, so its baseline already holds it.
    fn watched_db(dir: &TempDir, initial: Option<&str>) -> (PathBuf, Arc<Database>) {
        let canopy_dir = dir.path().join(".canopy");
        std::fs::create_dir_all(&canopy_dir).unwrap();
        if let Some(initial) = initial {
            std::fs::write(canopy_dir.join("config.toml"), initial).unwrap();
        }
        let db = Arc::new(Database::new(&dir.path().join("state.db")).unwrap());
        spawn(canopy_dir.clone(), Arc::clone(&db));
        (canopy_dir, db)
    }

    /// Poll the settings revision until it is set, up to 10 s.
    fn wait_for_revision(db: &Database) -> Option<String> {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let revision = db.get_state(SETTINGS_REVISION_KEY).unwrap();
            if revision.is_some() || std::time::Instant::now() >= deadline {
                return revision;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn hand_edit_publishes_revision() {
        let dir = TempDir::new().unwrap();
        let (canopy_dir, db) = watched_db(&dir, None);
        assert_ne!(
            CHANGED_ATTEMPT_LIMIT as i64,
            crate::domain::settings::default_int("spec_attempt_limit"),
            "the edit must change the effective value"
        );
        // The watcher thread loads its baseline asynchronously after spawn;
        // edit only once it has, or the edit would become the baseline.
        std::thread::sleep(Duration::from_millis(500));
        std::fs::write(
            canopy_dir.join("config.toml"),
            format!("spec_attempt_limit = {CHANGED_ATTEMPT_LIMIT}\n"),
        )
        .unwrap();

        let revision =
            wait_for_revision(&db).expect("a hand edit must publish a settings revision");
        assert!(revision.starts_with("1|"), "got {revision}");
        assert!(revision.contains("spec_attempt_limit"), "got {revision}");
    }

    #[test]
    fn reads_of_config_toml_publish_nothing() {
        let dir = TempDir::new().unwrap();
        let (canopy_dir, db) = watched_db(&dir, Some("theme = \"modern\"\n"));

        for _ in 0..5 {
            std::fs::read_to_string(canopy_dir.join("config.toml")).unwrap();
        }
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(
            config_events(&canopy_dir),
            0,
            "reading config.toml must not even reach the hand-edit path"
        );
        assert_eq!(
            db.get_state(SETTINGS_REVISION_KEY).unwrap(),
            None,
            "reading config.toml must publish no settings revision"
        );
    }
}
