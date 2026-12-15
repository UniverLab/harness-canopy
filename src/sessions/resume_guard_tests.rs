use super::*;
use crate::tui::build_resumed_session_args;

fn idless_session(cli: &str) -> InteractiveSession {
    InteractiveSession {
        id: "sess-1".to_string(),
        name: "one".to_string(),
        cli: cli.to_string(),
        working_dir: "/work".to_string(),
        args: Some("--provider echo".to_string()),
        started_at: "2026-11-03T00:00:00Z".to_string(),
        status: "active".to_string(),
        session_type: "interactive".to_string(),
        pid: None,
        boot_id: None,
        harness_conversation_id: None,
    }
}

fn config_with(cli_toml: &str) -> (tempfile::TempDir, CanopyConfig) {
    let dir = tempfile::tempdir().expect("config dir");
    std::fs::write(dir.path().join("config.toml"), cli_toml).expect("write test config");
    let config = CanopyConfig::load(dir.path());
    (dir, config)
}

#[test]
fn recorded_id_never_uses_the_shared_fallback() {
    let (_dir, config) = config_with(
        "[[clis]]\nname = \"muse\"\nresume_args = \"resume --last\"\nsession_resume_cmd = \"resume\"\n",
    );
    let mut session = idless_session("muse");
    session.harness_conversation_id = Some("uuid-aaa".to_string());
    assert!(!uses_shared_last_resort(&session, &config));
}

#[test]
fn idless_with_resume_args_uses_the_shared_fallback() {
    let (_dir, config) = config_with(
        "[[clis]]\nname = \"muse\"\nresume_args = \"resume --last\"\nsession_resume_cmd = \"resume\"\n",
    );
    assert!(uses_shared_last_resort(&idless_session("muse"), &config));
}

#[test]
fn claude_bare_resume_is_not_a_shared_fallback() {
    // Bare `--resume` opens the picker, never the newest conversation.
    let (_dir, config) = config_with(
        "[[clis]]\nname = \"claude\"\nresume_args = \"--resume\"\nsession_resume_cmd = \"--resume\"\n",
    );
    assert!(!uses_shared_last_resort(&idless_session("claude"), &config));
}

#[test]
fn idless_with_resume_cmd_only_resumes_alone() {
    // `session_resume_cmd` without an id builds no resume at all — each
    // session relaunches its own command line, so the guard must not
    // fail all but one.
    let (_dir, config) =
        config_with("[[clis]]\nname = \"muse\"\nsession_resume_cmd = \"resume\"\n");
    assert!(!uses_shared_last_resort(&idless_session("muse"), &config));
}

#[test]
fn idless_with_no_resume_machinery_resumes_alone() {
    let (_dir, config) = config_with("[[clis]]\nname = \"muse\"\n");
    assert!(!uses_shared_last_resort(&idless_session("muse"), &config));
}

#[test]
fn unknown_cli_resumes_alone() {
    let (_dir, config) = config_with("[[clis]]\nname = \"muse\"\n");
    assert!(!uses_shared_last_resort(&idless_session("nope"), &config));
}

#[test]
fn two_antigravity_sessions_in_one_workdir_resume_by_distinct_conversation_ids() {
    let (_dir, config) = config_with(
        "[[clis]]\nname = \"antigravity\"\nresume_args = \"--continue\"\nsession_resume_cmd = \"--conversation\"\n",
    );
    let mut s1 = idless_session("antigravity");
    s1.id = "sess-agy-1".to_string();
    s1.args = None;
    s1.harness_conversation_id = Some("11111111-1111-4111-8111-111111111111".to_string());

    let mut s2 = idless_session("antigravity");
    s2.id = "sess-agy-2".to_string();
    s2.args = None;
    s2.harness_conversation_id = Some("22222222-2222-4222-8222-222222222222".to_string());

    assert!(!uses_shared_last_resort(&s1, &config));
    assert!(!uses_shared_last_resort(&s2, &config));

    let agy_cfg = config.get_cli("antigravity").expect("antigravity config");
    let args1 = build_resumed_session_args(
        s1.args.as_deref(),
        agy_cfg.interactive_args.as_deref(),
        agy_cfg.resume_args.as_deref(),
        agy_cfg.session_resume_cmd.as_deref(),
        agy_cfg.yolo_flag.as_deref(),
        s1.harness_conversation_id.as_deref(),
    );
    let args2 = build_resumed_session_args(
        s2.args.as_deref(),
        agy_cfg.interactive_args.as_deref(),
        agy_cfg.resume_args.as_deref(),
        agy_cfg.session_resume_cmd.as_deref(),
        agy_cfg.yolo_flag.as_deref(),
        s2.harness_conversation_id.as_deref(),
    );

    assert_eq!(
        args1.as_deref(),
        Some("--conversation 11111111-1111-4111-8111-111111111111")
    );
    assert_eq!(
        args2.as_deref(),
        Some("--conversation 22222222-2222-4222-8222-222222222222")
    );
}

