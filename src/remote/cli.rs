//! CLI handlers for `canopy remote …` — the GitHub identity the relay uses
//! to admit only this owner's hosts, plus pairing, devices and the relay
//! switch.
//!
//! All operations go through [`super::auth`], [`super::pairing`] and
//! [`super::devices`] so the TUI (later specs) can call the same functions
//! without shelling out.

use anyhow::{bail, Result};
use clap::Subcommand;
use serde_json::json;

use super::auth::{self, RemoteEndpoints};
use super::devices::RemoteDevices;
use super::hostkey::HostKey;
use crate::db::Database;
use crate::domain::canopy_config::CanopyConfig;

#[derive(Subcommand, Debug)]
pub enum RemoteAction {
    /// Sign in to GitHub with the OAuth device flow (identity only, no scopes).
    Login,
    /// Delete the stored GitHub identity.
    Logout,
    /// Show the sign-in state, whether remote is enabled, and the relay URL.
    Status {
        /// Print `{signed_in, login, enabled, relay_url, last_error,
        /// last_reconnect, config_fault?}` as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Enable the relay connection (`[remote] enabled = true`).
    On {
        /// Skip the `Type 'yes' to confirm` prompt (for scripts).
        #[arg(long)]
        yes: bool,
    },
    /// Disable the relay connection (`[remote] enabled = false`).
    Off,
    /// Create a one-time pairing code, its link and a terminal QR code.
    Pair {
        /// Skip the `Type 'yes' to confirm` prompt (for scripts).
        #[arg(long)]
        yes: bool,
    },
    /// List paired browsers.
    Devices {
        /// Print the list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Revoke a paired browser by device id.
    Revoke {
        /// Device id (first 16 hex chars of SHA-256 over the browser key).
        device_id: String,
        /// Skip the `Type 'yes' to confirm` prompt (for scripts).
        #[arg(long)]
        yes: bool,
    },
    /// Disconnect a paired browser by device id, keeping the pairing.
    Disconnect {
        /// Device id (first 16 hex chars of SHA-256 over the browser key).
        device_id: String,
    },
    /// Issue a guest invite code for a GitHub login (printed once, stored as
    /// a hash only); the first device to redeem it keeps access until the
    /// invite expires or is revoked.
    Invite {
        /// GitHub login the invite is issued to.
        login: String,
        /// Days the invite stays live.
        #[arg(long, default_value_t = super::invite::DEFAULT_DAYS)]
        days: i64,
    },
    /// List guest invites with expiry and used state.
    Invites {
        /// Print the list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Revoke a guest invite by code, or every live invite by login.
    Uninvite {
        /// Invite code (`CNR-…`) or GitHub login.
        target: String,
    },
    /// Trust a guest with sessions (view-only unless `--write` or
    /// `--write-session` is passed).
    TrustAdd {
        /// GitHub login to trust.
        login: String,
        /// Grant every session instead of the named ones.
        #[arg(long)]
        all: bool,
        /// Granted session name (repeatable).
        #[arg(long = "session")]
        sessions: Vec<String>,
        /// Allow uploads into the granted sessions.
        #[arg(long)]
        upload: bool,
        /// Grant write on every granted session.
        #[arg(long)]
        write: bool,
        /// Grant write on one session (repeatable).
        #[arg(long = "write-session")]
        write_sessions: Vec<String>,
        /// Skip the `Type 'yes' to confirm` prompt (for scripts).
        #[arg(long)]
        yes: bool,
    },
    /// Forward a loopback port to the paired phone's tunnel.
    Forward {
        /// Loopback port to forward (1024..=65535, must listen now).
        port: Option<u16>,
        /// List the tunnel forward rules (forwards live per session).
        #[arg(long)]
        list: bool,
        /// Close one forwarded port.
        #[arg(long)]
        close: Option<u16>,
    },
    /// Remote MCP: scoped bearer tokens for `remote.univerlab.org`.
    Mcp {
        #[command(subcommand)]
        action: super::mcp_token_cli::McpAction,
    },
}

/// Handle one `canopy remote` subcommand.
pub async fn handle_remote_action(action: RemoteAction) -> Result<()> {
    match action {
        RemoteAction::Login => handle_login().await,
        RemoteAction::Logout => handle_logout(),
        RemoteAction::Status { json } => handle_status(json),
        RemoteAction::On { yes } => handle_switch(true, yes),
        RemoteAction::Off => handle_switch(false, false),
        RemoteAction::Pair { yes } => handle_pair(yes),
        RemoteAction::Devices { json } => handle_devices(json),
        RemoteAction::Revoke { device_id, yes } => handle_revoke(&device_id, yes),
        RemoteAction::Disconnect { device_id } => handle_disconnect(&device_id),
        RemoteAction::Invite { login, days } => handle_invite(&login, days).await,
        RemoteAction::TrustAdd {
            login,
            all,
            sessions,
            upload,
            write,
            write_sessions,
            yes,
        } => handle_trust_add(&login, all, &sessions, upload, write, &write_sessions, yes),
        RemoteAction::Invites { json } => handle_invites(json),
        RemoteAction::Uninvite { target } => handle_uninvite(&target),
        RemoteAction::Forward { port, list, close } => handle_forward(port, list, close),
        RemoteAction::Mcp { action } => super::mcp_token_cli::handle_mcp_action(action),
    }
}

/// `canopy remote forward`: the CLI entry point into the tunnel forward
/// list. The daemon keeps host-wide CLI forwards in memory only (opened
/// here, never persisted); every live bridge lists them alongside its
/// per-session `tunnel_open` table, so a port enters a forward list only
/// through `tunnel_open` or this command, never implicitly. This process
/// holds no forwards itself: each subcommand POSTs to the daemon's
/// `/admin/remote` tunnel actions, which apply the same allow rules the
/// bridge uses.
fn handle_forward(port: Option<u16>, list: bool, close: Option<u16>) -> Result<()> {
    if list {
        let body = admin_post(&tunnel_list_body())?;
        let listed = parse_tunnel_list(&body);
        if listed.is_empty() {
            println!("tunnel forwards live on the daemon (in memory only);");
            println!("open one from the phone with tunnel_open, or forward one here first.");
        } else {
            for listed_port in listed {
                println!("forward 127.0.0.1:{listed_port} (loopback)");
            }
        }
        return Ok(());
    }
    if let Some(port) = close {
        let body = admin_post(&tunnel_close_body(port))?;
        let closed = body
            .get("closed")
            .and_then(|closed| closed.as_bool())
            .unwrap_or(false);
        if closed {
            println!("tunnel_closed {port}");
        } else {
            println!(
                "tunnel_closed {port} (no live forward; session forwards end with their channel)"
            );
        }
        return Ok(());
    }
    let Some(port) = port else {
        bail!("usage: canopy remote forward <port> | --list | --close <port>");
    };
    let body = admin_post(&tunnel_forward_body(port))?;
    let forwarded = body
        .get("forwarded")
        .and_then(|forwarded| forwarded.as_u64())
        .unwrap_or(u64::from(port));
    println!("forward 127.0.0.1:{forwarded} entered the forward list (listening now);");
    println!("open it from the phone with tunnel_open to view it there.");
    Ok(())
}

/// The `/admin/remote` body for `tunnel_list` (read-only, no confirm).
fn tunnel_list_body() -> serde_json::Value {
    serde_json::json!({ "action": "tunnel_list" })
}

/// The `/admin/remote` body for `tunnel_forward` (privileged: confirm).
fn tunnel_forward_body(port: u16) -> serde_json::Value {
    serde_json::json!({ "action": "tunnel_forward", "port": port, "confirm": true })
}

/// The `/admin/remote` body for `tunnel_close` (privileged: confirm).
fn tunnel_close_body(port: u16) -> serde_json::Value {
    serde_json::json!({ "action": "tunnel_close", "port": port, "confirm": true })
}

/// The sorted forward list from a `tunnel_list` answer body.
fn parse_tunnel_list(body: &serde_json::Value) -> Vec<u16> {
    let mut ports: Vec<u16> = body
        .get("forwards")
        .and_then(|forwards| forwards.as_array())
        .map(|forwards| {
            forwards
                .iter()
                .filter_map(|port| port.as_u64().and_then(|port| u16::try_from(port).ok()))
                .collect()
        })
        .unwrap_or_default();
    ports.sort_unstable();
    ports
}

async fn handle_login() -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let config = CanopyConfig::load(&data_dir);
    let identity = auth::login(
        &config.remote.github_client_id,
        &data_dir,
        &RemoteEndpoints::default(),
        |info| {
            println!(
                "Open https://github.com/login/device and enter {}",
                info.user_code
            );
            if let Some(uri) = &info.verification_uri_complete {
                println!("{uri}");
            }
        },
    )
    .await?;
    println!("Signed in to GitHub as {}.", identity.login);
    Ok(())
}

fn handle_logout() -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    auth::logout(&data_dir)?;
    println!("Signed out of GitHub.");
    println!("live connections close within a second while the daemon runs");
    Ok(())
}

fn handle_status(json: bool) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let mut config = CanopyConfig::load(&data_dir);
    let (enabled, relay_url) =
        crate::domain::config_cache::effective_status_remote(&data_dir, &config);
    config.remote.enabled = enabled;
    config.remote.relay_url = relay_url;
    let identity = auth::load_identity(&data_dir);
    let db = open_db(&data_dir).ok();
    let mut status = auth::build_remote_status(&config, identity.as_ref(), db.as_ref());
    status.config_fault = crate::domain::config_cache::read_fault_message(&data_dir);
    // The daemon's live phase when it answers; otherwise the local
    // fallback already in `status.relay` (off, a rejected phase, or
    // connecting). This is the state the pair guard checks.
    if let Some(relay) = daemon_relay(crate::resolve_port(None)) {
        status.relay = relay;
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }
    match &status.login {
        Some(login) => println!("login: {login}"),
        None => println!("not signed in"),
    }
    println!("enabled: {}", status.enabled);
    println!("relay_url: {}", status.relay_url);
    println!("{}", stun_status_line(status.stun_fallback.as_deref()));
    println!("relay: {}", status.relay);
    if let Some(at) = &status.last_reconnect {
        println!("last_reconnect: {at}");
    }
    if let Some(error) = &status.last_error {
        println!("last_error: {error}");
    }
    if let Some(fault) = &status.config_fault {
        println!("{fault}");
    }
    Ok(())
}

