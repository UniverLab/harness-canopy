//! Resize and exit tests: shrink keeps rows in scrollback, `kill` sends
//! `exited` + `session_removed`, and natural exits reach attached clients.

use super::{
    agent_spawn, connect_client, encode_b64, recv_json, send_json, serve_state, terminal_spawn,
    test_db, test_hub, KillGuard,
};
use crate::sessions::ws::SessionsState;
use crate::sessions::HubEvent;

/// Shrinking a hub session moves the rows that fall off into scrollback
/// instead of dropping them, and the metadata follows the new size.
#[test]
fn resize_shrink_keeps_rows_in_scrollback() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );

    for i in 0..10u32 {
        session.ingest_chunk(format!("content line {i}\r\n").as_bytes());
    }
    session.resize(80, 5);

    let item = session.item();
    assert_eq!(item.cols, 80);
    assert_eq!(item.rows, 5);
    let all = session.test_all_text().expect("all text");
    for i in 0..10u32 {
        let line = format!("content line {i}");
        assert!(all.contains(&line), "{line} was dropped by the shrink");
    }

    session.resize(80, 24);
    assert_eq!(session.item().rows, 24);
    assert!(
        session
            .test_contents()
            .expect("contents")
            .contains("content line 9"),
        "the newest line must survive a shrink and regrow"
    );
}

/// `resize` through the protocol changes the size a later `attach` sees.
#[tokio::test]
async fn ws_resize_roundtrip() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let state = SessionsState::for_test(test_hub(&db), "token".to_string());
    let (addr, server) = serve_state(state).await;
    let mut client = connect_client(addr, Some("token")).await;
    assert_eq!(recv_json(&mut client, "hello").await["t"], "hello");

    send_json(
        &mut client,
        &serde_json::json!({
            "t": "spawn", "req": "s1", "kind": "terminal",
            "cli": "cat", "workdir": workdir.path().to_string_lossy(),
        }),
    )
    .await;
    let mut id = String::new();
    for _ in 0..2 {
        let frame = recv_json(&mut client, "spawned/added").await;
        if frame["t"] == "spawned" {
            id = frame["id"].as_str().expect("spawned id").to_string();
        }
    }
    assert!(!id.is_empty());

    send_json(&mut client, &serde_json::json!({"t": "attach", "id": id})).await;
    let before = recv_json(&mut client, "snapshot").await;
    assert_eq!(before["cols"].as_u64(), Some(80));
    assert_eq!(before["rows"].as_u64(), Some(24));

    send_json(
        &mut client,
        &serde_json::json!({"t": "resize", "id": id, "cols": 100, "rows": 30}),
    )
    .await;
    // The attached resizer hears its own change too.
    assert_eq!(
        recv_json(&mut client, "resized").await,
        serde_json::json!({"t": "resized", "id": id, "cols": 100, "rows": 30})
    );
    // The server applies frames in order, so a re-attach sees the new size.
    send_json(&mut client, &serde_json::json!({"t": "attach", "id": id})).await;
    let after = recv_json(&mut client, "snapshot").await;
    assert_eq!(after["t"], "snapshot");
    assert_eq!(after["cols"].as_u64(), Some(100));
    assert_eq!(after["rows"].as_u64(), Some(30));

    send_json(
        &mut client,
        &serde_json::json!({"t": "kill", "req": "k", "id": id}),
    )
    .await;
    let mut done = false;
    while !done {
        let frame = recv_json(&mut client, "kill frames").await;
        done |= frame["t"] == "ok";
    }
    server.abort();
}

