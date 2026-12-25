//! `canopy remote mcp token` behaviour: the `--ttl` parser, the create
//! lifetime, the `list` rows for both origins, and `revoke --all`. Each test
//! breaks when its branch regresses: a bad duration accepted, a lifetime
//! ignored, an OAuth row missing from the listing, or a revoke that skips one
//! origin or emits the wrong frames.

use chrono::{DateTime, Duration, Utc};

use super::mcp_token_cli::{
    create, format_row, oauth_scopes, parse_ttl, resolve_ttl, revoke, revoke_all,
};
use super::mcp_token_sync::{
    requeue_revocations, revoke_frames, take_pending_revocations, MAX_ACTIVE_TOKENS,
};
use crate::db::remote_mcp_tokens::{hash_token, RemoteMcpToken, ORIGIN_CLI};
use crate::db::Database;

fn open_db(dir: &tempfile::TempDir) -> Database {
    Database::new(&dir.path().join("cli.db")).expect("database")
}

/// A stored row minted by `origin`, expiring in 30 days, not revoked.
fn row(id: &str, origin: &str, client_name: Option<&str>) -> RemoteMcpToken {
    RemoteMcpToken {
        token_id: id.to_string(),
        label: format!("label-{id}"),
        token_hash: hash_token(&format!("cnpy_42_{id}")),
        scopes: "read".to_string(),
        created_at: Utc::now().to_rfc3339(),
        expires_at: Some((Utc::now() + Duration::days(30)).to_rfc3339()),
        revoked_at: None,
        origin: origin.to_string(),
        client_name: client_name.map(str::to_string),
    }
}

#[test]
fn parse_ttl_accepts_the_documented_forms_and_bounds() {
    assert_eq!(parse_ttl("30m").unwrap(), Duration::minutes(30));
    assert_eq!(parse_ttl("2h").unwrap(), Duration::hours(2));
    assert_eq!(parse_ttl("24h").unwrap(), Duration::hours(24));
    assert_eq!(parse_ttl("30d").unwrap(), Duration::days(30));
    assert_eq!(parse_ttl("5m").unwrap(), Duration::minutes(5));
    assert_eq!(parse_ttl("90d").unwrap(), Duration::days(90));
}

#[test]
fn parse_ttl_refuses_out_of_bounds_and_malformed_values() {
    for bad in [
        "4m",
        "91d",
        "0h",
        "abc",
        "",
        "30",
        "-5h",
        "2w",
        "h",
        "99999999999999999999d",
    ] {
        assert!(parse_ttl(bad).is_err(), "{bad:?} must be refused");
    }
}

#[test]
fn ttl_days_is_a_day_alias_for_ttl() {
    assert_eq!(resolve_ttl("30d", Some(1)).unwrap(), Duration::hours(24));
    assert_eq!(resolve_ttl("2h", None).unwrap(), Duration::hours(2));
    assert!(resolve_ttl("30d", Some(0)).is_err());
}

#[test]
fn a_two_hour_token_expires_two_hours_after_creation() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    let now: DateTime<Utc> = Utc::now();
    create(
        &db,
        "ci",
        &["read".to_string()],
        Duration::hours(2),
        now,
        42,
    )
    .unwrap();
    let tokens = db.list_remote_mcp_tokens().unwrap();
    assert_eq!(tokens.len(), 1);
    let expires = DateTime::parse_from_rfc3339(tokens[0].expires_at.as_deref().unwrap())
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(expires, now + Duration::hours(2));
    assert_eq!(tokens[0].origin, ORIGIN_CLI);
}

#[test]
fn list_rows_show_both_origins() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&row("cli1", ORIGIN_CLI, None))
        .unwrap();
    db.insert_remote_mcp_token(&row("oa1", "oauth", Some("claude-desktop")))
        .unwrap();
    let now = Utc::now();
    let tokens = db.list_remote_mcp_tokens().unwrap();
    let rows: Vec<String> = tokens.iter().map(|token| format_row(token, now)).collect();
    let cli = rows
        .iter()
        .find(|line| line.starts_with("cli1"))
        .expect("cli row");
    let oauth = rows
        .iter()
        .find(|line| line.starts_with("oa1"))
        .expect("oauth row");
    assert!(cli.contains("cli") && cli.contains("label-cli1") && cli.contains("active"));
    assert!(
        oauth.contains("oauth")
            && oauth.contains("claude-desktop")
            && oauth.contains("scopes=read")
    );
    assert!(oauth.contains("expires_at=") && oauth.ends_with("active"));
}

