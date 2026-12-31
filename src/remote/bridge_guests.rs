//! The host owner's guest management on the remote bridge: `guests` lists
//! the trusted logins (plus invited logins that accepted nothing yet),
//! `guest_permission` and `guest_sessions` change the stored grants,
//! `guest_expiry` changes only a grant's time limit, and `guest_remove`
//! forgets a grant or a pending invitation and closes its live connections.
//! Each frame is owner-only; a guest or any other non-owner peer gets
//! `owner_denied` before anything is read or changed. A connected guest
//! follows a change through the reaper's recheck, which the panel functions
//! queue.
//!
//! A grant with write permission in any session always carries an expiry no
//! more than seven days out; a view-only grant may have none. Any set or
//! change that would leave a writable grant with no expiry — or one past
//! the seven-day window — answers `invalid_expiry` and changes nothing.

use std::collections::{HashMap, HashSet};

use super::RemoteBridge;
use crate::db::remote_trust::TrustedProfile;
use crate::db::Database;
use crate::remote::connection::DevicePeers;
use crate::remote::panel::{self, WriteSpec};
use crate::remote::trust::{normalize_login, MAX_WRITE_EXPIRY_SECS};
use crate::sessions::protocol::{
    error_frame, guest_expiry_ok_frame, guest_permission_ok_frame, guest_remove_ok_frame,
    guest_sessions_ok_frame, guests_list_frame, ClientFrame, GuestEntry, GuestGrantEntry,
    ERR_INTERNAL, ERR_INVALID_EXPIRY, ERR_NOT_FOUND,
};
use crate::sessions::ws::OutTx;

/// The refusal for a login or session outside the stored grants.
const NO_GRANT: &str = "no such grant";

impl RemoteBridge {
    /// Hand the bridge the host's live device peers, so `guests` can say
    /// which logins are connected.
    pub fn set_peers(&mut self, peers: DevicePeers) {
        self.peers = Some(peers);
    }

    /// Hand the bridge the host's live connection registry, so
    /// `guest_remove` closes the peer's connection as well as its bridge.
    pub fn set_connections(&mut self, connections: crate::remote::relay::ConnectionRegistry) {
        self.connections = Some(connections);
    }

    /// Answer one guest-management frame. Routed from `handle_text`, which
    /// passes only the five guest variants.
    pub(super) fn handle_guest_frame(&self, frame: ClientFrame, out: &OutTx) {
        match frame {
            ClientFrame::Guests { req } => {
                if self.owner_allowed(out, &req, "guests") {
                    self.answer_guests(&req, out);
                }
            }
            ClientFrame::GuestPermission {
                req,
                login,
                session,
                write,
                expires_at,
            } => {
                if self.owner_allowed(out, &req, "guest_permission") {
                    self.answer_guest_permission(&req, &login, &session, write, &expires_at, out);
                }
            }
            ClientFrame::GuestSessions {
                req,
                login,
                all,
                sessions,
                expires_at,
            } => {
                if self.owner_allowed(out, &req, "guest_sessions") {
                    self.answer_guest_sessions(&req, &login, all, &sessions, &expires_at, out);
                }
            }
            ClientFrame::GuestExpiry {
                req,
                login,
                expires_at,
            } => {
                if self.owner_allowed(out, &req, "guest_expiry") {
                    self.answer_guest_expiry(&req, &login, &expires_at, out);
                }
            }
            ClientFrame::GuestRemove { req, login } => {
                if self.owner_allowed(out, &req, "guest_remove") {
                    self.answer_guest_remove(&req, &login, out);
                }
            }
            _ => unreachable!("only the guest-management frames reach handle_guest_frame"),
        }
    }

