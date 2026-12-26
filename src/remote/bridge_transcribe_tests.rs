//! The bridge's dictation arms: owner-only, part order, missing parts, the
//! size and mime limits, busy, cancel, and the full run through the
//! owner's configured command.

use std::time::Duration;

use serde_json::Value;

use super::transcribe::MAX_AUDIO_BYTES;
use super::{RemoteBridge, CHUNK_BYTES};
use crate::db::Database;
use crate::domain::remote_config::RemoteConfig;
use crate::sessions::catalog::{catalog_frame, CatalogData};
use crate::sessions::outbound::{self, ConnRx};
use crate::sessions::protocol::{transcribe_cancel_frame, transcribe_frame};
use crate::sessions::ws::SessionsState;
use crate::sessions::SessionHub;

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn state() -> (std::sync::Arc<SessionsState>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = std::sync::Arc::new(Database::new(&dir.path().join("test.db")).expect("db"));
    let hub = SessionHub::with_broadcast_capacity(db, "test-host".to_string(), 256);
    (SessionsState::for_test(hub, "token".to_string()), dir)
}

fn owner_bridge() -> (RemoteBridge, outbound::ConnTx, ConnRx) {
    let (state, _dir) = state();
    let mut bridge = RemoteBridge::new(state);
    bridge.set_owner(true);
    let (out, rx) = outbound::channel();
    (bridge, out, rx)
}

async fn next_frame(rx: &mut ConnRx) -> Option<Value> {
    let frame = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .ok()??;
    serde_json::from_str(&frame).ok()
}

async fn no_frame(rx: &mut ConnRx) -> bool {
    tokio::time::timeout(Duration::from_millis(150), rx.recv())
        .await
        .is_err()
}

fn part(req: &str, part: u32, parts: u32, data: &[u8]) -> String {
    transcribe_frame(req, "audio/webm", part, parts, data)
}

#[tokio::test]
async fn a_guest_is_refused_and_nothing_is_collected() {
    let (mut bridge, out, mut rx) = owner_bridge();
    bridge.set_owner(false);
    bridge.handle_text(&part("g1", 0, 1, b"x"), &out).await;
    let frame = next_frame(&mut rx).await.expect("an answer");
    assert_eq!(frame["t"], "error");
    assert_eq!(frame["code"], "forbidden");
    assert_eq!(frame["req"], "g1");
    assert!(bridge.transcription.is_none());
}

#[tokio::test]
async fn parts_out_of_order_run_once_all_have_arrived() {
    let (dir, _guard) = configured_home("printf 'hello there'").await;
    let (mut bridge, out, mut rx) = owner_bridge();
    bridge.handle_text(&part("o1", 1, 2, b"bb"), &out).await;
    assert!(no_frame(&mut rx).await, "a partial request answers nothing");
    bridge.handle_text(&part("o1", 0, 2, b"aa"), &out).await;
    let frame = next_frame(&mut rx).await.expect("the transcript");
    assert_eq!(frame["t"], "transcribed", "got {frame}");
    assert_eq!(frame["req"], "o1");
    assert_eq!(frame["text"], "hello there");
    drop(dir);
}

#[tokio::test]
async fn a_missing_part_never_starts_the_command() {
    let (mut bridge, out, mut rx) = owner_bridge();
    bridge.handle_text(&part("m1", 0, 2, b"aa"), &out).await;
    assert!(no_frame(&mut rx).await);
    assert!(bridge
        .transcription
        .as_ref()
        .is_some_and(|t| !t.is_running()));
}

#[tokio::test]
async fn no_configured_command_is_an_error_naming_the_setting() {
    let (_dir, _guard) = configured_home("").await;
    let (mut bridge, out, mut rx) = owner_bridge();
    bridge.handle_text(&part("n1", 0, 1, b"aa"), &out).await;
    let frame = next_frame(&mut rx).await.expect("an answer");
    assert_eq!(frame["t"], "error");
    assert_eq!(frame["req"], "n1");
    assert!(frame["message"]
        .as_str()
        .is_some_and(|m| m.contains("transcribe_command")));
}

#[tokio::test]
async fn a_recording_past_two_mebibytes_is_refused_with_its_reason() {
    let (mut bridge, out, mut rx) = owner_bridge();
    let chunk = vec![0u8; CHUNK_BYTES];
    let needed = MAX_AUDIO_BYTES / CHUNK_BYTES + 2;
    for index in 0..needed as u32 {
        bridge
            .handle_text(&part("big", index, needed as u32 + 1, &chunk), &out)
            .await;
    }
    let mut last = None;
    while let Some(frame) = next_frame_now(&mut rx) {
        last = Some(frame);
    }
    let frame = last.expect("the oversize part is refused");
    assert_eq!(frame["code"], "bad_request");
    assert!(frame["message"]
        .as_str()
        .is_some_and(|m| m.contains("2 MiB")));
}