/// A resize reaches every connection attached to the session as
/// `resized{id,cols,rows}` — only when the size really changes — and never
/// a connection that is not attached to it.
#[tokio::test]
async fn ws_resize_tells_every_attached_client() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let state = SessionsState::for_test(test_hub(&db), "token".to_string());
    let (addr, server) = serve_state(state).await;
    let mut resizer = connect_client(addr, Some("token")).await;
    let mut watcher = connect_client(addr, Some("token")).await;
    let mut bystander = connect_client(addr, Some("token")).await;
    for client in [&mut resizer, &mut watcher, &mut bystander] {
        assert_eq!(recv_json(client, "hello").await["t"], "hello");
    }

    send_json(
        &mut resizer,
        &serde_json::json!({
            "t": "spawn", "req": "s1", "kind": "terminal",
            "cli": "cat", "workdir": workdir.path().to_string_lossy(),
        }),
    )
    .await;
    let mut id = String::new();
    for _ in 0..2 {
        let frame = recv_json(&mut resizer, "spawned/added").await;
        if frame["t"] == "spawned" {
            id = frame["id"].as_str().expect("spawned id").to_string();
        }
    }
    for client in [&mut resizer, &mut watcher] {
        send_json(client, &serde_json::json!({"t": "attach", "id": id})).await;
        loop {
            if recv_json(client, "snapshot").await["t"] == "snapshot" {
                break;
            }
        }
    }

    let resize = |cols: u16, rows: u16| serde_json::json!({"t": "resize", "id": id, "cols": cols, "rows": rows});
    send_json(&mut resizer, &resize(100, 30)).await;
    assert_eq!(
        recv_json(&mut watcher, "resized").await,
        serde_json::json!({"t": "resized", "id": id, "cols": 100, "rows": 30}),
        "another attached client learns the new size"
    );
    // The same size again changes nothing and says nothing: the watcher's
    // next frame is the following real change.
    send_json(&mut resizer, &resize(100, 30)).await;
    send_json(&mut resizer, &resize(90, 30)).await;
    assert_eq!(
        recv_json(&mut watcher, "resized").await,
        serde_json::json!({"t": "resized", "id": id, "cols": 90, "rows": 30}),
    );

    while let Some(frame) =
        super::try_recv_json(&mut bystander, std::time::Duration::from_millis(300)).await
    {
        assert_ne!(
            frame["t"], "resized",
            "a connection not attached to the session never gets its resize"
        );
    }
    server.abort();
}

/// A detach drops that socket's size: the session returns to the
/// remaining client's size, announced to whoever is still attached.
#[tokio::test]
async fn ws_detach_returns_the_size_to_the_remaining_client() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let state = SessionsState::for_test(test_hub(&db), "token".to_string());
    let (addr, server) = serve_state(state).await;
    let mut first = connect_client(addr, Some("token")).await;
    let mut second = connect_client(addr, Some("token")).await;
    for client in [&mut first, &mut second] {
        assert_eq!(recv_json(client, "hello").await["t"], "hello");
    }

    send_json(
        &mut first,
        &serde_json::json!({
            "t": "spawn", "req": "s1", "kind": "terminal",
            "cli": "cat", "workdir": workdir.path().to_string_lossy(),
        }),
    )
    .await;
    let mut id = String::new();
    for _ in 0..2 {
        let frame = recv_json(&mut first, "spawned/added").await;
        if frame["t"] == "spawned" {
            id = frame["id"].as_str().expect("spawned id").to_string();
        }
    }
    assert!(!id.is_empty());
    // The spawn also greeted the second client; drain it before its attach.
    assert_eq!(
        recv_json(&mut second, "session_added").await["t"],
        "session_added"
    );

    send_json(&mut first, &serde_json::json!({"t": "attach", "id": id})).await;
    assert_eq!(recv_json(&mut first, "snapshot").await["t"], "snapshot");
    send_json(
        &mut first,
        &serde_json::json!({"t": "resize", "id": id, "cols": 100, "rows": 30}),
    )
    .await;
    assert_eq!(
        recv_json(&mut first, "resized").await,
        serde_json::json!({"t": "resized", "id": id, "cols": 100, "rows": 30})
    );

    send_json(&mut second, &serde_json::json!({"t": "attach", "id": id})).await;
    let snapshot = recv_json(&mut second, "snapshot").await;
    assert_eq!(snapshot["cols"], 100, "the attach sees the first size");
    send_json(
        &mut second,
        &serde_json::json!({"t": "resize", "id": id, "cols": 80, "rows": 40}),
    )
    .await;
    assert_eq!(
        recv_json(&mut second, "resized").await,
        serde_json::json!({"t": "resized", "id": id, "cols": 80, "rows": 30}),
        "the shared session is the smallest of both"
    );
    assert_eq!(
        recv_json(&mut first, "resized").await,
        serde_json::json!({"t": "resized", "id": id, "cols": 80, "rows": 30})
    );

    send_json(&mut second, &serde_json::json!({"t": "detach", "id": id})).await;
    assert_eq!(
        recv_json(&mut first, "resized").await,
        serde_json::json!({"t": "resized", "id": id, "cols": 100, "rows": 30}),
        "the detach hands the session back to the remaining client"
    );
    server.abort();
}

/// `resized` parses as a host frame, and a session stream ignores it
/// without erroring.
#[test]
fn resized_frame_parses_as_a_host_frame() {
    use crate::sessions::protocol::{parse_host_frame, resized_frame, HostFrame};
    match parse_host_frame(&resized_frame("s1", 120, 40, false, None)) {
        Ok(HostFrame::Resized {
            id,
            cols,
            rows,
            remote,
            ..
        }) => {
            assert_eq!((id.as_str(), cols, rows, remote), ("s1", 120, 40, false));
        }
        other => panic!("unexpected parse: {other:?}"),
    }
}