/// `token revoke` and `revoke --all` queue each id for the running daemon,
/// which sends `mcp_token_revoke` on its next tick. A failed send requeues
/// the ids. Breaks when the CLI stops queueing: the relay would then learn
/// of a revoke only from the next sync, or never.
#[test]
fn a_revoke_queues_its_frames_for_the_daemon_and_a_failed_send_requeues_them() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&row("cli1", ORIGIN_CLI, None))
        .unwrap();
    db.insert_remote_mcp_token(&row("oa1", "oauth", Some("claude-desktop")))
        .unwrap();
    revoke(&db, "cli1", Utc::now()).unwrap();
    assert_eq!(take_pending_revocations(&db), vec!["cli1".to_string()]);
    revoke_all(&db, Utc::now()).unwrap();
    assert_eq!(take_pending_revocations(&db), vec!["oa1".to_string()]);
    assert!(
        take_pending_revocations(&db).is_empty(),
        "each id is taken once"
    );
    requeue_revocations(&db, &["oa1".to_string()]);
    assert_eq!(take_pending_revocations(&db), vec!["oa1".to_string()]);
}

#[test]
fn revoke_all_revokes_both_origins_and_emits_one_revoke_per_id() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&row("cli1", ORIGIN_CLI, None))
        .unwrap();
    db.insert_remote_mcp_token(&row("oa1", "oauth", Some("claude-desktop")))
        .unwrap();
    let ids = db
        .revoke_all_remote_mcp_tokens(&Utc::now().to_rfc3339())
        .unwrap();
    assert_eq!(ids, vec!["cli1".to_string(), "oa1".to_string()]);
    for token in db.list_remote_mcp_tokens().unwrap() {
        assert!(
            token.revoked_at.is_some(),
            "{} must be revoked",
            token.token_id
        );
    }
    let frames = revoke_frames(&db, &ids);
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0]["type"], "mcp_token_revoke");
    assert_eq!(frames[0]["token_id"], "cli1");
    assert_eq!(frames[0]["origin"], "host");
    assert_eq!(frames[1]["token_id"], "oa1");
    assert_eq!(
        frames[1]["origin"], "oauth",
        "a grant's revoke names its origin so the relay drops the grant"
    );
    assert!(db
        .revoke_all_remote_mcp_tokens(&Utc::now().to_rfc3339())
        .unwrap()
        .is_empty());
}

#[test]
fn a_workspace_token_needs_the_risk_flag_and_other_scopes_do_not() {
    use super::mcp_token_cli::require_workspace_risk_ack;
    let workspace = vec!["read".to_string(), "workspace".to_string()];
    let refused = require_workspace_risk_ack(&workspace, false).unwrap_err();
    assert!(
        refused.to_string().contains("--allow-workspace-risk"),
        "{refused}"
    );
    assert!(require_workspace_risk_ack(&workspace, true).is_ok());
    let plain = vec!["read".to_string(), "orchestrate".to_string()];
    assert!(require_workspace_risk_ack(&plain, false).is_ok());
}

#[test]
fn a_workspace_scope_token_is_accepted_at_create() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    let now = Utc::now();
    let scopes = vec!["workspace".to_string()];
    create(&db, "cloud", &scopes, Duration::hours(2), now, 7).unwrap();
    let stored = db.list_remote_mcp_tokens().unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].scopes, "workspace");
}

/// `token revoke <grant_id>` revokes the OAuth row when no host token has the
/// id, and the queued frame carries `origin: oauth`.
#[test]
fn revoke_by_id_covers_an_oauth_grant() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    db.insert_remote_mcp_token(&row("oa1", "oauth", Some("claude-desktop")))
        .unwrap();
    revoke(&db, "oa1", Utc::now()).unwrap();
    let row = db
        .get_remote_mcp_token_by_origin(crate::db::remote_mcp_tokens::ORIGIN_OAUTH, "oa1")
        .unwrap()
        .unwrap();
    assert!(row.revoked_at.is_some());
    let frames = revoke_frames(&db, &take_pending_revocations(&db));
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["token_id"], "oa1");
    assert_eq!(frames[0]["origin"], "oauth");
}