#[test]
fn antigravity_without_session_resume_cmd_never_falls_back_to_continue() {
    let cli = Cli::from_str("antigravity");

    // `resume_args` alone would append the global `--continue`: refused.
    let (_dir, config) =
        config_with("[[clis]]\nname = \"antigravity\"\nresume_args = \"--continue\"\n");
    assert_eq!(
        last_resort_fallback(&cli, config.get_cli("antigravity")),
        None
    );

    // With `--conversation` configured the fallback stays for the single
    // id-less slot.
    let (_dir2, config2) = config_with(
        "[[clis]]\nname = \"antigravity\"\nresume_args = \"--continue\"\nsession_resume_cmd = \"--conversation\"\n",
    );
    assert_eq!(
        last_resort_fallback(&cli, config2.get_cli("antigravity")),
        Some("--continue")
    );

    // Other harnesses keep their fallback untouched.
    let (_dir3, config3) =
        config_with("[[clis]]\nname = \"muse\"\nresume_args = \"resume --last\"\n");
    assert_eq!(
        last_resort_fallback(&Cli::from_str("muse"), config3.get_cli("muse")),
        Some("resume --last")
    );
}

#[test]
fn two_idless_antigravity_sessions_different_workdirs_do_not_share_continue() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dir_a = dir.path().join("dir-a");
    let dir_b = dir.path().join("dir-b");
    std::fs::create_dir_all(&dir_a).expect("dir-a");
    std::fs::create_dir_all(&dir_b).expect("dir-b");

    let stub = dir.path().join("stub-agy");
    std::fs::write(&stub, "#!/bin/sh\nsleep 30\n").expect("write stub");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&stub).expect("metadata").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&stub, perms).expect("chmod stub");
    }

    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("db"));
    std::fs::write(
        dir.path().join("config.toml"),
        "[[clis]]\nname = \"antigravity\"\nbinary = \"true\"\nresume_args = \"--continue\"\nsession_resume_cmd = \"--conversation\"\n",
    )
    .expect("write config");
    let config = CanopyConfig::load(dir.path());

    db.insert_interactive_session(
        "agy-2",
        "agy-two",
        "antigravity",
        &dir_b.to_string_lossy(),
        None,
        None,
        "interactive",
        None,
    )
    .expect("insert agy-2");
    std::thread::sleep(std::time::Duration::from_millis(5));
    db.insert_interactive_session(
        "agy-1",
        "agy-one",
        "antigravity",
        &dir_a.to_string_lossy(),
        None,
        None,
        "interactive",
        None,
    )
    .expect("insert agy-1");

    let hub = SessionHub::new(Arc::clone(&db), "test-host".to_string());
    hub.set_command_override(&stub.to_string_lossy());

    resume_agent_sessions(&hub, &config, None);

    assert!(hub.get("agy-1").is_some(), "first session should resume");
    assert!(
        hub.get("agy-2").is_none(),
        "second id-less antigravity session must not launch global --continue"
    );
    assert_eq!(
        db.get_interactive_session_status("agy-1")
            .expect("status 1")
            .as_deref(),
        Some("active")
    );
    assert_eq!(
        db.get_interactive_session_status("agy-2")
            .expect("status 2")
            .as_deref(),
        Some("error")
    );
    let detail = db
        .get_session_exit_detail("agy-2")
        .expect("detail 2")
        .unwrap_or_default();
    assert!(
        detail.contains("--continue"),
        "expected --continue explanation, got: {detail}"
    );
    let _ = hub.kill("agy-1");
}

fn write_stub_script(path: &std::path::Path, body: &str) {
    std::fs::write(path, body).expect("write stub");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).expect("chmod stub");
    }
}

fn insert_claude_session(db: &Database, id: &str, work: &std::path::Path, args: Option<&str>) {
    db.insert_interactive_session(
        id,
        id,
        "claude",
        &work.to_string_lossy(),
        args,
        None,
        "interactive",
        None,
    )
    .expect("insert claude");
}