/// `resized` carries `remote` only when a remote owner holds the size, so
/// local frames stay byte-identical for older clients.
#[test]
fn resized_frame_marks_remote_only_when_remote() {
    use crate::sessions::protocol::resized_frame;
    let local: serde_json::Value =
        serde_json::from_str(&resized_frame("s1", 120, 40, false, None)).expect("json");
    assert_eq!(
        local,
        serde_json::json!({"t": "resized", "id": "s1", "cols": 120, "rows": 40})
    );
    let remote: serde_json::Value =
        serde_json::from_str(&resized_frame("s1", 120, 40, true, None)).expect("json");
    assert_eq!(remote["remote"], serde_json::Value::Bool(true));
}

/// `resized` names the holding device only when it has a label.
#[test]
fn resized_frame_names_the_holder_only_when_labelled() {
    use crate::sessions::protocol::resized_frame;
    let named: serde_json::Value =
        serde_json::from_str(&resized_frame("s1", 120, 40, true, Some("laptop"))).expect("json");
    assert_eq!(named["remote_name"], serde_json::json!("laptop"));
    let unnamed: serde_json::Value =
        serde_json::from_str(&resized_frame("s1", 120, 40, true, None)).expect("json");
    assert!(unnamed.get("remote_name").is_none());
}

/// `size_released` parses as a host frame.
#[test]
fn size_released_frame_parses_as_a_host_frame() {
    use crate::sessions::protocol::{parse_host_frame, size_released_frame, HostFrame};
    match parse_host_frame(&size_released_frame("s1")) {
        Ok(HostFrame::SizeReleased { id }) => {
            assert_eq!(id.as_str(), "s1");
        }
        other => panic!("unexpected parse: {other:?}"),
    }
}

/// `kill` ends the child, sends `exited` + `session_removed` to every
/// connection, drops the session from `list`, and finishes its DB row.
#[tokio::test]
async fn kill_sends_exited_and_removed() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let state = SessionsState::for_test(test_hub(&db), "token".to_string());
    let (addr, server) = serve_state(state).await;
    let mut client = connect_client(addr, Some("token")).await;
    assert_eq!(recv_json(&mut client, "hello").await["t"], "hello");

    send_json(
        &mut client,
        &serde_json::json!({
            "t": "spawn", "req": "s1", "kind": "agent",
            "cli": "cat", "workdir": workdir.path().to_string_lossy(),
        }),
    )
    .await;
    let mut id = String::new();
    for _ in 0..2 {
        let frame = recv_json(&mut client, "spawned/added").await;
        if frame["t"] == "spawned" {
            id = frame["id"].as_str().expect("spawned id").to_string();
        }
    }
    send_json(&mut client, &serde_json::json!({"t": "attach", "id": id})).await;
    assert_eq!(recv_json(&mut client, "snapshot").await["t"], "snapshot");

    send_json(
        &mut client,
        &serde_json::json!({"t": "kill", "req": "k1", "id": id}),
    )
    .await;
    let mut ok = false;
    let mut exited = false;
    let mut removed = false;
    while !(ok && exited && removed) {
        let frame = recv_json(&mut client, "kill frames").await;
        match frame["t"].as_str() {
            Some("ok") => {
                assert_eq!(frame["req"], "k1");
                ok = true;
            }
            Some("exited") => {
                assert_eq!(frame["id"], id);
                assert_eq!(frame["code"], 1, "a signalled child reports its death");
                exited = true;
            }
            Some("session_removed") => {
                assert_eq!(frame["id"], id);
                removed = true;
            }
            // Straggler pre-kill output.
            Some("out") => {}
            other => panic!("unexpected frame during kill: {other:?}"),
        }
    }

    send_json(&mut client, &serde_json::json!({"t": "list", "req": "l1"})).await;
    let listed = recv_json(&mut client, "sessions").await;
    assert_eq!(listed["t"], "sessions");
    assert!(
        listed["items"].as_array().expect("items").is_empty(),
        "a killed session leaves the list"
    );
    // `ok` is sent after the hub finished the kill, so the row is final.
    assert_eq!(
        db.get_interactive_session_status(&id)
            .expect("db read")
            .as_deref(),
        Some("error")
    );
    server.abort();
}