/// The `stun_fallback:` line `remote status` prints: the URL, or `none`
/// when no fallback is configured.
fn stun_status_line(stun_fallback: Option<&str>) -> String {
    match stun_fallback {
        Some(url) => format!("stun_fallback: {url}"),
        None => "stun_fallback: none".to_string(),
    }
}

/// `off` stays local (it only reduces access); `on` goes through the
/// daemon's admin route so the human confirmation is on record.
fn handle_switch(enabled: bool, yes: bool) -> Result<()> {
    if !enabled {
        let data_dir = crate::ensure_data_dir()?;
        crate::domain::settings::writer::write_keys(
            &data_dir,
            &[("remote.enabled", Some(toml_edit::Value::from(false)))],
        )?;
        println!("remote: off");
        return Ok(());
    }
    confirm_privileged(yes, "switch remote on")?;
    let _ = admin_post(
        &serde_json::json!({ "action": "set_enabled", "enabled": true, "confirm": true }),
    )?;
    println!("remote: on");
    Ok(())
}

/// The relay phase from the running daemon's `remote status`, or `None`
/// when the daemon is down or its answer is unreadable (the caller keeps
/// the local fallback). A refused connection answers at once; only a
/// half-open socket waits out the client's timeout.
fn daemon_relay(port: u16) -> Option<String> {
    let outcome = crate::tui::mcp_client::call_daemon_tool(
        &port.to_string(),
        "remote",
        &serde_json::json!({ "action": "status" }),
    )
    .ok()?;
    if outcome.is_error {
        return None;
    }
    serde_json::from_str::<super::panel::RemoteView>(&outcome.text)
        .ok()
        .map(|view| view.relay)
}