    /// `guests_list`: every trusted login with its grant, time limit and
    /// whether it entered, plus every invited login that accepted nothing
    /// yet — by login.
    fn answer_guests(&self, req: &str, out: &OutTx) {
        let now = chrono::Utc::now().timestamp();
        let db = self.state.hub.db();
        let profiles = match db.list_trust() {
            Ok(profiles) => profiles,
            Err(error) => return send_error(out, req, ERR_INTERNAL, &error.to_string()),
        };
        let live = self.live_guest_logins();
        let mut seen: HashSet<String> = HashSet::new();
        let mut guests: Vec<GuestEntry> = profiles
            .iter()
            .map(|profile| {
                seen.insert(profile.login.clone());
                guest_entry(db, profile, live.contains(&profile.login), now)
            })
            .collect();
        let mut pending: HashMap<String, i64> = HashMap::new();
        match db.list_invites() {
            Ok(invites) => {
                for invite in invites {
                    if invite.used || invite.expires_at <= now || seen.contains(&invite.login) {
                        continue;
                    }
                    pending
                        .entry(invite.login.clone())
                        .and_modify(|at| *at = (*at).max(invite.expires_at))
                        .or_insert(invite.expires_at);
                }
            }
            Err(error) => return send_error(out, req, ERR_INTERNAL, &error.to_string()),
        }
        for (login, at) in pending {
            guests.push(GuestEntry {
                login,
                connected: false,
                all_sessions: false,
                write_all: false,
                upload: false,
                sessions: Vec::new(),
                expires_at: rfc3339(at),
                entered: false,
            });
        }
        guests.sort_by(|left, right| left.login.cmp(&right.login));
        let _ = out.send(guests_list_frame(req, &guests));
    }

    /// `guest_permission`: set one named session's write permission, or the
    /// all-sessions grant's when `session` is empty. An unknown login or a
    /// session outside the grant answers `not_found`; a change that would
    /// leave a writable grant without a near expiry answers
    /// `invalid_expiry` and changes nothing.
    fn answer_guest_permission(
        &self,
        req: &str,
        login: &str,
        session: &str,
        write: bool,
        expires_at: &Option<Option<String>>,
        out: &OutTx,
    ) {
        let now = chrono::Utc::now().timestamp();
        let db = self.state.hub.db();
        let profile = match db.get_trust(login) {
            Ok(Some(profile)) => profile,
            Ok(None) => return send_error(out, req, ERR_NOT_FOUND, NO_GRANT),
            Err(error) => return send_error(out, req, ERR_INTERNAL, &error.to_string()),
        };
        let target = (!session.is_empty()).then_some(session);
        let name_ok = match target {
            None => true,
            Some(name) => profile
                .session_permissions
                .iter()
                .any(|(stored, _)| stored == name.trim()),
        };
        if !name_ok {
            return send_error(out, req, ERR_NOT_FOUND, NO_GRANT);
        }
        let named: Vec<(String, bool)> = profile
            .session_permissions
            .iter()
            .map(|(name, stored)| {
                let next = match target {
                    None => *stored,
                    Some(session) if session.trim() == name => write,
                    Some(_) => *stored,
                };
                (name.clone(), next)
            })
            .collect();
        let will_write_all = target.map_or(write, |_| profile.write_all);
        if !check_grant_expiry(
            will_write_all,
            &named,
            profile.expires_at,
            expires_at,
            now,
            out,
            req,
        ) {
            return;
        }
        let expiry = effective_expiry(profile.expires_at, expires_at).expect("checked valid above");
        if panel::trust_set_permission(db, &profile.login, target, write).is_err() {
            return send_error(out, req, ERR_INTERNAL, "could not store the permission");
        }
        if expires_at.is_some() && db.set_expires_at(&profile.login, expiry).is_err() {
            return send_error(out, req, ERR_INTERNAL, "could not store the expiry");
        }
        let login = normalize_login(login);
        let answered = target.map_or("", |name| name.trim());
        let _ = out.send(guest_permission_ok_frame(req, &login, answered, write));
    }

    /// `guest_sessions`: replace a guest's grant. Never creates a trust row:
    /// an unknown login answers `not_found`; a grant that would end up
    /// writable without a near expiry answers `invalid_expiry` and changes
    /// nothing.
    fn answer_guest_sessions(
        &self,
        req: &str,
        login: &str,
        all: bool,
        entries: &[GuestGrantEntry],
        expires_at: &Option<Option<String>>,
        out: &OutTx,
    ) {
        let now = chrono::Utc::now().timestamp();
        let db = self.state.hub.db();
        let profile = match db.get_trust(login) {
            Ok(Some(profile)) => profile,
            Ok(None) => return send_error(out, req, ERR_NOT_FOUND, NO_GRANT),
            Err(error) => return send_error(out, req, ERR_INTERNAL, &error.to_string()),
        };
        let (names, writes) = grant_request(all, entries, profile.write_all);
        let will_write_all = all && profile.write_all;
        let named: Vec<(String, bool)> = if all {
            Vec::new()
        } else {
            writes
                .sessions
                .iter()
                .map(|name| (name.clone(), true))
                .chain(
                    names
                        .iter()
                        .filter(|name| !writes.sessions.iter().any(|w| w == *name))
                        .map(|name| (name.clone(), false)),
                )
                .collect()
        };
        if !check_grant_expiry(
            will_write_all,
            &named,
            profile.expires_at,
            expires_at,
            now,
            out,
            req,
        ) {
            return;
        }
        let expiry = effective_expiry(profile.expires_at, expires_at).expect("checked valid above");
        if panel::trust_add(
            db,
            &profile.login,
            all,
            &names,
            profile.upload,
            Some(&writes),
        )
        .is_err()
        {
            return send_error(out, req, ERR_INTERNAL, "could not store the grant");
        }
        if expires_at.is_some() && db.set_expires_at(&profile.login, expiry).is_err() {
            return send_error(out, req, ERR_INTERNAL, "could not store the expiry");
        }
        let _ = out.send(guest_sessions_ok_frame(req, &profile.login));
    }