#[tokio::test]
async fn a_second_request_while_one_is_in_progress_is_busy() {
    let (mut bridge, out, mut rx) = owner_bridge();
    bridge.handle_text(&part("first", 0, 2, b"aa"), &out).await;
    bridge.handle_text(&part("second", 0, 1, b"bb"), &out).await;
    let frame = next_frame(&mut rx).await.expect("an answer");
    assert_eq!(frame["code"], "busy");
    assert_eq!(frame["req"], "second");
}

#[tokio::test]
async fn an_unsupported_mime_type_is_refused() {
    let (mut bridge, out, mut rx) = owner_bridge();
    let frame_text = transcribe_frame("mime", "text/plain", 0, 1, b"aa");
    bridge.handle_text(&frame_text, &out).await;
    let frame = next_frame(&mut rx).await.expect("an answer");
    assert_eq!(frame["code"], "bad_request");
    assert_eq!(frame["req"], "mime");
}

#[tokio::test]
async fn a_mime_with_a_codec_parameter_reaches_the_collector() {
    let (mut bridge, out, mut rx) = owner_bridge();
    let frame_text = transcribe_frame("codec", "audio/webm;codecs=opus", 0, 2, b"aa");
    bridge.handle_text(&frame_text, &out).await;
    assert!(no_frame(&mut rx).await, "an accepted part answers nothing");
    assert!(
        bridge.transcription.is_some(),
        "the part is collected, not refused"
    );
}

#[tokio::test]
async fn a_repeated_part_is_refused() {
    let (mut bridge, out, mut rx) = owner_bridge();
    bridge.handle_text(&part("dup", 0, 2, b"aa"), &out).await;
    bridge.handle_text(&part("dup", 0, 2, b"aa"), &out).await;
    let frame = next_frame(&mut rx).await.expect("an answer");
    assert_eq!(frame["code"], "bad_request");
}

#[tokio::test]
async fn cancel_drops_the_collected_parts_silently() {
    let (mut bridge, out, mut rx) = owner_bridge();
    bridge.handle_text(&part("c1", 0, 2, b"aa"), &out).await;
    bridge
        .handle_text(&transcribe_cancel_frame("other"), &out)
        .await;
    assert!(
        bridge.transcription.is_some(),
        "another request's cancel is ignored"
    );
    bridge
        .handle_text(&transcribe_cancel_frame("c1"), &out)
        .await;
    assert!(bridge.transcription.is_none());
    assert!(no_frame(&mut rx).await, "a cancel answers nothing");
}

#[tokio::test]
async fn a_lost_device_cancels_the_transcription() {
    let (mut bridge, out, _rx) = owner_bridge();
    bridge.handle_text(&part("gone", 0, 2, b"aa"), &out).await;
    bridge.abort();
    assert!(bridge.transcription.is_none());
}

/// Point `CANOPY_HOME_OVERRIDE` at a temp home whose config names a script
/// that prints `body`; the guard holds the env lock for the test.
async fn configured_home(body: &str) -> (tempfile::TempDir, tokio::sync::MutexGuard<'static, ()>) {
    let guard = ENV_LOCK.lock().await;
    let home = tempfile::tempdir().expect("home");
    // `canopy_dir()` is `<override>/.canopy`.
    let canopy = home.path().join(".canopy");
    std::fs::create_dir_all(&canopy).expect("canopy dir");
    if !body.is_empty() {
        let script = canopy.join("transcriber.sh");
        std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).expect("script");
        let config = format!(
            "[remote]\ntranscribe_command = [\"/bin/sh\", \"{}\"]\n",
            script.display()
        );
        std::fs::write(canopy.join("config.toml"), config).expect("config");
    }
    std::env::set_var("CANOPY_HOME_OVERRIDE", home.path());
    (home, guard)
}

fn next_frame_now(rx: &mut ConnRx) -> Option<Value> {
    let frame = rx.try_recv().ok()?;
    serde_json::from_str(&frame).ok()
}

#[test]
fn the_transcribe_command_is_empty_by_default() {
    assert!(RemoteConfig::default().transcribe_command.is_empty());
}

fn catalog(stt: bool) -> CatalogData {
    CatalogData {
        clis: Vec::new(),
        projects: Vec::new(),
        presets: Vec::new(),
        skills: Vec::new(),
        stt,
    }
}

#[test]
fn the_catalog_offers_stt_only_when_the_owner_set_a_command() {
    let absent: Value = serde_json::from_str(&catalog_frame("c", &catalog(false))).expect("json");
    assert!(absent.get("stt").is_none(), "stt is absent when unset");
    let present: Value = serde_json::from_str(&catalog_frame("c", &catalog(true))).expect("json");
    assert_eq!(present["stt"], true);
}

#[test]
fn a_guest_never_sees_stt_in_the_catalog() {
    let guest: Value =
        serde_json::from_str(&catalog_frame("g", &catalog(true).for_peer(false))).expect("json");
    assert!(guest.get("stt").is_none(), "a guest learns nothing of stt");
    let owner: Value =
        serde_json::from_str(&catalog_frame("o", &catalog(true).for_peer(true))).expect("json");
    assert_eq!(owner["stt"], true);
}