#[test]
fn two_idless_claude_sessions_in_one_workdir_reopen_the_picker_once_each() {
    let dir = tempfile::tempdir().expect("tempdir");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).expect("workdir");
    let args_log = dir.path().join("argv.log");
    let stub = dir.path().join("stub-claude");
    write_stub_script(
        &stub,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nsleep 30\n",
            args_log.display()
        ),
    );

    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("db"));
    std::fs::write(
        dir.path().join("config.toml"),
        "[[clis]]\nname = \"claude\"\nbinary = \"true\"\nresume_args = \"--resume\"\nsession_resume_cmd = \"--resume\"\nyolo_flag = \"--dangerously-skip-permissions\"\n",
    )
    .expect("write config");
    let config = CanopyConfig::load(dir.path());

    insert_claude_session(
        &db,
        "claude-1",
        &work,
        Some("--dangerously-skip-permissions --resume --dangerously-skip-permissions"),
    );
    insert_claude_session(
        &db,
        "claude-2",
        &work,
        Some("--dangerously-skip-permissions"),
    );

    let hub = SessionHub::new(Arc::clone(&db), "test-host".to_string());
    hub.set_command_override(&stub.to_string_lossy());
    resume_agent_sessions(&hub, &config, None);

    assert!(hub.get("claude-1").is_some(), "first claude must resume");
    assert!(hub.get("claude-2").is_some(), "second claude must resume");
    for id in ["claude-1", "claude-2"] {
        assert_eq!(
            db.get_interactive_session_status(id)
                .expect("status")
                .as_deref(),
            Some("active")
        );
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let logged = loop {
        let body = std::fs::read_to_string(&args_log).unwrap_or_default();
        if body.lines().count() >= 2 {
            break body;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "stub argv log incomplete: {body}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    for line in logged.lines() {
        assert_eq!(
            line.split_whitespace().filter(|t| *t == "--resume").count(),
            1,
            "id-less claude relaunch reopens the picker with one bare --resume: {line}"
        );
        assert_eq!(
            line.matches("--dangerously-skip-permissions").count(),
            1,
            "yolo flag must appear once: {line}"
        );
    }
    let _ = hub.kill("claude-1");
    let _ = hub.kill("claude-2");
}

#[test]
fn claude_relaunch_never_records_an_id_missing_on_disk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).expect("workdir");
    let sessions_dir = dir.path().join("claude-sessions");
    std::fs::create_dir_all(&sessions_dir).expect("sessions dir");
    let stub = dir.path().join("stub-claude");
    write_stub_script(&stub, "#!/bin/sh\nsleep 30\n");

    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("db"));
    std::fs::write(
        dir.path().join("config.toml"),
        "[[clis]]\nname = \"claude\"\nbinary = \"true\"\nresume_args = \"--resume\"\nsession_resume_cmd = \"--resume\"\n",
    )
    .expect("write config");
    let config = CanopyConfig::load(dir.path());
    let cli_config = config.get_cli("claude");

    insert_claude_session(&db, "claude-fresh", &work, None);
    insert_claude_session(&db, "claude-known", &work, None);
    let existing_id = "66666666-6666-4666-8666-666666666666";
    db.set_session_harness_conversation_id("claude-known", existing_id)
        .expect("set existing id");

    let hub = SessionHub::new(Arc::clone(&db), "test-host".to_string());
    hub.set_command_override(&stub.to_string_lossy());

    let mut fresh_row = idless_session("claude");
    fresh_row.id = "claude-fresh".to_string();
    fresh_row.name = "claude-fresh".to_string();
    fresh_row.working_dir = work.to_string_lossy().to_string();
    fresh_row.args = None;
    let fresh_agent = spawn_resumed_or_fresh_with_claude_dir(
        &hub,
        &fresh_row,
        cli_config,
        None,
        Some(sessions_dir.clone()),
    )
    .expect("spawn idless claude");
    let discovered_id = "77777777-7777-4777-8777-777777777777";
    std::fs::write(
        sessions_dir.join(format!("{}.json", fresh_agent.pid.expect("fresh pid"))),
        format!(r#"{{"sessionId":"{discovered_id}"}}"#),
    )
    .expect("write fresh pid file");

    let mut known_row = fresh_row;
    known_row.id = "claude-known".to_string();
    known_row.name = "claude-known".to_string();
    known_row.harness_conversation_id = Some(existing_id.to_string());
    let known_agent = spawn_resumed_or_fresh_with_claude_dir(
        &hub,
        &known_row,
        cli_config,
        Some(&format!("--resume {existing_id}")),
        Some(sessions_dir.clone()),
    )
    .expect("spawn known claude");
    std::fs::write(
        sessions_dir.join(format!("{}.json", known_agent.pid.expect("known pid"))),
        r#"{"sessionId":"88888888-8888-4888-8888-888888888888"}"#,
    )
    .expect("write known pid file");

    // The pid file names a conversation that does not exist on disk, so the
    // picker recorder must not store it: a relaunch only keeps ids Claude has.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert_eq!(
        db.get_session_harness_conversation_id("claude-fresh")
            .expect("read fresh id")
            .as_deref(),
        None,
        "an id missing on disk ({discovered_id}) must not be recorded"
    );
    // The known id is not on disk here, so it is dead: relaunch clears it
    // and the unknown pid-file id is not recorded in its place either.
    assert_eq!(
        db.get_session_harness_conversation_id("claude-known")
            .expect("read known id")
            .as_deref(),
        None,
        "a dead known claude id is cleared and nothing missing on disk is stored"
    );
    let _ = hub.kill("claude-fresh");
    let _ = hub.kill("claude-known");
}