/// `canopy remote mcp oauth <target>`: `off` is none, a scope list keeps the
/// known scopes, and an unknown scope is refused naming the accepted ones.
#[test]
fn oauth_scopes_parses_off_and_lists_and_refuses_the_unknown() {
    assert!(oauth_scopes("off").unwrap().is_empty());
    assert_eq!(
        oauth_scopes("read,orchestrate").unwrap(),
        vec!["read".to_string(), "orchestrate".to_string()]
    );
    assert_eq!(oauth_scopes(" read ").unwrap(), vec!["read".to_string()]);
    let refused = oauth_scopes("read,workspace").unwrap_err();
    let message = refused.to_string();
    assert!(message.contains("workspace"), "{message}");
    assert!(
        message.contains("read") && message.contains("orchestrate"),
        "{message}"
    );
    assert!(oauth_scopes("").is_err() && oauth_scopes(" , ").is_err());
}

/// OAuth rows do not count toward the 100 active tokens this host may create.
#[test]
fn live_grants_do_not_block_a_token_create() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_db(&dir);
    for index in 0..MAX_ACTIVE_TOKENS {
        db.insert_remote_mcp_token(&row(&format!("oa{index}"), "oauth", Some("client")))
            .unwrap();
    }
    let scopes = vec!["read".to_string()];
    create(&db, "phone", &scopes, Duration::hours(2), Utc::now(), 7)
        .expect("a grant does not take a host token's slot");
}

/// `oauth status` prints the setting's valid scopes on line one.
#[test]
fn oauth_status_shows_only_the_valid_setting_scopes() {
    use super::mcp_token_cli::oauth_status_lines;
    let now = Utc::now();
    let setting = vec!["workspace".to_string(), "read".to_string()];
    assert_eq!(oauth_status_lines(&setting, &[], now)[0], "mcp oauth: read");
    let none = vec!["workspace".to_string()];
    assert_eq!(oauth_status_lines(&none, &[], now)[0], "mcp oauth: off");
}

/// A grant's line shows the scopes it really gets: its own scopes that the
/// setting also lists, never `workspace`.
#[test]
fn oauth_status_shows_each_grant_effective_scopes() {
    use super::mcp_token_cli::oauth_status_lines;
    let now = Utc::now();
    let mut grant = row("oa1", "oauth", Some("claude"));
    grant.scopes = "read,workspace".to_string();
    let setting = vec!["read".to_string(), "workspace".to_string()];
    let lines = oauth_status_lines(&setting, std::slice::from_ref(&grant), now);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1], "  oa1  claude  scopes=read");
    let off = vec!["workspace".to_string()];
    let lines = oauth_status_lines(&off, std::slice::from_ref(&grant), now);
    assert_eq!(lines[1], "  oa1  claude  scopes=off");
}

/// A dirty client name is printed without its control or direction
/// characters, in the status line and in `list`.
#[test]
fn a_dirty_client_name_is_printed_clean() {
    use super::mcp_token_cli::oauth_status_lines;
    let now = Utc::now();
    let dirty = "\u{202E}evil\u{0007}\n";
    let grant = row("oa2", "oauth", Some(dirty));
    let lines = oauth_status_lines(&["read".to_string()], std::slice::from_ref(&grant), now);
    assert_eq!(lines[1], "  oa2  evil  scopes=read");
    let listed = format_row(&grant, now);
    assert!(listed.contains("evil"), "{listed}");
    assert!(
        !listed.contains('\u{202E}') && !listed.contains('\u{7}') && !listed.contains('\n'),
        "{listed:?}"
    );
}

/// A CLI token's label is printed as stored: the cleaning covers OAuth names.
#[test]
fn a_cli_token_row_keeps_its_label_unchanged() {
    let now = Utc::now();
    let mut cli = row("cli2", ORIGIN_CLI, None);
    cli.label = "ci\u{202E}x".to_string();
    let line = format_row(&cli, now);
    assert!(line.contains("ci\u{202E}x"), "{line:?}");
}
