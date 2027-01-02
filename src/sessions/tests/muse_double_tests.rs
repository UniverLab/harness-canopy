//! The real-muse scenarios of `muse_resume.rs`, run against the format
//! doubles of every known muse version (default suite). The doubles write
//! each version's live entry and saved log, and canopy's own discovery and
//! resume code must read them: a regression in reading either version fails
//! here, without starting a real `muse` from `PATH`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime};

use super::muse_double::{self, MuseVersion};
use super::muse_resume::{
    insert_muse_row, poll_until, write_muse_config, write_muse_config_without_resume_args,
    PathGuard, ENV_LOCK,
};
use super::{agent_spawn, test_db, test_hub, KillGuard};
use crate::sessions::muse_conversation::{
    discover_conversation_by_pid, discover_conversation_excluding,
};
use crate::sessions::resume::reconcile_at_startup;

/// One muse double with its scratch world: data root (the store lives under
/// `data/muse/sessions`) and workdir. The double is not on `PATH`; tests
/// that need a resume or spawn through canopy prepend its shim dir.
struct Double {
    root: tempfile::TempDir,
    data: PathBuf,
    work: PathBuf,
    bin: PathBuf,
}

impl Double {
    fn new(version: MuseVersion) -> Self {
        let root = tempfile::tempdir().expect("scratch root");
        let data = root.path().join("xdg");
        let work = root.path().join("work");
        std::fs::create_dir_all(&data).expect("data dir");
        std::fs::create_dir_all(&work).expect("workdir");
        let bin = muse_double::install(root.path(), &data, version);
        let out = Command::new(&bin)
            .arg("--version")
            .output()
            .expect("muse double --version");
        assert!(
            String::from_utf8_lossy(&out.stdout).starts_with(version.version_prefix()),
            "{}: the double reports its version line",
            version.label()
        );
        Self {
            root,
            data,
            work,
            bin,
        }
    }

    fn store(&self) -> PathBuf {
        self.data.join("muse").join("sessions")
    }

    fn work_str(&self) -> String {
        self.work.to_string_lossy().into_owned()
    }