#[test]
fn dead_claude_id_is_cleared_and_relaunch_carries_no_id() {
    let dir = tempfile::tempdir().expect("db dir");
    let db = Database::new(&dir.path().join("test.db")).expect("db");
    db.insert_interactive_session(
        "sess-dead",
        "dead",
        "claude",
        "/work",
        Some("--chat"),
        None,
        "interactive",
        None,
    )
    .expect("insert");
    db.set_session_harness_conversation_id("sess-dead", "0badc0de-0000-4000-8000-000000000000")
        .expect("store dead id");
    let recorded = db
        .get_interactive_session("sess-dead")
        .expect("read")
        .expect("row");
    let copy = forget_dead_claude_id(&db, &recorded).expect("dead id is forgotten");
    assert_eq!(copy.harness_conversation_id, None);
    assert_eq!(
        db.get_session_harness_conversation_id("sess-dead")
            .expect("read"),
        None,
        "the stored dead id is cleared"
    );
}

#[test]
fn dead_stored_id_is_cleared_and_picker_relaunched_through_resume() {
    let dir = tempfile::tempdir().expect("tempdir");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).expect("workdir");
    let args_log = dir.path().join("argv.log");
    let stub = dir.path().join("stub-claude");
    write_stub_script(
        &stub,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nsleep 30\n",
            args_log.display()
        ),
    );

    let db = Arc::new(Database::new(&dir.path().join("test.db")).expect("db"));
    std::fs::write(
        dir.path().join("config.toml"),
        "[[clis]]\nname = \"claude\"\nbinary = \"true\"\nresume_args = \"--resume\"\nsession_resume_cmd = \"--resume\"\nyolo_flag = \"--dangerously-skip-permissions\"\n",
    )
    .expect("write config");
    let config = CanopyConfig::load(dir.path());

    let dead = "0badc0de-0000-4000-8000-000000000000";
    insert_claude_session(
        &db,
        "claude-dead",
        &work,
        Some(&format!(
            "--chat --resume {dead} --dangerously-skip-permissions"
        )),
    );
    db.set_session_harness_conversation_id("claude-dead", dead)
        .expect("store dead id");

    let hub = SessionHub::new(Arc::clone(&db), "test-host".to_string());
    hub.set_command_override(&stub.to_string_lossy());
    resume_agent_sessions(&hub, &config, None);

    assert!(
        hub.get("claude-dead").is_some(),
        "dead-id claude must resume"
    );
    assert_eq!(
        db.get_session_harness_conversation_id("claude-dead")
            .expect("read"),
        None,
        "the resume path clears the stored dead id"
    );

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let logged = loop {
        let body = std::fs::read_to_string(&args_log).unwrap_or_default();
        if body.lines().next().is_some() {
            break body;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "stub argv log incomplete: {body}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let line = logged.lines().next().expect("one argv line");
    assert!(!line.contains(dead), "dead id must never relaunch: {line}");
    assert_eq!(
        line.split_whitespace().filter(|t| *t == "--resume").count(),
        1,
        "dead-id relaunch reopens the picker with one bare --resume: {line}"
    );
    assert_eq!(
        line.matches("--dangerously-skip-permissions").count(),
        1,
        "yolo flag must appear once: {line}"
    );
    let _ = hub.kill("claude-dead");
}

#[test]
fn live_or_non_claude_ids_are_left_alone() {
    let dir = tempfile::tempdir().expect("db dir");
    let db = Database::new(&dir.path().join("test.db")).expect("db");
    let muse = InteractiveSession {
        harness_conversation_id: Some("uuid-muse".to_string()),
        ..idless_session("muse")
    };
    assert!(forget_dead_claude_id(&db, &muse).is_none());
    let claude_idless = idless_session("claude");
    assert!(forget_dead_claude_id(&db, &claude_idless).is_some());
}
