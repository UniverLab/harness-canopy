//! Last-valid config cache: a config typo never silently disables remote.
//!
//! [`load`] is the single read path behind [`CanopyConfig::load`]. When
//! `config.toml` fails to parse, the daemon logs the failure and keeps
//! serving the last config that parsed (including `remote.enabled`) until a
//! valid file appears. The fault is recorded in `config.state.json` next to
//! `config.toml` so `remote status` can surface it from another process via
//! [`read_fault_message`]. This module never writes `config.toml` itself.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};

use super::canopy_config::CanopyConfig;
use super::remote_config::RemoteConfig;
use super::settings;

/// Sidecar written next to `config.toml` while it fails to parse; removed
/// again once a valid file is loaded.
const STATE_FILE_NAME: &str = "config.state.json";

/// Last-valid `[remote]` table, rewritten on every valid load so a fresh
/// `remote status` process can report the effective values while the file
/// is broken (its in-memory cache starts empty).
const LAST_VALID_FILE_NAME: &str = "config.last-valid.json";

/// Test-only count of `config.last-valid.json` writes actually performed.
#[cfg(test)]
static LAST_VALID_WRITES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Test-only count of `config.toml` reads performed by `refresh`, per canopy
/// dir, so tests running in parallel under `cargo test` never see each
/// other's reads.
#[cfg(test)]
static DISK_REFRESHES: Mutex<std::collections::BTreeMap<PathBuf, usize>> =
    Mutex::new(std::collections::BTreeMap::new());

/// One cached canopy dir: the last config that parsed, plus fault state.
struct Entry {
    /// The last file content that parsed, WITHOUT env overlays or the legacy
    /// migration — those are applied per return so they stay live.
    config: CanopyConfig,
    /// RFC 3339 instant the file last parsed; `None` when it never did.
    last_valid_at: Option<String>,
    /// The parse failure currently in effect, if any.
    fault: Option<String>,
}

/// Process-wide cache keyed by canopy dir (tests use distinct `TempDir`s).
fn cache() -> &'static Mutex<HashMap<PathBuf, Entry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Entry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Live file watchers plus test-only watched marks, keyed by canopy dir.
/// Watchers are kept here so they are never dropped while the process runs;
/// either map entry means `load` serves the cached config without reading
/// the file.
struct WatchState {
    watchers: HashMap<PathBuf, RecommendedWatcher>,
    marked: HashSet<PathBuf>,
}

fn watch_state() -> &'static Mutex<WatchState> {
    static STATE: OnceLock<Mutex<WatchState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(WatchState {
            watchers: HashMap::new(),
            marked: HashSet::new(),
        })
    })
}

fn lock_watch_state() -> std::sync::MutexGuard<'static, WatchState> {
    watch_state()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn is_watched(canopy_dir: &Path) -> bool {
    let state = lock_watch_state();
    state.watchers.contains_key(canopy_dir) || state.marked.contains(canopy_dir)
}

fn lock_cache() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Entry>> {
    cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What `config.state.json` stores while the file is invalid.
#[derive(Debug, Serialize, Deserialize)]
struct StateFile {
    last_valid_at: Option<String>,
    reason: String,
}

/// Serve `canopy_dir`'s config from the cache from now on, refreshing it
/// whenever `config.toml` changes. Idempotent: calling it twice keeps a
/// single watcher. Call once at daemon startup for the daemon's data dir —
/// every later `load` for that dir then skips the file read, which is what
/// takes `VerdictWatch::for_run` off the disk on the node-spawn hot path.
pub fn watch(canopy_dir: &Path) {
    refresh(canopy_dir);
    if is_watched(canopy_dir) {
        return;
    }
    let dir = canopy_dir.to_path_buf();
    let callback_dir = dir.clone();
    let watcher = match RecommendedWatcher::new(
        move |event: Result<notify::Event, notify::Error>| {
            if touches_config(&event, &callback_dir) {
                refresh(&callback_dir);
            }
        },
        notify::Config::default(),
    ) {
        Ok(watcher) => watcher,
        Err(error) => {
            eprintln!("config cache: cannot watch {}: {error}", dir.display());
            return;
        }
    };
    let mut watcher = watcher;
    if let Err(error) = watcher.watch(&dir, RecursiveMode::NonRecursive) {
        eprintln!("config cache: cannot watch {}: {error}", dir.display());
        return;
    }
    lock_watch_state().watchers.insert(dir, watcher);
}

/// Whether `event` changes `canopy_dir`'s `config.toml`: the one definition
/// shared by the cache watcher and the hand-edit watcher. Creation, removal
/// and data or name changes count (in-place edits, atomic-save renames, the
/// first creation). Reads never count: their access events would feed the
/// refresh they trigger, looping forever.
pub(crate) fn touches_config(
    event: &Result<notify::Event, notify::Error>,
    canopy_dir: &Path,
) -> bool {
    let Ok(event) = event else {
        return false;
    };
    if !changes_content(&event.kind) {
        return false;
    }
    let target = canopy_dir.join("config.toml");
    event.paths.iter().any(|path| path == &target)
}

/// Event kinds that can mean the file's content changed. Access events
/// (open, read, close) and metadata, other or unknown events never do.
fn changes_content(kind: &notify::EventKind) -> bool {
    use notify::event::ModifyKind;
    use notify::EventKind;
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Name(_) | ModifyKind::Any)
    )
}