    /// The spawn and resume lines the double logged, oldest first.
    fn argv_lines(&self) -> Vec<String> {
        std::fs::read_to_string(muse_double::argv_log(self.root.path()))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn path_guard(&self) -> PathGuard {
        PathGuard::prepend(self.bin.parent().expect("shim dir"))
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(&self.bin)
            .args(args)
            .current_dir(&self.work)
            .stdin(Stdio::null())
            .output()
            .expect("muse double runs")
    }

    /// Headless exec, then the id canopy discovers for it, ignoring `exclude`.
    fn create_session(&self, prompt: &str, exclude: &HashSet<String>) -> String {
        let since = SystemTime::now();
        let out = self.run(&["exec", "--provider", "echo", prompt]);
        assert!(
            out.status.success(),
            "muse exec failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(id) =
                discover_conversation_excluding(&self.store(), &self.work_str(), since, exclude)
            {
                return id;
            }
            assert!(
                Instant::now() < deadline,
                "the created session must be discoverable"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

/// Whether a saved log exists for `id` under `store`.
fn saved_log_exists(store: &Path, id: &str) -> bool {
    let mut stack = vec![store.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for path in entries.flatten().map(|entry| entry.path()) {
            if !path.is_dir() {
                continue;
            }
            if path.file_name().is_some_and(|name| name == id)
                && path.join("session.jsonl").is_file()
            {
                return true;
            }
            stack.push(path);
        }
    }
    false
}

fn wait_for_argv_lines(d: &Double, expected: impl Fn(&[String]) -> bool) -> Vec<String> {
    let mut lines = Vec::new();
    let found = poll_until(Duration::from_secs(10), || {
        lines = d.argv_lines();
        expected(&lines)
    });
    assert!(found, "timed out waiting for muse argv lines: {lines:?}");
    lines
}

fn check_two_sessions_distinct(v: MuseVersion) {
    let d = Double::new(v);
    let id_a = d.create_session("first session prompt", &HashSet::new());
    let id_b = d.create_session("second session prompt", &HashSet::from([id_a.clone()]));
    assert_ne!(
        id_a,
        id_b,
        "{}: two sessions must have distinct harness ids",
        v.label()
    );
    for id in [&id_a, &id_b] {
        assert!(
            saved_log_exists(&d.store(), id),
            "{}: the session {id} is saved under the XDG store",
            v.label()
        );
    }
}

fn check_restart_resumes_by_id(v: MuseVersion) {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = Double::new(v);
    let _path = d.path_guard();
    let id_a = d.create_session("restart probe one", &HashSet::new());
    let id_b = d.create_session("restart probe two", &HashSet::from([id_a.clone()]));

    let (db, db_dir) = test_db();
    write_muse_config(db_dir.path());
    insert_muse_row(&db, "s1", "one", &d.work_str(), Some(&id_a));
    insert_muse_row(&db, "s2", "two", &d.work_str(), Some(&id_b));
    let hub = test_hub(&db);
    reconcile_at_startup(&hub, db_dir.path());

    let needles = [format!("resume {id_a}"), format!("resume {id_b}")];
    let lines = wait_for_argv_lines(&d, |lines| {
        needles
            .iter()
            .all(|needle| lines.iter().any(|line| line.contains(needle)))
    });
    assert!(
        lines.iter().all(|line| !line.contains("--last")),
        "{}: identity resumes never take the shared fallback: {lines:?}",
        v.label()
    );
    assert!(
        lines.iter().all(|line| !line.contains("session-id")),
        "{}: no spawn may pass a session-id flag: {lines:?}",
        v.label()
    );
    std::thread::sleep(Duration::from_secs(3));
    for id in ["s1", "s2"] {
        let session = hub
            .get(id)
            .unwrap_or_else(|| panic!("{}: {id} must be relaunched", v.label()));
        assert_eq!(
            session.status(),
            crate::sessions::SessionStatus::Running,
            "{}: {id} stays alive after an identity resume",
            v.label()
        );
        assert_eq!(
            db.get_interactive_session_args(id).unwrap().as_deref(),
            Some("--provider echo"),
            "{}: {id} keeps its original launch args",
            v.label()
        );
    }
    hub.kill("s1");
    hub.kill("s2");
}

fn check_last_fallback_resumes_at_most_one(v: MuseVersion) {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = Double::new(v);
    let _path = d.path_guard();
    d.create_session("fallback target", &HashSet::new());

    let (db, db_dir) = test_db();
    write_muse_config(db_dir.path());
    insert_muse_row(&db, "g1", "first", &d.work_str(), None);
    insert_muse_row(&db, "g2", "second", &d.work_str(), None);
    let hub = test_hub(&db);
    reconcile_at_startup(&hub, db_dir.path());
    assert_eq!(
        hub.list().len(),
        1,
        "{}: only one id-less session may take the shared fallback",
        v.label()
    );

    let lines = wait_for_argv_lines(&d, |lines| {
        lines.iter().any(|line| line.contains("resume --last"))
    });
    assert_eq!(
        lines.len(),
        1,
        "{}: exactly one id-less session may take the fallback: {lines:?}",
        v.label()
    );
    let survivor = ["g1", "g2"]
        .into_iter()
        .find(|id| hub.get(id).is_some())
        .expect("one session is resumed");
    let loser = if survivor == "g1" { "g2" } else { "g1" };
    assert_eq!(
        db.get_interactive_session_status(loser).unwrap().as_deref(),
        Some("error"),
        "{}: the guarded session fails instead of colliding",
        v.label()
    );
    let detail = db
        .get_session_exit_detail(loser)
        .unwrap()
        .unwrap_or_default();
    assert!(
        detail.contains("no recorded harness conversation id"),
        "{}: the guarded session explains itself: {detail:?}",
        v.label()
    );
    hub.kill(survivor);
}

/// A fresh hub spawn of muse records the conversation id its live entry
/// names for the child's pid — the path a remote or scheduled spawn takes.
fn check_interactive_spawn_records_id(v: MuseVersion) {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = Double::new(v);
    let _path = d.path_guard();
    let (db, db_dir) = test_db();
    write_muse_config(db_dir.path());
    let hub = test_hub(&db);
    hub.set_muse_store_dir(d.store());

    let since = SystemTime::now();
    let mut req = agent_spawn("muse", &d.work_str());
    req.interactive_args = Some("--provider echo".to_string());
    req.id = Some("rec-1".to_string());
    req.name = Some("recorded".to_string());
    let (session, _guard) = KillGuard::spawn(&hub, &req);
    let pid = session.pid.expect("the spawned child has a pid");

    assert!(
        poll_until(Duration::from_secs(10), || {
            db.get_interactive_session("rec-1")
                .ok()
                .flatten()
                .and_then(|row| row.harness_conversation_id)
                .is_some()
        }),
        "{}: the fresh spawn must record its harness conversation id",
        v.label()
    );
    let recorded = db
        .get_interactive_session("rec-1")
        .unwrap()
        .expect("row")
        .harness_conversation_id
        .expect("recorded id");
    let live = discover_conversation_by_pid(&d.store(), pid, since)
        .expect("the child's live entry names its conversation");
    assert_eq!(
        recorded,
        live,
        "{}: the recorded id is the live entry's id for this child",
        v.label()
    );
    hub.kill("rec-1");
}

fn check_cmd_without_fallback_resumes_every_idless(v: MuseVersion) {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = Double::new(v);
    let _path = d.path_guard();
    let (db, db_dir) = test_db();
    write_muse_config_without_resume_args(db_dir.path());
    insert_muse_row(&db, "c1", "first", &d.work_str(), None);
    insert_muse_row(&db, "c2", "second", &d.work_str(), None);
    let hub = test_hub(&db);
    reconcile_at_startup(&hub, db_dir.path());

    for id in ["c1", "c2"] {
        assert!(
            hub.get(id).is_some(),
            "{}: {id} must be relaunched, not guard-failed",
            v.label()
        );
    }
    let lines = wait_for_argv_lines(&d, |lines| lines.len() == 2);
    assert!(
        lines.iter().all(|line| !line.contains("resume")),
        "{}: without resume machinery no resume is built: {lines:?}",
        v.label()
    );
    hub.kill("c1");
    hub.kill("c2");
}

fn check_failed_resume_records_error(v: MuseVersion) {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = Double::new(v);
    let _path = d.path_guard();
    let (db, db_dir) = test_db();
    write_muse_config(db_dir.path());
    let bogus = "00000000-0000-0000-0000-000000000000";
    insert_muse_row(&db, "f1", "doomed", &d.work_str(), Some(bogus));
    let hub = test_hub(&db);
    reconcile_at_startup(&hub, db_dir.path());

    let lines = wait_for_argv_lines(&d, |lines| {
        lines
            .iter()
            .any(|line| line.contains(&format!("resume {bogus}")))
    });
    assert!(
        lines
            .iter()
            .any(|line| line.contains(&format!("resume {bogus}"))),
        "{}: the resume is attempted by identity: {lines:?}",
        v.label()
    );
    assert!(
        poll_until(Duration::from_secs(90), || {
            db.get_interactive_session_status("f1")
                .unwrap_or(None)
                .as_deref()
                == Some("error")
        }),
        "{}: the failed resume must surface as an error row",
        v.label()
    );
    let detail = db
        .get_session_exit_detail("f1")
        .unwrap()
        .unwrap_or_default();
    assert!(
        detail.contains("no saved log"),
        "{}: the harness's stderr tail is attached: {detail:?}",
        v.label()
    );
    assert!(hub.get("f1").is_none(), "the dead session leaves the hub");
}

macro_rules! double_case {
    ($($name:ident => $check:ident($version:ident)),+ $(,)?) => {
        $(
            #[test]
            fn $name() {
                $check(MuseVersion::$version);
            }
        )+
    };
}

double_case! {
    double_v14_two_sessions_distinct => check_two_sessions_distinct(V1_4),
    double_v14_restart_resumes_by_id => check_restart_resumes_by_id(V1_4),
    double_v14_last_fallback => check_last_fallback_resumes_at_most_one(V1_4),
    double_v14_interactive_spawn_records_id => check_interactive_spawn_records_id(V1_4),
    double_v14_cmd_without_fallback => check_cmd_without_fallback_resumes_every_idless(V1_4),
    double_v14_failed_resume => check_failed_resume_records_error(V1_4),
    double_v15_two_sessions_distinct => check_two_sessions_distinct(V1_5),
    double_v15_restart_resumes_by_id => check_restart_resumes_by_id(V1_5),
    double_v15_last_fallback => check_last_fallback_resumes_at_most_one(V1_5),
    double_v15_interactive_spawn_records_id => check_interactive_spawn_records_id(V1_5),
    double_v15_cmd_without_fallback => check_cmd_without_fallback_resumes_every_idless(V1_5),
    double_v15_failed_resume => check_failed_resume_records_error(V1_5),
}
