//! The Remote panel's data: everything `canopy remote` shows, as JSON the
//! daemon serves and the TUI renders.
//!
//! The same functions serve the CLI today and the hub's Remote tab: the
//! status view (sign-in, the relay switch, the relay phase, the live and
//! paired devices), pairing-code creation, the on/off switch and revokes.

use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use super::live::{RelayPhase, RemoteLive};
use super::trust;
use crate::db::Database;

/// One paired device as the panel lists it.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct DeviceView {
    /// First 16 hex chars of SHA-256 over the device key.
    pub id: String,
    /// Human label, or `browser`.
    pub label: String,
    /// RFC 3339 of the pairing.
    #[serde(default)]
    pub paired_at: String,
    /// RFC 3339 of the last live connection, if any.
    pub last_seen: Option<String>,
    /// Whether the device has a live peer right now.
    pub live: bool,
}

/// One trusted GitHub profile as the panel lists it.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct TrustedView {
    /// Lowercased GitHub login.
    pub login: String,
    /// Whether the profile grants every session.
    pub all_sessions: bool,
    /// Granted session names, ascending. Empty when `all_sessions`.
    pub sessions: Vec<String>,
    /// Whether the profile may upload files into its granted sessions.
    #[serde(default)]
    pub upload: bool,
    /// Whether the all-sessions grant may write (`false` is view-only).
    #[serde(default)]
    pub write_all: bool,
    /// Each granted session name with its write permission, ascending.
    #[serde(default)]
    pub session_permissions: Vec<(String, bool)>,
    /// Whether the login has a live guest peer right now.
    #[serde(default)]
    pub connected: bool,
}

/// Which write permissions a `trust_add` sets: `all` gives every granted
/// session (and the all-sessions grant) write; `sessions` gives write to
/// the named sessions only. Absent, the stored permissions stay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteSpec {
    /// Write into every granted session.
    pub all: bool,
    /// Write into these named sessions.
    pub sessions: Vec<String>,
}

/// Everything the Remote tab shows.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RemoteView {
    /// Whether a GitHub identity is stored.
    pub signed_in: bool,
    /// GitHub login when signed in, `None` otherwise.
    pub login: Option<String>,
    /// Whether `[remote] enabled` is on.
    pub enabled: bool,
    /// The configured relay URL.
    pub relay_url: String,
    /// One of `connected`, `connecting`, `token rejected: sign in again`,
    /// `relay rejected: see remote status`, `off`.
    pub relay: String,
    /// Ids of the devices with a live peer.
    pub live_devices: Vec<String>,
    /// Every paired device, oldest pairing first.
    pub devices: Vec<DeviceView>,
    /// Every trusted guest profile, ascending by login.
    #[serde(default)]
    pub trusted: Vec<TrustedView>,
}

/// A fresh pairing code with its link, expiry and QR.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairView {
    /// Formatted as `XXXXX-XXXXX`.
    pub code: String,
    /// `<relay_url>/pair#<code>`.
    pub link: String,
    /// Unix seconds when the code stops working.
    pub expires_at: i64,
    /// The link as a QR code in Unicode half blocks.
    pub qr: String,
}

/// The relay row's text for one phase.
pub fn relay_text(phase: RelayPhase) -> &'static str {
    match phase {
        RelayPhase::Connected => "connected",
        RelayPhase::Connecting => "connecting",
        RelayPhase::TokenRejected => "token rejected: sign in again",
        RelayPhase::RelayRejected => "relay rejected: see remote status",
        RelayPhase::Off => "off",
    }
}

/// Build the status view from config, the stored identity, the live relay
/// state and the device registry.
pub fn status_view(data_dir: &Path, db: &Database, live: &RemoteLive) -> Result<RemoteView> {
    let config = crate::domain::canopy_config::CanopyConfig::load(data_dir);
    let identity = super::auth::load_identity(data_dir);
    let status = super::auth::build_remote_status(&config, identity.as_ref(), Some(db));
    let live_ids = live.live_devices();
    let rows = super::devices::RemoteDevices::new(db.clone()).list()?;
    let devices = rows
        .into_iter()
        .map(|device| DeviceView {
            live: live_ids.contains(&device.id),
            id: device.id,
            label: device.label,
            paired_at: device.paired_at,
            last_seen: device.last_seen,
        })
        .collect();
    let guests = live.peers().guest_snapshot();
    let trusted = db
        .list_trust()?
        .into_iter()
        .map(|profile| TrustedView {
            connected: guests.iter().any(|(_, meta)| meta.login == profile.login),
            login: profile.login,
            all_sessions: profile.all_sessions,
            sessions: profile.sessions,
            upload: profile.upload,
            write_all: profile.write_all,
            session_permissions: profile.session_permissions,
        })
        .collect();
    Ok(RemoteView {
        signed_in: status.signed_in,
        login: status.login,
        enabled: status.enabled,
        relay_url: status.relay_url,
        relay: relay_text(live.phase()).to_string(),
        live_devices: live_ids,
        devices,
        trusted,
    })
}