/// POST one body to the daemon's admin route, mapping its refusal onto the
/// CLI's error shape (message printed, non-zero exit).
fn admin_post(body: &serde_json::Value) -> Result<serde_json::Value> {
    super::admin_client::admin_remote_post(&crate::resolve_port(None).to_string(), body)
        .map_err(anyhow::Error::msg)
}

fn handle_pair(yes: bool) -> Result<()> {
    confirm_privileged(yes, "create a pairing code")?;
    let body = admin_post(&serde_json::json!({ "action": "pair", "confirm": true }))?;
    let pair: super::panel::PairView = serde_json::from_value(body).map_err(|error| {
        anyhow::Error::msg(format!("daemon returned an unreadable pairing: {error}"))
    })?;
    let expires = chrono::DateTime::<chrono::Utc>::from_timestamp(pair.expires_at, 0)
        .map(|at| at.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_else(|| pair.expires_at.to_string());
    println!("Pairing code: {}", pair.code);
    println!("Link: {}", pair.link);
    println!("Expires: {expires}");
    print!("{}", pair.qr);
    Ok(())
}

/// Ask `Type 'yes' to confirm` on a terminal. With `--yes` there is no
/// prompt; when stdin is not a terminal the command refuses without
/// `--yes` (scripts must pass it).
fn confirm_privileged(yes: bool, what: &str) -> Result<()> {
    confirm_privileged_on(
        yes,
        what,
        std::io::IsTerminal::is_terminal(&std::io::stdin()),
    )
}

/// The testable gate: `terminal` stands in for stdin being a terminal.
fn confirm_privileged_on(yes: bool, what: &str, terminal: bool) -> Result<()> {
    if yes {
        return Ok(());
    }
    if !terminal {
        bail!("refusing to {what} without --yes: stdin is not a terminal");
    }
    use std::io::Write as _;
    print!("Type 'yes' to confirm {what}: ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    if line.trim() == "yes" {
        Ok(())
    } else {
        bail!("cancelled")
    }
}

fn handle_devices(json_output: bool) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let devices = open_devices(&data_dir)?;
    let rows = devices.list()?;
    if json_output {
        let payload: Vec<_> = rows
            .iter()
            .map(|device| {
                json!({
                    "id": device.id,
                    "label": device.label,
                    "paired_at": device.paired_at,
                    "last_seen": device.last_seen,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("no paired devices");
        return Ok(());
    }
    for device in rows {
        println!(
            "{}  {}  paired {}  last seen {}",
            device.id,
            device.label,
            device.paired_at,
            device.last_seen.as_deref().unwrap_or("never")
        );
    }
    Ok(())
}

fn handle_revoke(device_id: &str, yes: bool) -> Result<()> {
    confirm_privileged(yes, &format!("revoke device {device_id}"))?;
    let body = admin_post(
        &serde_json::json!({ "action": "revoke", "device_id": device_id, "confirm": true }),
    )?;
    let revoked = body
        .get("revoked")
        .and_then(|revoked| revoked.as_str())
        .unwrap_or(device_id);
    println!("revoked {revoked}");
    if body.get("closed").and_then(|closed| closed.as_u64()) == Some(1) {
        println!("closed 1 live connection");
    } else {
        println!("no live connection");
    }
    Ok(())
}

fn handle_disconnect(device_id: &str) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let db = open_db(&data_dir)?;
    // The daemon reads the queued id on its next tick and closes the
    // device's live peer at once; the pairing stays, so it may reconnect.
    if !super::panel::disconnect(&db, device_id)? {
        bail!("no paired device with id {device_id}");
    }
    println!("disconnected {device_id}");
    Ok(())
}

async fn handle_invite(login: &str, days: i64) -> Result<()> {
    if days < 1 {
        bail!("invite lifetime must be at least 1 day");
    }
    let data_dir = crate::ensure_data_dir()?;
    let Some(identity) = auth::load_identity(&data_dir) else {
        bail!("not signed in: run canopy remote login first");
    };
    let login = super::trust::normalize_login(login);
    if login.is_empty() {
        bail!("invite login must not be blank");
    }
    let Some(uid) = super::guest_allow::resolve_one_login(
        &login,
        &identity.token,
        &super::guest_allow::github_api(),
    )
    .await
    else {
        bail!("could not resolve the GitHub login {login}");
    };
    let db = open_db(&data_dir)?;
    let issued = super::invite::issue(&db, &login, uid, chrono::Utc::now().timestamp(), days)?;
    // The link names the owner's room (this identity's uid) and this host;
    // a host that never paired or connected has no key, so no link yet.
    let config = CanopyConfig::load(&data_dir);
    let host_id = HostKey::load(&data_dir)?.map(|key| key.host_id());
    let link = super::invite::guest_link_for(
        &config.remote.relay_url,
        identity.id,
        host_id.as_deref(),
        &issued.code,
    );
    // The one and only cleartext sighting: printed, never logged.
    println!("Invite code for {login}: {}", issued.code);
    match &link {
        Ok(link) => println!("Guest link: {link}"),
        Err(reason) => println!("{}", reason.hint()),
    }
    println!("Expires: {}", format_unix(issued.expires_at));
    if link.is_ok() {
        println!(
            "Send {login} the link: the first device to redeem it keeps access until the invite expires or is revoked."
        );
    }
    if !config.remote.enabled {
        println!("Note: remote is off; the guest cannot connect until `canopy remote on`.");
    }
    if !db
        .list_trust()?
        .iter()
        .any(|profile| profile.login == login)
    {
        println!(
            "Note: {login} holds no trust grant, so the host refuses the guest: add one from \
             the TUI Remote tab (t)."
        );
    }
    Ok(())
}

fn handle_invites(json_output: bool) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let rows = open_db(&data_dir)?.list_invites()?;
    if json_output {
        let payload: Vec<_> = rows
            .iter()
            .map(|row| {
                json!({
                    "login": row.login,
                    "uid": row.uid,
                    "expires_at": row.expires_at,
                    "used": row.used,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("no invites");
        return Ok(());
    }
    let now = chrono::Utc::now().timestamp();
    for row in rows {
        let state = if row.used {
            "used"
        } else if row.expires_at <= now {
            "expired"
        } else {
            "live"
        };
        println!(
            "{}  expires {}  {state}",
            row.login,
            format_unix(row.expires_at)
        );
    }
    Ok(())
}

fn handle_uninvite(target: &str) -> Result<()> {
    let data_dir = crate::ensure_data_dir()?;
    let db = open_db(&data_dir)?;
    let now = chrono::Utc::now().timestamp();
    if let Some(parsed) = super::invite::parse_code_input(target) {
        let hash = super::invite::code_hash(&parsed.door);
        if db.revoke_invite(&hash)? {
            println!("revoked invite {}", parsed.door);
            return Ok(());
        }
        // A code-shaped login falls through to the login path below.
    }
    let removed = db.revoke_invites_for_login(target, now)?;
    if removed == 0 {
        bail!("no live invite for {target}");
    }
    let login = super::trust::normalize_login(target);
    if removed == 1 {
        println!("revoked 1 invite for {login}");
    } else {
        println!("revoked {removed} invites for {login}");
    }
    Ok(())
}

/// The `/admin/remote` body for `trust_add`. With neither `--write` nor
/// `--write-session` the write keys stay out, so a new guest is view-only
/// and an existing guest keeps its stored permissions.
fn trust_add_body(
    login: &str,
    all: bool,
    sessions: &[String],
    upload: bool,
    write: bool,
    write_sessions: &[String],
) -> serde_json::Value {
    let mut body = json!({
        "action": "trust_add",
        "login": login,
        "all_sessions": all,
        "sessions": sessions,
        "upload": upload,
        "confirm": true,
    });
    if write || !write_sessions.is_empty() {
        body["write"] = json!(write);
        body["write_sessions"] = json!(write_sessions);
    }
    body
}

fn handle_trust_add(
    login: &str,
    all: bool,
    sessions: &[String],
    upload: bool,
    write: bool,
    write_sessions: &[String],
    yes: bool,
) -> Result<()> {
    confirm_privileged(yes, &format!("trust {login} with sessions"))?;
    let body = admin_post(&trust_add_body(
        login,
        all,
        sessions,
        upload,
        write,
        write_sessions,
    ))?;
    let trusted = body
        .get("login")
        .and_then(|trusted| trusted.as_str())
        .unwrap_or(login);
    println!("trusted {trusted}");
    Ok(())
}

/// One Unix timestamp as `YYYY-MM-DD HH:MM:SS UTC`, or the raw number when
/// out of range.
fn format_unix(timestamp: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(timestamp, 0)
        .map(|at| at.format("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_else(|| timestamp.to_string())
}

pub(crate) fn open_db(data_dir: &std::path::Path) -> Result<Database> {
    Database::new_safe(
        &crate::domain::db_paths::live_database_path(data_dir),
        data_dir,
    )
}

fn open_devices(data_dir: &std::path::Path) -> Result<RemoteDevices> {
    Ok(RemoteDevices::new(open_db(data_dir)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct TestCli {
        #[command(subcommand)]
        action: RemoteAction,
    }

    #[test]
    fn login_parses() {
        let cli = TestCli::try_parse_from(["test", "login"]).expect("should parse");
        assert!(matches!(cli.action, RemoteAction::Login));
    }

    #[test]
    fn logout_parses() {
        let cli = TestCli::try_parse_from(["test", "logout"]).expect("should parse");
        assert!(matches!(cli.action, RemoteAction::Logout));
    }

    #[test]
    fn status_parses_with_and_without_json_flag() {
        let cli = TestCli::try_parse_from(["test", "status"]).expect("should parse");
        assert!(matches!(cli.action, RemoteAction::Status { json: false }));

        let cli = TestCli::try_parse_from(["test", "status", "--json"]).expect("should parse");
        assert!(matches!(cli.action, RemoteAction::Status { json: true }));
    }

    #[test]
    fn on_off_pair_parse() {
        assert!(matches!(
            TestCli::try_parse_from(["test", "on"]).expect("on").action,
            RemoteAction::On { yes: false }
        ));
        assert!(matches!(
            TestCli::try_parse_from(["test", "on", "--yes"])
                .expect("on yes")
                .action,
            RemoteAction::On { yes: true }
        ));
        assert!(matches!(
            TestCli::try_parse_from(["test", "off"])
                .expect("off")
                .action,
            RemoteAction::Off
        ));
        assert!(matches!(
            TestCli::try_parse_from(["test", "pair"])
                .expect("pair")
                .action,
            RemoteAction::Pair { yes: false }
        ));
        assert!(matches!(
            TestCli::try_parse_from(["test", "pair", "--yes"])
                .expect("pair yes")
                .action,
            RemoteAction::Pair { yes: true }
        ));
    }

    #[test]
    fn devices_and_revoke_parse() {
        let cli = TestCli::try_parse_from(["test", "devices", "--json"]).expect("devices");
        assert!(matches!(cli.action, RemoteAction::Devices { json: true }));
        let cli = TestCli::try_parse_from(["test", "revoke", "bfcba2b742a807bb"]).expect("revoke");
        match cli.action {
            RemoteAction::Revoke { device_id, yes } => {
                assert_eq!(device_id, "bfcba2b742a807bb");
                assert!(!yes);
            }
            _ => panic!("expected revoke"),
        }
        let cli = TestCli::try_parse_from(["test", "revoke", "bfcba2b742a807bb", "--yes"])
            .expect("revoke yes");
        assert!(matches!(cli.action, RemoteAction::Revoke { yes: true, .. }));
        let cli = TestCli::try_parse_from(["test", "disconnect", "bfcba2b742a807bb"])
            .expect("disconnect");
        match cli.action {
            RemoteAction::Disconnect { device_id } => assert_eq!(device_id, "bfcba2b742a807bb"),
            _ => panic!("expected disconnect"),
        }
    }

    #[test]
    fn trust_add_parses_write_flags_and_omits_them_by_default() {
        let cli = TestCli::try_parse_from(["test", "trust-add", "octocat"]).expect("trust-add");
        match cli.action {
            RemoteAction::TrustAdd {
                login,
                all,
                sessions,
                upload,
                write,
                write_sessions,
                yes,
            } => {
                assert_eq!(login, "octocat");
                assert!(!all && sessions.is_empty() && !upload);
                assert!(!write && write_sessions.is_empty() && !yes);
            }
            _ => panic!("expected trust-add"),
        }
        let cli = TestCli::try_parse_from([
            "test",
            "trust-add",
            "octocat",
            "--all",
            "--session",
            "alpha",
            "--upload",
            "--write",
            "--write-session",
            "alpha",
            "--write-session",
            "beta",
            "--yes",
        ])
        .expect("trust-add with flags");
        match cli.action {
            RemoteAction::TrustAdd {
                write,
                write_sessions,
                yes,
                ..
            } => {
                assert!(write && yes);
                assert_eq!(write_sessions, vec!["alpha", "beta"]);
            }
            _ => panic!("expected trust-add"),
        }

        let plain = trust_add_body("octocat", false, &[], false, false, &[]);
        assert!(plain.get("write").is_none(), "{plain}");
        assert!(plain.get("write_sessions").is_none(), "{plain}");
        let beta = vec!["beta".to_string()];
        let granted = trust_add_body("octocat", false, &beta, false, false, &beta);
        assert_eq!(granted["write"], json!(false));
        assert_eq!(granted["write_sessions"], json!(["beta"]));
    }

    #[test]
    fn status_stun_line_shows_the_url_or_none() {
        assert_eq!(
            stun_status_line(Some("stun:custom.example:3478")),
            "stun_fallback: stun:custom.example:3478"
        );
        assert_eq!(stun_status_line(None), "stun_fallback: none");
    }

    #[test]
    fn relay_falls_back_when_the_daemon_is_down() {
        // Nothing listens here, so the connection is refused at once: the
        // status keeps its local fallback instead of the live phase.
        let port = crate::remote::admin_client::test_support::unused_port();
        let port: u16 = port.parse().expect("port");
        assert_eq!(daemon_relay(port), None);
    }

    #[test]
    fn privileged_gate_refuses_without_yes_off_a_terminal() {
        assert!(confirm_privileged_on(false, "switch remote on", false)
            .expect_err("non-terminal stdin refuses without --yes")
            .to_string()
            .contains("--yes"));
        assert!(confirm_privileged_on(true, "switch remote on", false).is_ok());
    }

    #[test]
    fn tunnel_bodies_carry_the_daemon_action_and_confirm() {
        assert_eq!(
            tunnel_list_body(),
            serde_json::json!({ "action": "tunnel_list" })
        );
        assert_eq!(
            tunnel_forward_body(18081),
            serde_json::json!({ "action": "tunnel_forward", "port": 18081, "confirm": true })
        );
        assert_eq!(
            tunnel_close_body(18081),
            serde_json::json!({ "action": "tunnel_close", "port": 18081, "confirm": true })
        );
    }

    #[test]
    fn tunnel_list_parses_the_daemon_answer_sorted() {
        let body = serde_json::json!({ "forwards": [18082, 18081] });
        assert_eq!(parse_tunnel_list(&body), vec![18081, 18082]);
        assert!(parse_tunnel_list(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn tunnel_forward_posts_its_body_to_the_daemon() {
        let fake = crate::remote::admin_client::test_support::spawn_fake_admin(
            200,
            r#"{"forwarded":18081}"#,
        );
        let body = tunnel_forward_body(18081);
        let answered = crate::remote::admin_client::admin_remote_post(&fake.port, &body)
            .expect("the fake daemon answers 200");
        assert_eq!(answered, serde_json::json!({ "forwarded": 18081 }));
        let requests = fake.recorded();
        assert_eq!(requests.len(), 1, "{requests:?}");
        let sent: serde_json::Value =
            serde_json::from_str(&requests[0].body).expect("the body is JSON");
        assert_eq!(sent, body);
    }

    #[test]
    fn invite_invites_and_uninvite_parse() {
        let cli = TestCli::try_parse_from(["test", "invite", "octocat"]).expect("invite");
        match cli.action {
            RemoteAction::Invite { login, days } => {
                assert_eq!(login, "octocat");
                assert_eq!(days, 7);
            }
            _ => panic!("expected invite"),
        }
        let cli = TestCli::try_parse_from(["test", "invite", "octocat", "--days", "1"])
            .expect("invite with days");
        assert!(matches!(cli.action, RemoteAction::Invite { days: 1, .. }));
        let cli = TestCli::try_parse_from(["test", "invites", "--json"]).expect("invites");
        assert!(matches!(cli.action, RemoteAction::Invites { json: true }));
        let cli = TestCli::try_parse_from(["test", "uninvite", "octocat"]).expect("uninvite");
        match cli.action {
            RemoteAction::Uninvite { target } => assert_eq!(target, "octocat"),
            _ => panic!("expected uninvite"),
        }
    }
}
