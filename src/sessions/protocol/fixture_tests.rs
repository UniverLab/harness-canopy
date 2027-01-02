//! Pins the Remote frames the web half tests against. Each covered frame is
//! serialised from a fixed sample and compared with its file under
//! `tests/fixtures/remote_frames/<type>.json`. Run with
//! `CANOPY_UPDATE_FRAME_FIXTURES=1` to rewrite the files from the serialisers.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value;

use super::{
    notification_frame, notifications_frame, notifications_state_frame, ok_frame, push_prefs_frame,
};
use crate::db::notifications::NotificationRow;

const UPDATE_VAR: &str = "CANOPY_UPDATE_FRAME_FIXTURES";

fn fixture_dir() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/remote_frames"
    ))
}

fn sample_row(id: i64, kind: &str, title: &str, created_at: &str) -> NotificationRow {
    NotificationRow {
        id,
        kind: kind.to_string(),
        title: title.to_string(),
        body: format!("{title}: the body of the notification."),
        graph_id: Some("graph-1".to_string()),
        session_id: Some("session-1".to_string()),
        file_id: Some("file-1".to_string()),
        created_at: created_at.to_string(),
        read_at: Some("2026-12-26T07:00:00Z".to_string()),
    }
}

fn sample_rows() -> Vec<NotificationRow> {
    vec![
        sample_row(
            7,
            "graph_completed",
            "Graph finished",
            "2026-12-26T06:00:00Z",
        ),
        sample_row(6, "graph_blocked", "Graph blocked", "2026-12-25T18:30:00Z"),
    ]
}

fn sample_kinds() -> BTreeMap<String, bool> {
    BTreeMap::from([
        ("graph_completed".to_string(), true),
        ("file_received".to_string(), false),
    ])
}

/// Each covered frame's file stem and the serialiser's output for its sample.
fn covered_frames() -> Vec<(&'static str, String)> {
    let rows = sample_rows();
    vec![
        (
            "notifications",
            notifications_frame("req-1", &rows, 1, true),
        ),
        ("notification", notification_frame(&rows[0], 1)),
        (
            "notifications_state",
            notifications_state_frame(&[7, 6], false, 1),
        ),
        ("push_prefs", push_prefs_frame("req-2", &sample_kinds())),
        ("ok", ok_frame("req-3")),
    ]
}

fn parse(text: &str, what: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("{what} is not JSON: {e}"))
}

/// Files in the fixture directory that no covered frame produces.
fn unlisted_files(frames: &[(&str, String)]) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(fixture_dir()) else {
        return Vec::new();
    };
    let listed: Vec<String> = frames
        .iter()
        .map(|(name, _)| format!("{name}.json"))
        .collect();
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            let file = path
                .file_name()
                .and_then(|f| f.to_str())
                .unwrap_or_default();
            !listed.iter().any(|name| name == file)
        })
        .collect()
}

fn rewrite_fixtures(frames: &[(&str, String)]) {
    let dir = fixture_dir();
    std::fs::create_dir_all(&dir).expect("create fixture directory");
    for (name, json) in frames {
        let pretty = serde_json::to_string_pretty(&parse(json, name)).expect("pretty JSON");
        std::fs::write(dir.join(format!("{name}.json")), pretty + "\n").expect("write fixture");
    }
    for stale in unlisted_files(frames) {
        std::fs::remove_file(&stale).expect("remove stale fixture");
    }
}

fn check_fixtures(frames: &[(&str, String)]) {
    for (name, json) in frames {
        let path = fixture_dir().join(format!("{name}.json"));
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{} is missing: {e}", path.display()));
        assert_eq!(
            parse(&text, name),
            parse(json, name),
            "{name}.json differs from its serialiser; rerun with {UPDATE_VAR}=1 to rewrite it"
        );
    }
    let stale = unlisted_files(frames);
    assert!(
        stale.is_empty(),
        "fixture files for no covered frame: {stale:?}"
    );
}

#[test]
fn remote_frame_fixtures_match_the_serialisers() {
    let frames = covered_frames();
    if std::env::var(UPDATE_VAR).as_deref() == Ok("1") {
        rewrite_fixtures(&frames);
    } else {
        check_fixtures(&frames);
    }
}