/// Refuse to create a pairing code unless it could work, in the order the
/// fix runs: sign in first, then switch remote on, then wait for the relay.
/// The daemon calls this before `create_pairing` so the CLI, the TUI and
/// direct `/admin/remote` callers share one guard and write no row on
/// refusal.
pub fn ensure_pairable(data_dir: &Path, live: &RemoteLive) -> Result<()> {
    if super::auth::load_identity(data_dir).is_none() {
        anyhow::bail!("not signed in: run 'canopy remote login'");
    }
    if !crate::domain::canopy_config::CanopyConfig::load(data_dir)
        .remote
        .enabled
    {
        anyhow::bail!("remote is off: run 'canopy remote on'");
    }
    let phase = live.phase();
    if phase != RelayPhase::Connected {
        anyhow::bail!(
            "remote is on but not connected to the relay yet (state: {}); wait a few seconds and retry, or check 'canopy remote status'",
            relay_text(phase)
        );
    }
    Ok(())
}

/// Create a one-time pairing code with its link and QR, replacing any live
/// one — the same code `canopy remote pair` prints.
pub fn create_pairing(data_dir: &Path) -> Result<PairView> {
    let config = crate::domain::canopy_config::CanopyConfig::load(data_dir);
    let host = super::hostkey::HostKey::load_or_create(data_dir)?;
    let state = super::pairing::PairingState::new(data_dir);
    let created = state.create(&host.host_id(), chrono::Utc::now().timestamp())?;
    let link = super::relay::pair_link(&config.remote.relay_url, &created.code);
    let qr = super::qr::render_level(&link, qrcode::EcLevel::L)?;
    Ok(PairView {
        code: created.code,
        link,
        expires_at: created.expires_at,
        qr,
    })
}

/// Turn the relay connection on or off (`[remote] enabled`); the daemon
/// picks the change up without a restart.
pub fn set_enabled(data_dir: &Path, enabled: bool) -> Result<()> {
    crate::domain::settings::writer::write_keys(
        data_dir,
        &[("remote.enabled", Some(toml_edit::Value::from(enabled)))],
    )?;
    Ok(())
}

/// Revoke a device: delete the row and queue the id so the daemon closes
/// its live connection at once. Returns whether a row was removed.
pub fn revoke(db: &Database, device_id: &str) -> Result<bool> {
    let removed = super::devices::RemoteDevices::new(db.clone()).revoke(device_id)?;
    if removed {
        super::relay::queue_revocation(db, device_id);
    }
    Ok(removed)
}

/// Disconnect a device: queue the id so the daemon closes its live peer at
/// once, keeping the pairing so the device may reconnect. Returns whether
/// the device is paired (an unknown id queues nothing).
pub fn disconnect(db: &Database, device_id: &str) -> Result<bool> {
    if !super::devices::RemoteDevices::new(db.clone()).is_paired(device_id)? {
        return Ok(false);
    }
    super::relay::queue_disconnect(db, device_id);
    Ok(true)
}

/// Trust a GitHub profile with every session or a named set. The login's
/// live guest peers are queued for a recheck: the reaper's next pass
/// shrinks, grows or closes each one to the stored grant. `writes` sets the
/// write permissions; `None` keeps the stored ones (a new name is
/// view-only). Returns the stored profile.
pub fn trust_add(
    db: &Database,
    login: &str,
    all_sessions: bool,
    sessions: &[String],
    upload: bool,
    writes: Option<&WriteSpec>,
) -> Result<TrustedView> {
    let login = trust::normalize_login(login);
    anyhow::ensure!(!login.is_empty(), "login must not be empty");
    let previous = db.get_trust(&login)?;
    db.upsert_trust(&login, all_sessions)?;
    let names: &[String] = if all_sessions { &[] } else { sessions };
    let (write_all, named) = permissions(previous.as_ref(), names, writes);
    db.set_grants_with_write(&login, &named)?;
    db.set_write_all(&login, write_all)?;
    db.set_upload(&login, upload)?;
    super::relay::queue_trust_recheck(db, &login);
    stored_view(db, &login)
}