    /// `guest_expiry`: set a guest's time limit without touching its grant.
    /// An unknown login answers `not_found`; clearing the expiry of a
    /// writable grant (or setting a past or too-far one) answers
    /// `invalid_expiry` and changes nothing.
    fn answer_guest_expiry(
        &self,
        req: &str,
        login: &str,
        expires_at: &Option<Option<String>>,
        out: &OutTx,
    ) {
        let now = chrono::Utc::now().timestamp();
        let db = self.state.hub.db();
        let profile = match db.get_trust(login) {
            Ok(Some(profile)) => profile,
            Ok(None) => return send_error(out, req, ERR_NOT_FOUND, NO_GRANT),
            Err(error) => return send_error(out, req, ERR_INTERNAL, &error.to_string()),
        };
        // `guest_expiry` without `expires_at` lifts the limit: absent reads
        // as a clear (`Some(None)`), unlike the permission frames where an
        // absent `expires_at` keeps the stored one.
        let clear_when_absent: Option<Option<String>> = expires_at.clone().or(Some(None));
        if !check_grant_expiry(
            profile.write_all,
            &profile.session_permissions,
            profile.expires_at,
            &clear_when_absent,
            now,
            out,
            req,
        ) {
            return;
        }
        let expiry =
            effective_expiry(profile.expires_at, &clear_when_absent).expect("checked valid above");
        match panel::trust_set_expiry(db, &profile.login, expiry) {
            Ok(_) => {
                let _ = out.send(guest_expiry_ok_frame(req, &profile.login));
            }
            Err(error) => send_error(out, req, ERR_INTERNAL, &error.to_string()),
        }
    }

    /// `guest_remove`: forget a login's grant (or its pending invitation)
    /// and close every live connection of that login before answering. An
    /// unknown login answers `not_found`.
    fn answer_guest_remove(&self, req: &str, login: &str, out: &OutTx) {
        let now = chrono::Utc::now().timestamp();
        let db = self.state.hub.db();
        let removed = match panel::trust_remove_grant_or_invite(db, login, now) {
            Ok(removed) => removed,
            Err(error) => return send_error(out, req, ERR_INTERNAL, &error.to_string()),
        };
        if !removed {
            return send_error(out, req, ERR_NOT_FOUND, NO_GRANT);
        }
        let login = normalize_login(login);
        if let Some(peers) = &self.peers {
            let keys: Vec<String> = peers
                .guest_snapshot()
                .into_iter()
                .filter(|(_, meta)| meta.login == login)
                .map(|(key, _)| key)
                .collect();
            peers.close_guests_of(&login);
            if let Some(connections) = &self.connections {
                for key in &keys {
                    connections.close(key);
                }
            }
        }
        let _ = out.send(guest_remove_ok_frame(req, &login));
    }

