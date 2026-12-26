//! Format contract for the muse CLI, run against the in-repo format doubles
//! of every known version (default suite; never starts a real `muse`).
//! These are the expectations of `tests/muse_resume.rs`, which run against
//! the installed binary in its opt-in `--run-ignored` pass.

#[path = "support/muse_double.rs"]
mod muse_double;

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use muse_double::{argv_log, install, MuseVersion};

/// A double installed under `root/<data_rel>` with its workdir.
struct Scratch {
    root: tempfile::TempDir,
    data: PathBuf,
    work: PathBuf,
    bin: PathBuf,
}

impl Scratch {
    fn new(version: MuseVersion, data_rel: &str) -> Self {
        let root = tempfile::tempdir().expect("scratch root");
        let data = root.path().join(data_rel);
        let work = root.path().join("work");
        std::fs::create_dir_all(&data).expect("data dir");
        std::fs::create_dir_all(&work).expect("workdir");
        let bin = install(root.path(), &data, version);
        Self {
            root,
            data,
            work,
            bin,
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(&self.bin)
            .args(args)
            .current_dir(&self.work)
            .stdin(Stdio::null())
            .output()
            .expect("muse double runs")
    }

    fn store(&self) -> PathBuf {
        self.data.join("muse").join("sessions")
    }

    fn exec(&self, prompt: &str) {
        let out = self.run(&["exec", "--provider", "echo", prompt]);
        assert!(
            out.status.success(),
            "exec failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// Every `session.jsonl` under `dir`, recursively.
fn session_logs(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|name| name == "session.jsonl") {
                found.push(path);
            }
        }
    }
    found
}

fn stdout_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn version_reports_its_format_line(v: MuseVersion) {
    let s = Scratch::new(v, "xdg");
    let out = s.run(&["--version"]);
    assert!(
        stdout_of(&out).starts_with(v.version_prefix()),
        "{}: --version line: {}",
        v.label(),
        stdout_of(&out)
    );
}

fn help_has_no_session_id_flag(v: MuseVersion) {
    let s = Scratch::new(v, "xdg");
    let help = stdout_of(&s.run(&["--help"]));
    assert!(
        !help.contains("--session-id") && !help.contains("--session_id"),
        "muse {} has no session-id flag to pass: {help}",
        v.label()
    );
}

fn resume_help_documents_ref_and_root_opts_either_side(v: MuseVersion) {
    let s = Scratch::new(v, "xdg");
    let help = stdout_of(&s.run(&["resume", "--help"]));
    assert!(
        help.contains("<session-ref>"),
        "{}: identity resume takes a session ref: {help}",
        v.label()
    );
    assert!(
        help.contains("either side"),
        "{}: root options may appear on either side of resume: {help}",
        v.label()
    );
}

fn exec_records_session_with_workspace_root_under_xdg(v: MuseVersion) {
    let s = Scratch::new(v, "xdg");
    s.exec("xdg probe");
    let logs = session_logs(&s.store());
    assert_eq!(
        logs.len(),
        1,
        "{}: one session under XDG: {logs:?}",
        v.label()
    );
    let body = std::fs::read_to_string(&logs[0]).expect("read session.jsonl");
    let want = format!("\"workspace_root\":\"{}\"", s.work.display());
    assert!(
        body.contains(&want),
        "{}: the saved session records its workspace root: {body}",
        v.label()
    );
}

fn exec_falls_back_to_home_local_share(v: MuseVersion) {
    let s = Scratch::new(v, "home/.local/share");
    s.exec("home probe");
    let logs = session_logs(&s.store());
    assert_eq!(
        logs.len(),
        1,
        "{}: one session under ~/.local/share: {logs:?}",
        v.label()
    );
}

fn two_execs_have_distinct_session_ids(v: MuseVersion) {
    let s = Scratch::new(v, "xdg");
    s.exec("first contract session");
    s.exec("second contract session");
    let logs = session_logs(&s.store());
    assert_eq!(logs.len(), 2, "{}: two sessions saved: {logs:?}", v.label());
    let dirs: std::collections::HashSet<_> = logs
        .iter()
        .filter_map(|log| log.parent().map(Path::to_path_buf))
        .collect();
    assert_eq!(dirs.len(), 2, "{}: distinct session dirs", v.label());
}

fn resume_bogus_id_fails_fast_with_no_saved_log(v: MuseVersion) {
    let s = Scratch::new(v, "xdg");
    let bogus = "00000000-0000-0000-0000-000000000000";
    let out = s.run(&["--provider", "echo", "resume", bogus]);
    let combined = format!(
        "{}{}",
        stdout_of(&out),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !out.status.success(),
        "{}: resuming an unknown id must fail: {combined}",
        v.label()
    );
    assert!(
        combined.contains("no saved log"),
        "{}: the failure names the missing log: {combined}",
        v.label()
    );
    let argv = std::fs::read_to_string(argv_log(s.root.path())).unwrap_or_default();
    assert!(
        argv.contains(&format!("resume {bogus}")),
        "{}: the resume is logged by identity: {argv}",
        v.label()
    );
}

macro_rules! contract_case {
    ($($name:ident => $check:ident($version:ident)),+ $(,)?) => {
        $(
            #[test]
            fn $name() {
                $check(MuseVersion::$version);
            }
        )+
    };
}

contract_case! {
    v14_version_line => version_reports_its_format_line(V1_4),
    v14_help_has_no_session_id_flag => help_has_no_session_id_flag(V1_4),
    v14_resume_help => resume_help_documents_ref_and_root_opts_either_side(V1_4),
    v14_exec_under_xdg => exec_records_session_with_workspace_root_under_xdg(V1_4),
    v14_exec_home_fallback => exec_falls_back_to_home_local_share(V1_4),
    v14_two_execs => two_execs_have_distinct_session_ids(V1_4),
    v14_resume_bogus => resume_bogus_id_fails_fast_with_no_saved_log(V1_4),
    v15_version_line => version_reports_its_format_line(V1_5),
    v15_help_has_no_session_id_flag => help_has_no_session_id_flag(V1_5),
    v15_resume_help => resume_help_documents_ref_and_root_opts_either_side(V1_5),
    v15_exec_under_xdg => exec_records_session_with_workspace_root_under_xdg(V1_5),
    v15_exec_home_fallback => exec_falls_back_to_home_local_share(V1_5),
    v15_two_execs => two_execs_have_distinct_session_ids(V1_5),
    v15_resume_bogus => resume_bogus_id_fails_fast_with_no_saved_log(V1_5),
}
