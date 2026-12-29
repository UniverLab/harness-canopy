//! The host owner's guest management on the remote bridge: `guests` lists
//! the trusted logins, `guest_permission` sets one session's write
//! permission (or the all-sessions grant's) and `guest_sessions` replaces a
//! guest's grant. Each frame is owner-only; a guest or any other non-owner
//! peer gets `owner_denied` before anything is read or changed. A connected
//! guest follows a change through the reaper's recheck, which the panel
//! functions queue.

use std::collections::HashSet;

use super::RemoteBridge;
use crate::db::remote_trust::TrustedProfile;
use crate::remote::connection::DevicePeers;
use crate::remote::panel::{self, WriteSpec};
use crate::remote::trust::normalize_login;
use crate::sessions::protocol::{
    error_frame, guest_permission_ok_frame, guest_sessions_ok_frame, guests_list_frame,
    ClientFrame, GuestEntry, GuestGrantEntry, ERR_INTERNAL, ERR_NOT_FOUND,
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

    /// Answer one guest-management frame. Routed from `handle_text`, which
    /// passes only the three guest variants.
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
            } => {
                if self.owner_allowed(out, &req, "guest_permission") {
                    self.answer_guest_permission(&req, &login, &session, write, out);
                }
            }
            ClientFrame::GuestSessions {
                req,
                login,
                all,
                sessions,
            } => {
                if self.owner_allowed(out, &req, "guest_sessions") {
                    self.answer_guest_sessions(&req, &login, all, &sessions, out);
                }
            }
            _ => unreachable!("only the guest-management frames reach handle_guest_frame"),
        }
    }

    /// `guests_list`: every trusted login, by login, with whether a live
    /// guest peer of it exists.
    fn answer_guests(&self, req: &str, out: &OutTx) {
        let profiles = match self.state.hub.db().list_trust() {
            Ok(profiles) => profiles,
            Err(error) => return send_error(out, req, ERR_INTERNAL, &error.to_string()),
        };
        let live = self.live_guest_logins();
        let guests: Vec<GuestEntry> = profiles
            .iter()
            .map(|profile| guest_entry(profile, live.contains(&profile.login)))
            .collect();
        let _ = out.send(guests_list_frame(req, &guests));
    }

    /// `guest_permission`: set one named session's write permission, or the
    /// all-sessions grant's when `session` is empty. An unknown login or a
    /// session outside the grant answers `not_found`.
    fn answer_guest_permission(
        &self,
        req: &str,
        login: &str,
        session: &str,
        write: bool,
        out: &OutTx,
    ) {
        let db = self.state.hub.db();
        let target = (!session.is_empty()).then_some(session);
        let granted = match db.get_trust(login) {
            Ok(Some(profile)) => match target {
                None => true,
                Some(name) => profile
                    .session_permissions
                    .iter()
                    .any(|(stored, _)| stored == name.trim()),
            },
            Ok(None) => false,
            Err(error) => return send_error(out, req, ERR_INTERNAL, &error.to_string()),
        };
        if !granted {
            return send_error(out, req, ERR_NOT_FOUND, NO_GRANT);
        }
        match panel::trust_set_permission(db, login, target, write) {
            Ok(_) => {
                let login = normalize_login(login);
                let answered = target.map_or("", |name| name.trim());
                let _ = out.send(guest_permission_ok_frame(req, &login, answered, write));
            }
            Err(error) => send_error(out, req, ERR_INTERNAL, &error.to_string()),
        }
    }

    /// `guest_sessions`: replace a guest's grant. Never creates a trust row:
    /// an unknown login answers `not_found`.
    fn answer_guest_sessions(
        &self,
        req: &str,
        login: &str,
        all: bool,
        entries: &[GuestGrantEntry],
        out: &OutTx,
    ) {
        let db = self.state.hub.db();
        let profile = match db.get_trust(login) {
            Ok(Some(profile)) => profile,
            Ok(None) => return send_error(out, req, ERR_NOT_FOUND, NO_GRANT),
            Err(error) => return send_error(out, req, ERR_INTERNAL, &error.to_string()),
        };
        let (names, writes) = grant_request(all, entries, profile.write_all);
        match panel::trust_add(
            db,
            &profile.login,
            all,
            &names,
            profile.upload,
            Some(&writes),
        ) {
            Ok(_) => {
                let _ = out.send(guest_sessions_ok_frame(req, &profile.login));
            }
            Err(error) => send_error(out, req, ERR_INTERNAL, &error.to_string()),
        }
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

/// The `guests_list` entry of one stored profile.
fn guest_entry(profile: &TrustedProfile, connected: bool) -> GuestEntry {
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
    }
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