/// Load the config for `canopy_dir`, keeping the last valid one across
/// unreadable or unparsable files. A missing file on a never-seen dir (fresh
/// install) yields the default silently; a parse failure is logged once, on
/// the transition into the faulted state.
///
/// A watched dir (see `watch`) is served from the cache with no file read;
/// the watcher refreshes it on every `config.toml` change.
pub fn load(canopy_dir: &Path) -> CanopyConfig {
    if is_watched(canopy_dir) {
        return with_overlays(read_fallback(canopy_dir));
    }
    refresh(canopy_dir)
}

/// Re-read `config.toml` from disk now — the file-read half of `load`, kept
/// as its own function so the watcher and the settings writer can refresh
/// on demand. Returns the config `load` would return for an unwatched dir.
pub fn refresh(canopy_dir: &Path) -> CanopyConfig {
    #[cfg(test)]
    count_disk_refresh(canopy_dir);
    let config_path = canopy_dir.join("config.toml");
    let text = std::fs::read_to_string(&config_path).ok();
    let parsed = text.as_deref().map(toml::from_str::<CanopyConfig>);
    let file_config = match parsed {
        None => read_fallback(canopy_dir),
        Some(Ok(mut config)) => match settings::validate::validate_internal_model(&config) {
            Ok(()) => {
                let written = maintenance_enabled_written(text.as_deref().unwrap_or_default());
                config.maintenance.enabled_written = written;
                store_valid(canopy_dir, config)
            }
            Err(reason) => store_fault(canopy_dir, &config_path, &reason),
        },
        Some(Err(error)) => store_fault(canopy_dir, &config_path, &error.to_string()),
    };
    with_overlays(file_config)
}

/// Whether the `[maintenance]` table of this `config.toml` text holds an
/// `enabled` key, whatever its value.
fn maintenance_enabled_written(text: &str) -> bool {
    toml::from_str::<toml::Table>(text)
        .ok()
        .and_then(|table| {
            table
                .get("maintenance")
                .and_then(toml::Value::as_table)
                .map(|maintenance| maintenance.contains_key("enabled"))
        })
        .unwrap_or(false)
}

/// The `config invalid, ...` line for `remote status`, from the sidecar the
/// faulted load wrote; `None` when the config is currently valid.
pub fn read_fault_message(canopy_dir: &Path) -> Option<String> {
    let state = read_state_file(canopy_dir)?;
    let reason: String = state
        .reason
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(120)
        .collect();
    Some(match state.last_valid_at {
        Some(at) => format!("config invalid, using last valid from {at}; config.toml: {reason}"),
        None => format!("config invalid, no last valid config yet; config.toml: {reason}"),
    })
}