/// A child that exits on its own sends `exited` to attached connections
/// first, then `session_removed` to every connection, and leaves the list:
/// re-attaching answers `not_found`. The exit is triggered after the attach
/// (an instant child like `true` would exit before anyone attaches, and
/// `exited` goes only to currently attached connections).
#[tokio::test]
async fn natural_exit_sends_exited_to_attached() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let state = SessionsState::for_test(test_hub(&db), "token".to_string());
    let (addr, server) = serve_state(state).await;
    let mut client = connect_client(addr, Some("token")).await;
    assert_eq!(recv_json(&mut client, "hello").await["t"], "hello");

    send_json(
        &mut client,
        &serde_json::json!({
            "t": "spawn", "req": "s1", "kind": "terminal",
            "cli": "sh", "workdir": workdir.path().to_string_lossy(),
        }),
    )
    .await;
    let mut id = String::new();
    for _ in 0..2 {
        let frame = recv_json(&mut client, "spawned/added").await;
        if frame["t"] == "spawned" {
            assert_eq!(frame["req"], "s1");
            id = frame["id"].as_str().expect("spawned id").to_string();
        }
    }
    assert!(!id.is_empty());
    send_json(&mut client, &serde_json::json!({"t": "attach", "id": id})).await;
    assert_eq!(recv_json(&mut client, "snapshot").await["t"], "snapshot");

    send_json(
        &mut client,
        &serde_json::json!({"t": "input", "id": id, "data": encode_b64(b"exit\n")}),
    )
    .await;
    let mut exited = false;
    let mut removed = false;
    while !(exited && removed) {
        let frame = recv_json(&mut client, "out/exited/removed").await;
        match frame["t"].as_str() {
            Some("out") => {}
            Some("exited") => {
                assert_eq!(frame["id"], id);
                assert_eq!(frame["code"], 0);
                assert!(!removed, "`exited` arrives before `session_removed`");
                exited = true;
            }
            Some("session_removed") => {
                assert_eq!(frame["id"], id);
                assert!(exited, "`exited` arrives before `session_removed`");
                removed = true;
            }
            other => panic!("unexpected frame: {other:?}"),
        }
    }

    send_json(&mut client, &serde_json::json!({"t": "list", "req": "l1"})).await;
    let listed = recv_json(&mut client, "sessions").await;
    let items = listed["items"].as_array().expect("items");
    assert!(
        items.is_empty(),
        "a naturally exited session leaves the list"
    );

    send_json(&mut client, &serde_json::json!({"t": "attach", "id": id})).await;
    let error = recv_json(&mut client, "not_found").await;
    assert_eq!(error["t"], "error");
    assert_eq!(error["code"], "not_found");
    server.abort();
}

/// A natural exit emits `exited` (attached-only) then `session_removed`,
/// in that order, and drops the session from `get`/`list`.
#[test]
fn natural_exit_drops_from_list_and_emits_both() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &terminal_spawn("cat", &workdir.path().to_string_lossy()),
    );
    let id = session.id.clone();
    let mut events = hub.subscribe_events();

    hub.record_natural_exit(&session, 3);

    match events.try_recv().expect("the first event") {
        HubEvent::Exited {
            id: got,
            code,
            to_all,
        } => {
            assert_eq!(got, id);
            assert_eq!(code, 3);
            assert!(!to_all, "a natural exit stays attached-only");
        }
        other => panic!("expected `exited` first, got {other:?}"),
    }
    match events.try_recv().expect("the second event") {
        HubEvent::SessionRemoved(got) => assert_eq!(got, id),
        other => panic!("expected `session_removed` second, got {other:?}"),
    }
    assert!(hub.get(&id).is_none());
    assert!(
        hub.list().iter().all(|s| s.id != id),
        "the exited session leaves the list"
    );
}

/// A natural agent exit marks its `interactive_sessions` row finished.
#[test]
fn natural_exit_marks_agent_row_finished() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, _guard) = KillGuard::spawn(
        &hub,
        &agent_spawn("true", &workdir.path().to_string_lossy()),
    );
    let id = session.id.clone();
    drop(session);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let status = db.get_interactive_session_status(&id).expect("db read");
        if status.as_deref() == Some("completed") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the exited row was never marked finished"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// A natural exit already removes the session, so a later hub-level kill
/// finds nothing.
#[test]
fn kill_after_natural_exit_removes_the_session() {
    let (db, _db_dir) = test_db();
    let workdir = tempfile::tempdir().expect("workdir");
    let hub = test_hub(&db);
    let (session, guard) = KillGuard::spawn(
        &hub,
        &agent_spawn("true", &workdir.path().to_string_lossy()),
    );
    let id = session.id.clone();
    drop(session);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while hub.get(&id).is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "the exited session was never removed"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(hub.kill(&id), None);
    assert!(hub.get(&id).is_none());
    drop(guard);
}
