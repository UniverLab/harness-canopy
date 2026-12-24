//! Security tests for the workspace jail and the file actions. Each breaks
//! when its guard regresses: a traversal or symlink escape allowed, a
//! sensitive file readable or editable, or an ambiguous edit applied.

use std::fs;
use std::path::Path;

use super::edit::{apply_edit, read_range, write_atomic};
use super::jail::{guarded_file, resolve_in_root, root_for_project};

fn project_root(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let root = dir.path().join("proj");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    root
}

#[test]
fn traversal_outside_the_root_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_root(&dir);
    fs::write(dir.path().join("outside.txt"), "secret").unwrap();
    let err = resolve_in_root(&root, "../outside.txt").unwrap_err();
    assert!(err.contains("outside the project root"), "{err}");
    let err = guarded_file(&root, "../outside.txt").unwrap_err();
    assert!(err.contains("outside the project root"), "{err}");
}

#[cfg(unix)]
#[test]
fn a_symlink_that_resolves_outside_the_root_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_root(&dir);
    fs::write(dir.path().join("outside.txt"), "secret").unwrap();
    std::os::unix::fs::symlink(dir.path().join("outside.txt"), root.join("link.txt")).unwrap();
    let err = guarded_file(&root, "link.txt").unwrap_err();
    assert!(err.contains("outside the project root"), "{err}");
}

#[test]
fn an_inside_path_resolves_under_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_root(&dir);
    let resolved = guarded_file(&root, "src/lib.rs").unwrap();
    assert!(resolved.ends_with("src/lib.rs"));
}

#[test]
fn sensitive_files_are_refused_on_read_and_edit_alike() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_root(&dir);
    fs::create_dir_all(root.join(".git/hooks")).unwrap();
    fs::write(root.join(".git/config"), "[core]").unwrap();
    fs::write(root.join(".git/hooks/pre-commit"), "#!/bin/sh").unwrap();
    for name in [
        ".env",
        ".env.local",
        "tls/server.pem",
        "keys/app.key",
        "id_rsa",
        "id_rsa.pub",
        ".git/config",
        ".git/hooks/pre-commit",
    ] {
        let path = root.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        if !path.exists() {
            fs::write(&path, "x").unwrap();
        }
        let err = guarded_file(&root, name).unwrap_err();
        assert!(err.contains("sensitive file"), "{name}: {err}");
    }
}

#[test]
fn an_unregistered_or_missing_project_has_no_root() {
    assert!(root_for_project(None)
        .unwrap_err()
        .contains("not registered"));
}

#[test]
fn edit_applies_only_on_exactly_one_match() {
    assert!(apply_edit("abc", "zzz", "q")
        .unwrap_err()
        .contains("no match"));
    assert_eq!(apply_edit("abc", "b", "B").unwrap(), "aBc");
    let several = apply_edit("x x", "x", "y").unwrap_err();
    assert!(several.contains("2 matches"), "{several}");
}

#[test]
fn atomic_write_replaces_the_file_and_leaves_no_temp_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("f.txt");
    fs::write(&path, "old").unwrap();
    write_atomic(&path, "new").unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    let leftovers: Vec<_> = fs::read_dir(dir.path()).unwrap().flatten().collect();
    assert_eq!(leftovers.len(), 1, "temp file left behind");
}

#[test]
fn read_range_returns_the_requested_lines() {
    let text = "one\ntwo\nthree\nfour";
    assert_eq!(read_range(text, Some(2), Some(3)), "two\nthree");
    assert_eq!(read_range(text, None, Some(1)), "one");
    assert_eq!(read_range(text, Some(3), None), "three\nfour");
    assert_eq!(read_range(text, Some(9), Some(20)), "");
}

#[test]
fn a_missing_file_is_not_readable_through_the_guard() {
    let dir = tempfile::tempdir().unwrap();
    let root = project_root(&dir);
    assert!(guarded_file(&root, "nope.rs").is_err());
    assert!(Path::new(&root).exists());
}

mod handler {
    use std::fs;

    use serde_json::{json, Value};

    use crate::db::Database;
    use crate::remote::workspace::approval;
    use crate::remote::workspace::handler::{is_workspace_call, reply};
    use crate::remote::workspace::trust;

    /// A registered project under a temp dir, with a database to resolve it.
    fn registered(dir: &tempfile::TempDir) -> (Database, std::path::PathBuf) {
        let root = super::project_root(dir);
        let db = Database::new(&dir.path().join("handler.db")).expect("database");
        db.register_project_explicit(&root).expect("register");
        (db, root)
    }