    /// Logins with a live guest peer on this host. A bridge without a peer
    /// registry (a test or a local-only hub) has none.
    fn live_guest_logins(&self) -> HashSet<String> {
        self.peers
            .as_ref()
            .map(|peers| {
                peers
                    .guest_snapshot()
                    .into_iter()
                    .map(|(_, meta)| meta.login)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Whether the grant described by `will_write_all` plus `named` may carry
/// `expires_at` (the stored time limit overridden by the frame's): a
/// writable grant needs a future expiry within seven days, a view-only
/// grant accepts any future expiry within seven days or none. Answers
/// `invalid_expiry` and returns false otherwise — the caller changes
/// nothing.
fn check_grant_expiry(
    will_write_all: bool,
    named: &[(String, bool)],
    stored: Option<i64>,
    param: &Option<Option<String>>,
    now: i64,
    out: &OutTx,
    req: &str,
) -> bool {
    let Ok(expiry) = effective_expiry(stored, param) else {
        send_error(out, req, ERR_INVALID_EXPIRY, "expires_at must be RFC 3339");
        return false;
    };
    let will_write = will_write_all || named.iter().any(|(_, write)| *write);
    let valid = match expiry {
        None => !will_write,
        Some(at) => at > now && at <= now + MAX_WRITE_EXPIRY_SECS,
    };
    if !valid {
        send_error(
            out,
            req,
            ERR_INVALID_EXPIRY,
            "a writable grant needs an expiry within seven days",
        );
        return false;
    }
    true
}

/// The time limit a set-or-change leaves behind: the frame's `expires_at`
/// when present (an RFC 3339 timestamp, or `None` for a clear), else the
/// stored one. `Err` when the timestamp does not parse.
fn effective_expiry(
    stored: Option<i64>,
    param: &Option<Option<String>>,
) -> Result<Option<i64>, ()> {
    match param {
        None => Ok(stored),
        Some(None) => Ok(None),
        Some(Some(raw)) => parse_expiry(raw).map(Some).ok_or(()),
    }
}

/// One RFC 3339 timestamp as Unix seconds, or `None` when it does not
/// parse.
fn parse_expiry(raw: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(raw.trim())
        .map(|fixed| fixed.timestamp())
        .ok()
}

/// One Unix timestamp as RFC 3339, or `None` when it is not a timestamp.
fn rfc3339(at: i64) -> Option<String> {
    chrono::DateTime::from_timestamp(at, 0).map(|utc| utc.to_rfc3339())
}

/// The `guests_list` entry of one stored profile.
fn guest_entry(db: &Database, profile: &TrustedProfile, connected: bool, now: i64) -> GuestEntry {
    GuestEntry {
        login: profile.login.clone(),
        connected,
        all_sessions: profile.all_sessions,
        write_all: profile.write_all,
        upload: profile.upload,
        sessions: profile
            .session_permissions
            .iter()
            .map(|(name, write)| GuestGrantEntry {
                name: name.clone(),
                write: *write,
            })
            .collect(),
        expires_at: profile.expires_at.and_then(rfc3339),
        entered: has_entered(db, &profile.login, profile.guest_pubkey.is_some(), now),
    }
}

/// Whether a trusted login entered: it registered a key at redemption, it
/// holds a live bound invite, or it was never invited (a directly trusted
/// login holds no pending invite). An unreadable store reads as not
/// entered — fail closed.
fn has_entered(db: &Database, login: &str, has_key: bool, now: i64) -> bool {
    if has_key {
        return true;
    }
    if db.has_bound_invite(login, now).unwrap_or(false) {
        return true;
    }
    !has_live_unbound_invite(db, login, now)
}

/// Whether `login` holds a live invite that bound no key yet: an invitation
/// nobody accepted. An unreadable store reads as pending — fail closed.
fn has_live_unbound_invite(db: &Database, login: &str, now: i64) -> bool {
    db.live_invites_for_login(login, now)
        .map(|invites| invites.iter().any(|invite| !invite.bound))
        .unwrap_or(true)
}

/// The names and write spec a `guest_sessions` stores. `all` keeps the
/// guest's all-sessions write permission and names no sessions; otherwise
/// each named entry is granted, writable only where the frame asks.
fn grant_request(
    all: bool,
    entries: &[GuestGrantEntry],
    write_all: bool,
) -> (Vec<String>, WriteSpec) {
    if all {
        return (
            Vec::new(),
            WriteSpec {
                all: write_all,
                sessions: Vec::new(),
            },
        );
    }
    let names = entries.iter().map(|entry| entry.name.clone()).collect();
    let sessions = entries
        .iter()
        .filter(|entry| entry.write)
        .map(|entry| entry.name.clone())
        .collect();
    (
        names,
        WriteSpec {
            all: false,
            sessions,
        },
    )
}

/// Answer `req` with an `error` frame.
fn send_error(out: &OutTx, req: &str, code: &str, message: &str) {
    let _ = out.send(error_frame(Some(req), code, message));
}

#[cfg(test)]
#[path = "bridge_guests_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "bridge_guests_expiry_tests.rs"]
mod expiry_tests;