/// Read the on-disk fault record, if it parses.
fn read_state_file(canopy_dir: &Path) -> Option<StateFile> {
    let text = std::fs::read_to_string(canopy_dir.join(STATE_FILE_NAME)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Clear the cache and the watched marks. Test-only: the cache is
/// process-wide.
#[cfg(test)]
pub(crate) fn reset() {
    lock_cache().clear();
    let mut state = lock_watch_state();
    state.watchers.clear();
    state.marked.clear();
}

/// Serve `canopy_dir` from the cache without installing a file watcher.
/// Test-only: a live watcher could refresh mid-assertion and make the
/// cached-value assertions flaky. Populates the entry first so `load`
/// serves a real config, not the default.
#[cfg(test)]
pub(crate) fn mark_watched_for_tests(canopy_dir: &Path) {
    refresh(canopy_dir);
    lock_watch_state().marked.insert(canopy_dir.to_path_buf());
}

/// Record one disk read of `canopy_dir`'s `config.toml`. Test-only.
#[cfg(test)]
fn count_disk_refresh(canopy_dir: &Path) {
    let mut counts = DISK_REFRESHES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *counts.entry(canopy_dir.to_path_buf()).or_insert(0) += 1;
}

/// How many times `refresh` has read `canopy_dir`'s `config.toml`. Test-only.
#[cfg(test)]
pub(crate) fn disk_refreshes(canopy_dir: &Path) -> usize {
    DISK_REFRESHES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(canopy_dir)
        .copied()
        .unwrap_or(0)
}

/// Serialize the cache-reset tests: the cache is process-wide, so two
/// `reset()` calls racing under `cargo test` could wipe each other's setup.
/// (Nextest runs each test in its own process; this is for `cargo test`.)
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The file could not be read (missing, or a mid-save rename gap): serve the
/// cached config, or the default on a dir never seen, silently.
fn read_fallback(canopy_dir: &Path) -> CanopyConfig {
    lock_cache()
        .get(canopy_dir)
        .map_or_else(CanopyConfig::default, |entry| entry.config.clone())
}

/// The file parsed: remember it as the new last-valid config, clearing any
/// fault and its sidecar. The sidecar is removed unconditionally: it may be
/// stale from an earlier faulted run in another process, which leaves no
/// in-memory fault here to key the removal on.
fn store_valid(canopy_dir: &Path, config: CanopyConfig) -> CanopyConfig {
    {
        let mut guard = lock_cache();
        guard.insert(
            canopy_dir.to_path_buf(),
            Entry {
                config: config.clone(),
                last_valid_at: Some(chrono::Utc::now().to_rfc3339()),
                fault: None,
            },
        );
    }
    let _ = std::fs::remove_file(canopy_dir.join(STATE_FILE_NAME));
    write_last_valid_if_changed(canopy_dir, &config);
    config
}

/// Rewrite `config.last-valid.json` only when its content would change, so a
/// periodic reload of an unchanged file never touches the disk.
fn write_last_valid_if_changed(canopy_dir: &Path, config: &CanopyConfig) {
    let path = canopy_dir.join(LAST_VALID_FILE_NAME);
    let content = serde_json::to_string(&config.remote).unwrap_or_default();
    if std::fs::read_to_string(&path).is_ok_and(|current| current == content) {
        return;
    }
    #[cfg(test)]
    LAST_VALID_WRITES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let _ = std::fs::write(path, content);
}

/// The last-valid `[remote]` table from disk, if it parses. `None` on any
/// failure: a missing or corrupt file must never break status.
pub fn read_last_valid_remote(canopy_dir: &Path) -> Option<RemoteConfig> {
    let text = std::fs::read_to_string(canopy_dir.join(LAST_VALID_FILE_NAME)).ok()?;
    serde_json::from_str(&text).ok()
}

/// The `(enabled, relay_url)` pair `remote status` reports: the last-valid
/// values the daemon is actually serving while the file is faulted, else
/// the loaded pair. Env overlays touch `[scheduler]` only, so the stored
/// remote table equals the effective one.
pub fn effective_status_remote(canopy_dir: &Path, loaded: &CanopyConfig) -> (bool, String) {
    if read_state_file(canopy_dir).is_none() {
        return (loaded.remote.enabled, loaded.remote.relay_url.clone());
    }
    match read_last_valid_remote(canopy_dir) {
        Some(last) => (last.enabled, last.relay_url),
        None => (loaded.remote.enabled, loaded.remote.relay_url.clone()),
    }
}

/// The file failed to parse: keep serving the cached (or default) config.
/// The error is reported once, on the transition into the faulted state, so
/// the 1 s re-read cannot spam while the file stays broken.
fn store_fault(canopy_dir: &Path, config_path: &Path, reason: &str) -> CanopyConfig {
    let (fallback, transition) = {
        let mut guard = lock_cache();
        let entry = guard
            .entry(canopy_dir.to_path_buf())
            .or_insert_with(|| Entry {
                config: CanopyConfig::default(),
                last_valid_at: None,
                fault: None,
            });
        let fallback = entry.config.clone();
        let transition = if entry.fault.is_none() {
            entry.fault = Some(reason.to_string());
            Some(StateFile {
                last_valid_at: entry.last_valid_at.clone(),
                reason: reason.to_string(),
            })
        } else {
            None
        };
        (fallback, transition)
    };
    if let Some(mut state) = transition {
        // Another process (the daemon) may have recorded a last-valid
        // instant this process never saw: keep its timestamp rather than
        // downgrading the status line to "no last valid config yet".
        if state.last_valid_at.is_none() {
            if let Some(existing) = read_state_file(canopy_dir) {
                state.last_valid_at = existing.last_valid_at;
            }
        }
        eprintln!(
            "config: {} invalid: {}; keeping last valid",
            config_path.display(),
            reason
        );
        let _ = std::fs::write(
            canopy_dir.join(STATE_FILE_NAME),
            serde_json::to_string_pretty(&state).unwrap_or_default(),
        );
    }
    fallback
}

/// Per-return overlays on a stored or default file config: env first, then
/// the legacy migration.
fn with_overlays(mut config: CanopyConfig) -> CanopyConfig {
    // CM51 (D1): the `CANOPY_RETRY_*` variables overlay the `[scheduler]`
    // table. Injected as a closure so tests never touch the process
    // environment.
    settings::apply_env_overrides(&mut config, &|key| std::env::var(key).ok());
    // Migrate legacy single-root field to the new multi-dir vec.
    if config.rag_personal_dirs.is_empty() && !config.rag_personal_root.is_empty() {
        config
            .rag_personal_dirs
            .push(config.rag_personal_root.clone());
    }
    config
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn canopy_dir(dir: &TempDir) -> PathBuf {
        let path = dir.path().join(".canopy");
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn write_config(canopy_dir: &Path, content: &str) {
        std::fs::write(canopy_dir.join("config.toml"), content).unwrap();
    }

    /// The real watcher, not the test mark: an edit made on disk alone
    /// reaches the cache with no explicit refresh. Polled, since inotify
    /// delivery is asynchronous.
    #[test]
    fn watch_refreshes_cache_when_config_file_changes() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let canopy_dir = canopy_dir(&dir);
        write_config(&canopy_dir, "[remote]\nenabled = false\n");
        watch(&canopy_dir);
        assert!(!load(&canopy_dir).remote.enabled);

        write_config(&canopy_dir, "[remote]\nenabled = true\n");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !load(&canopy_dir).remote.enabled {
            assert!(
                std::time::Instant::now() < deadline,
                "the watcher must refresh the cache after config.toml changes"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        reset();
    }

    #[test]
    fn watched_dir_serves_cached_config_until_refresh() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let canopy_dir = canopy_dir(&dir);
        write_config(&canopy_dir, "[remote]\nenabled = true\n");
        mark_watched_for_tests(&canopy_dir);
        assert!(load(&canopy_dir).remote.enabled);

        // Rewritten on disk, but never refreshed: the cached value is still
        // served, with no file read.
        write_config(
            &canopy_dir,
            "[remote]\nenabled = false\nrelay_url = \"https://example.invalid\"\n",
        );
        let cached = load(&canopy_dir);
        assert!(
            cached.remote.enabled,
            "a watched dir must serve the cached config until it is refreshed"
        );

        refresh(&canopy_dir);
        let fresh = load(&canopy_dir);
        assert!(!fresh.remote.enabled);
        assert_eq!(fresh.remote.relay_url, "https://example.invalid");
    }

    #[test]
    fn corrupt_after_valid_keeps_last_valid_config() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let canopy_dir = canopy_dir(&dir);
        write_config(&canopy_dir, "[remote]\nenabled = true\n");
        assert!(load(&canopy_dir).remote.enabled);

        write_config(&canopy_dir, "theme = \"classic\n");
        let kept = load(&canopy_dir);
        assert!(
            kept.remote.enabled,
            "a corrupt file must not silently disable remote"
        );
        let fault = read_fault_message(&canopy_dir).expect("a fault message while invalid");
        assert!(
            fault.starts_with("config invalid, using last valid from "),
            "{fault}"
        );
        let sidecar = std::fs::read_to_string(canopy_dir.join(STATE_FILE_NAME)).unwrap();
        assert!(sidecar.contains("line"), "{sidecar}");
    }

    #[test]
    fn fixed_file_applies_new_values_and_clears_fault() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let canopy_dir = canopy_dir(&dir);
        write_config(&canopy_dir, "[remote]\nenabled = true\n");
        assert!(load(&canopy_dir).remote.enabled);
        write_config(&canopy_dir, "theme = \"classic\n");
        assert!(load(&canopy_dir).remote.enabled);
        assert!(canopy_dir.join(STATE_FILE_NAME).exists());

        write_config(
            &canopy_dir,
            "[remote]\nenabled = false\nrelay_url = \"https://example.invalid\"\n",
        );
        let fixed = load(&canopy_dir);
        assert!(!fixed.remote.enabled);
        assert_eq!(fixed.remote.relay_url, "https://example.invalid");
        assert_eq!(read_fault_message(&canopy_dir), None);
        assert!(!canopy_dir.join(STATE_FILE_NAME).exists());
    }

    #[test]
    fn missing_file_returns_default_without_sidecar() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let canopy_dir = canopy_dir(&dir);
        let config = load(&canopy_dir);
        assert!(!config.remote.enabled);
        assert_eq!(config.remote.relay_url, "https://remote.univerlab.org");
        assert_eq!(read_fault_message(&canopy_dir), None);
        assert!(!canopy_dir.join(STATE_FILE_NAME).exists());
    }

    #[test]
    fn deleted_file_after_valid_keeps_cached_config() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let canopy_dir = canopy_dir(&dir);
        write_config(&canopy_dir, "[remote]\nenabled = true\n");
        assert!(load(&canopy_dir).remote.enabled);

        std::fs::remove_file(canopy_dir.join("config.toml")).unwrap();
        let kept = load(&canopy_dir);
        assert!(
            kept.remote.enabled,
            "a mid-save rename gap must not disable remote"
        );
        assert_eq!(read_fault_message(&canopy_dir), None);
        assert!(!canopy_dir.join(STATE_FILE_NAME).exists());
    }

    #[test]
    fn valid_load_clears_stale_sidecar_from_another_process() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let canopy_dir = canopy_dir(&dir);
        write_config(&canopy_dir, "[remote]\nenabled = true\n");
        // A sidecar left by an earlier faulted run: this process holds no
        // in-memory fault, but the file is valid now.
        std::fs::write(
            canopy_dir.join(STATE_FILE_NAME),
            r#"{"last_valid_at":"2026-10-31T12:00:00+00:00","reason":"boom"}"#,
        )
        .unwrap();

        assert!(load(&canopy_dir).remote.enabled);
        assert_eq!(read_fault_message(&canopy_dir), None);
        assert!(!canopy_dir.join(STATE_FILE_NAME).exists());
    }

    #[test]
    fn fault_keeps_sidecar_timestamp_from_another_process() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let canopy_dir = canopy_dir(&dir);
        write_config(&canopy_dir, "theme = \"classic\n");
        // The daemon faulted earlier with a last-valid instant this fresh
        // process never saw: it must survive this process's own fault.
        std::fs::write(
            canopy_dir.join(STATE_FILE_NAME),
            r#"{"last_valid_at":"2026-10-31T12:00:00+00:00","reason":"old"}"#,
        )
        .unwrap();

        assert!(!load(&canopy_dir).remote.enabled);
        assert_eq!(
            read_fault_message(&canopy_dir).as_deref(),
            Some("config invalid, using last valid from 2026-10-31T12:00:00+00:00; config.toml: TOML parse error at line 1, column 17")
        );
    }

    #[test]
    fn last_valid_not_rewritten_when_unchanged() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let canopy_dir = canopy_dir(&dir);
        write_config(&canopy_dir, "[remote]\nenabled = true\n");
        assert!(load(&canopy_dir).remote.enabled);
        let writes = LAST_VALID_WRITES.load(std::sync::atomic::Ordering::SeqCst);

        assert!(load(&canopy_dir).remote.enabled);
        assert!(load(&canopy_dir).remote.enabled);
        assert_eq!(
            LAST_VALID_WRITES.load(std::sync::atomic::Ordering::SeqCst),
            writes,
            "an unchanged config must not rewrite config.last-valid.json"
        );
    }

    #[test]
    fn watched_load_never_reads_disk() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let canopy_dir = canopy_dir(&dir);
        write_config(&canopy_dir, "[remote]\nenabled = true\n");
        mark_watched_for_tests(&canopy_dir);
        let refreshes = disk_refreshes(&canopy_dir);

        for _ in 0..100 {
            assert!(load(&canopy_dir).remote.enabled);
        }
        assert_eq!(
            disk_refreshes(&canopy_dir),
            refreshes,
            "a watched load must be served from the cache, not from config.toml"
        );
    }

    /// Watch a fresh canopy dir, with `content` already on disk when given.
    /// Returns the dir and the disk-read count after the startup read.
    fn watched_dir(dir: &TempDir, content: Option<&str>) -> (PathBuf, usize) {
        let canopy_dir = canopy_dir(dir);
        if let Some(content) = content {
            write_config(&canopy_dir, content);
        }
        watch(&canopy_dir);
        let baseline = disk_refreshes(&canopy_dir);
        (canopy_dir, baseline)
    }

    /// Poll until the watcher has read `canopy_dir`'s file past `after`.
    fn wait_for_refresh_after(canopy_dir: &Path, after: usize) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while disk_refreshes(canopy_dir) <= after {
            assert!(
                std::time::Instant::now() < deadline,
                "the watcher must refresh the cache after a change to config.toml"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Poll until the served config's `remote.enabled` is `expected`. A
    /// create or an in-place write can refresh before its content lands, so
    /// the last refresh is the one that must show the new value.
    fn wait_until_enabled(canopy_dir: &Path, expected: bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while load(canopy_dir).remote.enabled != expected {
            assert!(
                std::time::Instant::now() < deadline,
                "the watcher must serve the new config.toml after a change"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Longer than the hand-edit debounce, so any reaction would have run.
    fn wait_past_debounce() {
        std::thread::sleep(std::time::Duration::from_secs(2));
    }

    #[test]
    fn reads_of_config_toml_never_refresh() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let (canopy_dir, baseline) = watched_dir(&dir, Some("[remote]\nenabled = true\n"));

        for _ in 0..5 {
            std::fs::read_to_string(canopy_dir.join("config.toml")).unwrap();
        }
        wait_past_debounce();
        assert_eq!(
            disk_refreshes(&canopy_dir),
            baseline,
            "reading config.toml must not refresh the cache"
        );
        reset();
    }

    #[test]
    fn in_place_edit_refreshes() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let (canopy_dir, baseline) = watched_dir(&dir, Some("[remote]\nenabled = false\n"));

        write_config(&canopy_dir, "[remote]\nenabled = true\n");
        wait_for_refresh_after(&canopy_dir, baseline);
        wait_until_enabled(&canopy_dir, true);
        reset();
    }

    #[test]
    fn atomic_save_refreshes() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let (canopy_dir, baseline) = watched_dir(&dir, Some("[remote]\nenabled = false\n"));

        let tmp = canopy_dir.join("config.toml.tmp");
        std::fs::write(&tmp, "[remote]\nenabled = true\n").unwrap();
        std::fs::rename(&tmp, canopy_dir.join("config.toml")).unwrap();
        wait_for_refresh_after(&canopy_dir, baseline);
        wait_until_enabled(&canopy_dir, true);
        reset();
    }

    #[test]
    fn first_creation_refreshes() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let (canopy_dir, baseline) = watched_dir(&dir, None);

        write_config(&canopy_dir, "[remote]\nenabled = true\n");
        wait_for_refresh_after(&canopy_dir, baseline);
        wait_until_enabled(&canopy_dir, true);
        reset();
    }

    #[test]
    fn removal_refreshes() {
        let _guard = test_lock();
        reset();
        let dir = TempDir::new().unwrap();
        let (canopy_dir, baseline) = watched_dir(&dir, Some("[remote]\nenabled = true\n"));

        std::fs::remove_file(canopy_dir.join("config.toml")).unwrap();
        wait_for_refresh_after(&canopy_dir, baseline);
        reset();
    }
}