    fn call(action: &str, args: Value) -> Value {
        let mut arguments = args;
        arguments["action"] = json!(action);
        json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": "workspace", "arguments": arguments }
        })
    }

    fn outcome(reply: &Value) -> (String, bool) {
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        (text, reply["result"]["isError"] == json!(true))
    }

    #[test]
    fn only_a_workspace_tools_call_is_answered_locally() {
        assert!(is_workspace_call(&call("read", json!({}))));
        let other = json!({ "method": "tools/call", "params": { "name": "spec" } });
        assert!(!is_workspace_call(&other));
    }

    #[test]
    fn a_call_naming_no_registered_project_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (db, _root) = registered(&dir);
        let elsewhere = dir.path().join("not-registered");
        fs::create_dir_all(&elsewhere).unwrap();
        let args = json!({ "project": elsewhere, "path": "src/lib.rs" });
        let (text, is_error) = outcome(&reply(&db, dir.path(), TOKEN, &call("read", args)));
        assert!(is_error);
        assert!(text.contains("not registered"), "{text}");
    }

    #[test]
    fn read_returns_the_requested_lines_inside_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let (db, root) = registered(&dir);
        let args = json!({ "project": root, "path": "src/lib.rs", "from": 2, "to": 2 });
        let (text, is_error) = outcome(&reply(&db, dir.path(), TOKEN, &call("read", args)));
        assert!(!is_error, "{text}");
        assert_eq!(text, "fn b() {}");
    }

    #[test]
    fn read_of_a_sensitive_file_is_an_error_reply() {
        let dir = tempfile::tempdir().unwrap();
        let (db, root) = registered(&dir);
        fs::write(root.join(".env"), "TOKEN=x").unwrap();
        let args = json!({ "project": root, "path": ".env" });
        let (text, is_error) = outcome(&reply(&db, dir.path(), TOKEN, &call("read", args)));
        assert!(is_error);
        assert!(text.contains("sensitive file"), "{text}");
    }

    #[test]
    fn edit_applies_on_one_match_and_refuses_zero_or_several() {
        let dir = tempfile::tempdir().unwrap();
        let (db, root) = registered(&dir);
        let base = json!({ "project": root, "path": "src/lib.rs" });
        let mut one = base.clone();
        one["find"] = json!("fn a()");
        one["replace"] = json!("fn alpha()");
        let (text, is_error) = outcome(&reply(&db, dir.path(), TOKEN, &call("edit", one)));
        assert!(!is_error, "{text}");
        assert!(fs::read_to_string(root.join("src/lib.rs"))
            .unwrap()
            .contains("fn alpha()"));

        let mut none = base.clone();
        none["find"] = json!("zzz");
        none["replace"] = json!("q");
        assert!(outcome(&reply(&db, dir.path(), TOKEN, &call("edit", none))).1);

        let mut many = base;
        many["find"] = json!("fn ");
        many["replace"] = json!("pub fn ");
        let (text, is_error) = outcome(&reply(&db, dir.path(), TOKEN, &call("edit", many)));
        assert!(is_error);
        assert!(text.contains("matches"), "{text}");
    }

    const TOKEN: &str = "tok-handler";

    fn exec_args(root: &std::path::Path, command: &str) -> Value {
        json!({ "project": root, "command": command })
    }

    fn approval_id(reply: &Value) -> String {
        let (text, _) = outcome(reply);
        let parsed: Value = serde_json::from_str(&text).expect("pending_approval json");
        parsed["approval_id"].as_str().expect("id").to_string()
    }

    fn trusted(
        db: &Database,
        root: &std::path::Path,
        minutes: i64,
    ) -> crate::domain::project::Project {
        let project = db.get_project_by_path(root).unwrap().unwrap();
        let now = chrono::Utc::now().timestamp();
        trust::start(db, TOKEN, &project, now + minutes * 60).unwrap();
        project
    }

    #[test]
    fn exec_is_parked_until_the_owner_approves_then_runs_once() {
        let dir = tempfile::tempdir().unwrap();
        let (db, root) = registered(&dir);
        let parked = reply(
            &db,
            dir.path(),
            TOKEN,
            &call("exec", exec_args(&root, "echo hi")),
        );
        let (text, is_error) = outcome(&parked);
        assert!(!is_error, "{text}");
        assert!(text.contains("pending_approval"), "{text}");
        let id = approval_id(&parked);

        let mut retry = exec_args(&root, "echo hi");
        retry["approval_id"] = json!(id);
        let (text, _) = outcome(&reply(&db, dir.path(), TOKEN, &call("exec", retry.clone())));
        assert!(text.contains("pending_approval"), "still parked: {text}");

        assert!(approval::decide(&db, &id, true, 1).unwrap());
        let (text, is_error) =
            outcome(&reply(&db, dir.path(), TOKEN, &call("exec", retry.clone())));
        assert!(!is_error, "{text}");
        assert!(text.contains("exit 0") && text.contains("hi"), "{text}");

        let (text, is_error) = outcome(&reply(&db, dir.path(), TOKEN, &call("exec", retry)));
        assert!(is_error, "an approval runs once: {text}");
    }

    #[test]
    fn a_rejected_exec_never_runs() {
        let dir = tempfile::tempdir().unwrap();
        let (db, root) = registered(&dir);
        let parked = reply(
            &db,
            dir.path(),
            TOKEN,
            &call("exec", exec_args(&root, "echo no")),
        );
        let id = approval_id(&parked);
        assert!(approval::decide(&db, &id, false, 1).unwrap());
        let mut retry = exec_args(&root, "echo no");
        retry["approval_id"] = json!(id);
        let (text, is_error) = outcome(&reply(&db, dir.path(), TOKEN, &call("exec", retry)));
        assert!(is_error);
        assert!(text.contains("rejected"), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn trust_mode_runs_without_asking_and_expires_back_to_approval() {
        let dir = tempfile::tempdir().unwrap();
        let (db, root) = registered(&dir);
        let project = trusted(&db, &root, 10);
        let (text, is_error) = outcome(&reply(
            &db,
            dir.path(),
            TOKEN,
            &call("exec", exec_args(&root, "echo trusted")),
        ));
        assert!(!is_error, "{text}");
        assert!(text.contains("trusted"), "{text}");

        let now = chrono::Utc::now().timestamp();
        db.set_workspace_trust(TOKEN, &project.hash, now - 1)
            .unwrap();
        let (text, _) = outcome(&reply(
            &db,
            dir.path(),
            TOKEN,
            &call("exec", exec_args(&root, "echo again")),
        ));
        assert!(text.contains("pending_approval"), "{text}");

        let entries = db.list_recent_activity_log_entries(100).unwrap();
        assert!(entries
            .iter()
            .any(|entry| entry.message.contains("expired")));
        assert!(entries.iter().any(|entry| entry.kind == "workspace_call"
            && entry
                .payload
                .as_deref()
                .is_some_and(|p| p.contains("\"trust\":true"))));
    }

    #[cfg(unix)]
    #[test]
    fn shell_state_survives_between_calls_and_leaving_the_root_resets_it() {
        let dir = tempfile::tempdir().unwrap();
        let (db, root) = registered(&dir);
        trusted(&db, &root, 10);
        let (text, _) = outcome(&reply(
            &db,
            dir.path(),
            TOKEN,
            &call("exec", exec_args(&root, "cd src")),
        ));
        assert!(text.starts_with("exit 0"), "{text}");
        let (text, is_error) = outcome(&reply(
            &db,
            dir.path(),
            TOKEN,
            &call("exec", exec_args(&root, "pwd")),
        ));
        assert!(!is_error, "{text}");
        assert!(
            text.trim_end().ends_with("/src"),
            "cwd kept across calls: {text}"
        );

        let (text, is_error) = outcome(&reply(
            &db,
            dir.path(),
            TOKEN,
            &call("exec", exec_args(&root, "cd /")),
        ));
        assert!(is_error);
        assert!(text.contains("left the project root"), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn a_cwd_argument_outside_the_root_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (db, root) = registered(&dir);
        trusted(&db, &root, 10);
        let mut args = exec_args(&root, "pwd");
        args["cwd"] = json!("..");
        let (text, is_error) = outcome(&reply(&db, dir.path(), TOKEN, &call("exec", args)));
        assert!(is_error);
        assert!(text.contains("outside the project root"), "{text}");
    }

    #[cfg(unix)]
    #[test]
    fn exec_output_is_capped_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let (db, root) = registered(&dir);
        trusted(&db, &root, 10);
        let command = "head -c 70000 /dev/zero | tr '\\0' a; echo";
        let (text, is_error) = outcome(&reply(
            &db,
            dir.path(),
            TOKEN,
            &call("exec", exec_args(&root, command)),
        ));
        assert!(!is_error, "{text}");
        assert!(text.contains("[output truncated at 64 KiB]"), "{text}");
        assert!(text.len() < 70 * 1024, "output is capped: {}", text.len());
    }

    #[test]
    fn every_call_is_recorded_in_the_activity_log() {
        let dir = tempfile::tempdir().unwrap();
        let (db, root) = registered(&dir);
        let _ = reply(
            &db,
            dir.path(),
            TOKEN,
            &call("read", json!({ "project": root, "path": "src/lib.rs" })),
        );
        let entries = db.list_recent_activity_log_entries(20).unwrap();
        let entry = entries
            .iter()
            .find(|entry| entry.kind == "workspace_call")
            .expect("a workspace_call entry");
        assert_eq!(entry.source_id.as_deref(), Some(TOKEN));
        let payload = entry.payload.as_deref().unwrap_or_default();
        assert!(payload.contains("\"action\":\"read\""), "{payload}");
        assert!(payload.contains("\"outcome\":\"ok\""), "{payload}");
    }
}