/// Change one write permission of a trusted profile without touching the
/// rest: `target` `None` sets the all-sessions grant's permission, `Some`
/// sets one granted session's. Errors when the login is untrusted or the
/// session is not in its grant. The login's live guest peers are queued for
/// the reaper's next pass, which applies it to them at once.
pub fn trust_set_permission(
    db: &Database,
    login: &str,
    target: Option<&str>,
    write: bool,
) -> Result<TrustedView> {
    let login = trust::normalize_login(login);
    let profile = db
        .get_trust(&login)?
        .ok_or_else(|| anyhow::anyhow!("{login} is not trusted"))?;
    match target {
        None => db.set_write_all(&login, write)?,
        Some(name) => {
            let name = name.trim();
            anyhow::ensure!(
                profile.session_permissions.iter().any(|(n, _)| n == name),
                "{login} has no grant for session '{name}'"
            );
            let next: Vec<(String, bool)> = profile
                .session_permissions
                .into_iter()
                .map(|(n, w)| if n == name { (n, write) } else { (n, w) })
                .collect();
            db.set_grants_with_write(&login, &next)?;
        }
    }
    super::relay::queue_trust_recheck(db, &login);
    stored_view(db, &login)
}

/// The stored profile as the panel shows it.
fn stored_view(db: &Database, login: &str) -> Result<TrustedView> {
    let stored = db
        .get_trust(login)?
        .ok_or_else(|| anyhow::anyhow!("trust row vanished after its own write"))?;
    Ok(TrustedView {
        login: stored.login,
        all_sessions: stored.all_sessions,
        sessions: stored.sessions,
        upload: stored.upload,
        write_all: stored.write_all,
        session_permissions: stored.session_permissions,
        connected: false,
    })
}

/// The `(write_all, named permissions)` a rewrite stores. With `writes` the
/// spec decides; without, a kept name keeps its stored permission and a new
/// name is view-only, and the all-sessions permission stays as it was.
fn permissions(
    previous: Option<&crate::db::remote_trust::TrustedProfile>,
    sessions: &[String],
    writes: Option<&WriteSpec>,
) -> (bool, Vec<(String, bool)>) {
    let names: Vec<String> = sessions
        .iter()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    match writes {
        Some(spec) => {
            let named = names
                .into_iter()
                .map(|name| {
                    let write = spec.all || spec.sessions.iter().any(|w| w.trim() == name);
                    (name, write)
                })
                .collect();
            (spec.all, named)
        }
        None => {
            let stored = |name: &str| {
                previous.and_then(|profile| {
                    profile
                        .session_permissions
                        .iter()
                        .find(|(n, _)| n == name)
                        .map(|(_, w)| *w)
                })
            };
            let named = names
                .into_iter()
                .map(|name| {
                    let write = stored(&name).unwrap_or(false);
                    (name, write)
                })
                .collect();
            (previous.is_some_and(|profile| profile.write_all), named)
        }
    }
}

/// Forget a GitHub profile and kick its live guest peers at once. Returns
/// whether a row was removed (an unknown login queues nothing).
pub fn trust_remove(db: &Database, login: &str) -> Result<bool> {
    let removed = db.remove_trust(login)?;
    if removed {
        super::relay::queue_trust_revocation(db, login);
    }
    Ok(removed)
}

/// Set one trusted login's grant expiry (Unix seconds), or clear it with
/// `None`. Errors when the login is untrusted. The login's live guest
/// peers are queued for the reaper's next pass, which closes them when the
/// new expiry already passed. The caller validates the write rule; this
/// only stores.
pub fn trust_set_expiry(
    db: &Database,
    login: &str,
    expires_at: Option<i64>,
) -> Result<TrustedView> {
    let login = trust::normalize_login(login);
    anyhow::ensure!(db.get_trust(&login)?.is_some(), "{login} is not trusted");
    db.set_expires_at(&login, expires_at)?;
    super::relay::queue_trust_recheck(db, &login);
    stored_view(db, &login)
}

/// Forget a login's grant and revoke its live invites at once, so the guest
/// cannot reconnect on an invite after the owner stops sharing. Returns
/// whether anything was removed: a trust row or at least one live invite.
/// The caller closes the live peers; this only queues the revocation.
pub fn trust_remove_grant_or_invite(db: &Database, login: &str, now: i64) -> Result<bool> {
    let login = trust::normalize_login(login);
    anyhow::ensure!(!login.is_empty(), "login must not be empty");
    let removed_trust = db.remove_trust(&login)?;
    let revoked = db.revoke_invites_for_login(&login, now)?;
    let removed = removed_trust || revoked > 0;
    if removed {
        super::relay::queue_trust_revocation(db, &login);
    }
    Ok(removed)
}

#[cfg(test)]
#[path = "panel_tests.rs"]
mod tests;
