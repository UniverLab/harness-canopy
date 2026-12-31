//! What a remote party may see: the owner's everything or a guest's grant.
//!
//! The party's GitHub login arrives with every offer — injected by the relay
//! on the guest path, a client hint checked against the pair-time binding on
//! the device path. This module resolves the login to a [`Grant`] against
//! the trust store — the hub holds no GitHub verifier, so the login plus the
//! local trust rows are the whole check.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::invite::PublishedInvite;
use crate::db::Database;
use crate::sessions::protocol::{error_frame, ERR_FORBIDDEN, ERR_NOT_FOUND};
use crate::sessions::shelf::ShelfStore;
use crate::sessions::ws::{no_such_session, OutTx};
use crate::sessions::SessionHub;

/// The sessions one remote party may interact with, and whether it may
/// write into them. Every grant is view-or-write per session: `write`
/// `false` lets the party list, attach and download but not type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Grant {
    /// Every session, present and future (the owner, or a full grant).
    /// `write` is the permission shared by all of them.
    All { write: bool },
    /// Only the sessions with these names, each mapped to its write
    /// permission.
    Sessions(HashMap<String, bool>),
}

impl Grant {
    /// Whether a session with this name is inside the grant.
    pub fn allows(&self, session_name: &str) -> bool {
        match self {
            Grant::All { .. } => true,
            Grant::Sessions(names) => names.contains_key(session_name),
        }
    }

    /// Whether this grant may write into the session with this name: the
    /// shared permission for [`Grant::All`], the session's own permission
    /// for [`Grant::Sessions`], and never for a session outside the grant.
    pub fn can_write(&self, session_name: &str) -> bool {
        match self {
            Grant::All { write } => *write,
            Grant::Sessions(names) => names.get(session_name).copied().unwrap_or(false),
        }
    }
}

/// Canonical login form: trimmed and lowercased.
pub fn normalize_login(login: &str) -> String {
    login.trim().to_lowercase()
}

/// The longest a writable grant's expiry may lie ahead of the moment it is
/// set: seven days. The owner pairs a time limit with every write grant, so
/// a forgotten grant stops opening the door on its own.
pub const MAX_WRITE_EXPIRY_SECS: i64 = 7 * 86400;

/// Whether a grant expiry has passed: `Some` at or before `now` is spent.
/// `None` (no limit) never expires.
pub fn is_expired(expires_at: Option<i64>, now: i64) -> bool {
    expires_at.is_some_and(|at| at <= now)
}

/// Resolve a party's grant at the current time. Test shorthand: production
/// paths carry their own clock through [`resolve_grant_at`].
#[cfg(test)]
pub fn resolve_grant(db: &Database, owner_login: &str, guest_login: &str) -> Option<Grant> {
    resolve_grant_at(db, owner_login, guest_login, chrono::Utc::now().timestamp())
}

/// [`resolve_grant`] at an explicit `now`, so the offer path and the reaper
/// share one expiry check against their own clock.
pub fn resolve_grant_at(
    db: &Database,
    owner_login: &str,
    guest_login: &str,
    now: i64,
) -> Option<Grant> {
    let guest = normalize_login(guest_login);
    if guest.is_empty() {
        return None;
    }
    if guest == normalize_login(owner_login) {
        return Some(Grant::All { write: true });
    }
    let profile = db.get_trust(&guest).ok()??;
    if is_expired(profile.expires_at, now) {
        return None;
    }
    if profile.all_sessions {
        return Some(Grant::All {
            write: profile.write_all,
        });
    }
    Some(Grant::Sessions(
        profile.session_permissions.into_iter().collect(),
    ))
}

/// Whether `login` is the host owner's login (trimmed, case-insensitive).
/// Blank logins never are.
pub fn is_owner_login(owner_login: &str, login: &str) -> bool {
    let login = normalize_login(login);
    !login.is_empty() && login == normalize_login(owner_login)
}

/// Resolve a party's upload permission at the current time. Test
/// shorthand: production paths carry their own clock through
/// [`resolve_upload_at`].
#[cfg(test)]
pub fn resolve_upload(db: &Database, owner_login: &str, guest_login: &str) -> bool {
    resolve_upload_at(db, owner_login, guest_login, chrono::Utc::now().timestamp())
}

/// [`resolve_upload`] at an explicit `now`: an expired grant uploads
/// nothing, the same fail-closed rule as the grant itself.
pub fn resolve_upload_at(db: &Database, owner_login: &str, guest_login: &str, now: i64) -> bool {
    let guest = normalize_login(guest_login);
    if guest.is_empty() {
        return false;
    }
    if guest == normalize_login(owner_login) {
        return true;
    }
    db.get_trust(&guest)
        .ok()
        .flatten()
        .is_some_and(|profile| !is_expired(profile.expires_at, now) && profile.upload)
}

/// Build the room's `guest_allow` body for these uids and live invites:
/// sorted, deduped, and byte-exact — the worker matches the shape verbatim,
/// an empty uid list is a present deny-all (explicit beats absent), and the
/// `invites` array is always present (`[]` when none is live).
pub fn guest_allow_body(uids: &[u64], invites: &[PublishedInvite]) -> Value {
    let mut sorted: Vec<u64> = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut live: Vec<&PublishedInvite> = invites.iter().collect();
    live.sort_by(|left, right| left.code_hash.cmp(&right.code_hash));
    live.dedup_by(|left, right| left.code_hash == right.code_hash);
    let invites: Vec<Value> = live
        .into_iter()
        .map(|invite| {
            json!({
                "code_hash": invite.code_hash,
                "uid": invite.uid,
                "expires": invite.expires,
            })
        })
        .collect();
    json!({"t": "guest_allow", "uids": sorted, "invites": invites})
}

/// Fingerprint the trust allowlist for change detection: the trusted logins
/// in store order, joined with `,`; `"error"` when the store is unreadable,
/// so a failure still publishes (deny-all) exactly once. While any invite
/// row exists, `|<hash>:<bound>,…` (store order) follows, so issuing,
/// binding or revoking an invite republishes the room's allowlist.
pub fn allowlist_fingerprint(db: &Database) -> String {
    let trust = match db.list_trust() {
        Ok(profiles) => profiles
            .iter()
            .map(|profile| profile.login.as_str())
            .collect::<Vec<_>>()
            .join(","),
        Err(_) => "error".to_string(),
    };
    match db.list_invites() {
        Ok(rows) if rows.is_empty() => trust,
        Ok(rows) => format!(
            "{trust}|{}",
            rows.iter()
                .map(|row| format!("{}:{}", row.code_hash, i64::from(row.bound)))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Err(_) => format!("{trust}|error"),
    }
}

/// One peer's enforcement view: its [`Grant`] plus the granted session ids
/// it has seen (listed or announced), so a later `session_removed`/`exited`
/// for one still forwards while an ungranted session's never does.
#[derive(Debug, Clone)]
pub struct GrantScope {
    grant: Grant,
    visible: HashSet<String>,
    can_upload: bool,
    owner: bool,
}

impl GrantScope {
    /// Scope a peer to its resolved grant.
    pub fn new(grant: Grant) -> Self {
        Self {
            grant,
            visible: HashSet::new(),
            can_upload: false,
            owner: false,
        }
    }

    /// Scope a peer to everything (the owner, or a full grant), writing.
    pub fn all() -> Self {
        let mut scope = Self::new(Grant::All { write: true });
        scope.can_upload = true;
        scope
    }

    /// The grant this peer is scoped to.
    pub fn grant(&self) -> &Grant {
        &self.grant
    }

    /// Replace the grant of a live peer. The owner flag, the visible-session
    /// bookkeeping and the upload flag stay as they are.
    pub fn set_grant(&mut self, grant: Grant) {
        self.grant = grant;
    }

    /// The ids of the sessions this peer has listed or been announced.
    pub fn visible_ids(&self) -> Vec<String> {
        self.visible.iter().cloned().collect()
    }

    /// Forget a listed session (it left the grant); whether it was listed.
    pub fn unlist(&mut self, id: &str) -> bool {
        self.visible.remove(id)
    }

    /// Record whether this peer holds the `upload` grant.
    pub fn set_can_upload(&mut self, can_upload: bool) {
        self.can_upload = can_upload;
    }

    /// Whether this peer may upload files into its granted sessions.
    pub fn can_upload(&self) -> bool {
        self.can_upload
    }

    /// Record whether this peer is the host owner's own paired device.
    pub fn set_owner(&mut self, owner: bool) {
        self.owner = owner;
    }

    /// Whether this peer is the host owner's own paired device: the only
    /// remote party that may size a session's PTY.
    pub fn is_owner(&self) -> bool {
        self.owner
    }

    /// Whether the grant covers every session (the owner, or a full grant).
    pub fn is_all(&self) -> bool {
        matches!(self.grant, Grant::All { .. })
    }

    /// Whether a session name is inside the grant.
    pub fn allows(&self, session_name: &str) -> bool {
        self.grant.allows(session_name)
    }

    /// Whether `id` is inside the grant: everything for [`Grant::All`] (a
    /// missing id falls through to the handler's own `not_found`, exactly
    /// like before grants), else a live session with a granted name.
    pub fn allows_id(&self, hub: &SessionHub, id: &str) -> bool {
        match self.grant {
            Grant::All { .. } => true,
            Grant::Sessions(_) => hub
                .get(id)
                .is_some_and(|session| self.allows(&session.name())),
        }
    }

    /// Whether this peer may write into session `id`: always for the
    /// owner's own device, the grant's shared permission for a full grant,
    /// the session's own permission for a named grant, and never for a
    /// session outside the grant (or one that no longer exists).
    pub fn can_write(&self, hub: &SessionHub, session_id: &str) -> bool {
        if self.owner {
            return true;
        }
        match &self.grant {
            Grant::All { write } => *write,
            Grant::Sessions(_) => hub
                .get(session_id)
                .is_some_and(|session| self.grant.can_write(&session.name())),
        }
    }

    /// Pass when this peer may write into session `id`; otherwise answer
    /// `forbidden` and write nothing. Runs after [`granted`](Self::granted),
    /// so a session outside the grant still answers `not_found` first.
    pub fn writable(&self, hub: &SessionHub, req: Option<&str>, id: &str, out: &OutTx) -> bool {
        if self.can_write(hub, id) {
            return true;
        }
        let _ = out.send(error_frame(
            req,
            ERR_FORBIDDEN,
            "this session is view-only for you",
        ));
        false
    }

    /// A file hidden from a scoped peer: it belongs to a session outside
    /// the grant, or it is a host-shelf file (`None`, tied to no session)
    /// and the peer's grant is narrower than every session — the host shelf
    /// is the owner's (and full grants'), never a session guest's.
    pub fn hidden_file(&self, hub: &SessionHub, session_id: Option<&str>) -> bool {
        match session_id {
            Some(id) => !self.allows_id(hub, id),
            None => !self.is_all(),
        }
    }

    /// Pass when `id` is inside the grant, else answer `not_found` like a
    /// missing session. Runs before the terminal check, so an ungranted
    /// terminal looks exactly like a missing session.
    pub fn granted(&self, hub: &SessionHub, req: Option<&str>, id: &str, out: &OutTx) -> bool {
        if self.allows_id(hub, id) {
            return true;
        }
        let _ = out.send(error_frame(req, ERR_NOT_FOUND, &no_such_session(id)));
        false
    }

    /// Whether a shelf file hides from a scoped peer, by
    /// [`hidden_file`](Self::hidden_file)'s rule. Unknown files are not
    /// hidden here — the delete path answers `not_found` for those itself.
    pub fn hidden_shelf_file(&self, hub: &SessionHub, shelf: &ShelfStore, file_id: &str) -> bool {
        shelf
            .get(file_id)
            .is_some_and(|row| self.hidden_file(hub, row.session_id.as_deref()))
    }

    /// Remember a listed or announced session; whether it is inside the
    /// grant (and so forwards to the peer).
    pub fn note_listed(&mut self, id: &str, name: &str) -> bool {
        if !self.allows(name) {
            return false;
        }
        self.visible.insert(id.to_string());
        true
    }

    /// Whether a removal forwards: always for [`Grant::All`], else only for
    /// a session the peer saw or attached to.
    pub fn removed_forwards(&mut self, id: &str, was_attached: bool) -> bool {
        let was_visible = self.visible.remove(id);
        matches!(self.grant, Grant::All { .. }) || was_attached || was_visible
    }

    /// Whether an exit forwards: a broadcast or an attachment for
    /// [`Grant::All`], else only for a session the peer saw or attached to.
    pub fn exited_forwards(&self, id: &str, to_all: bool, attached: bool) -> bool {
        match self.grant {
            Grant::All { .. } => to_all || attached,
            Grant::Sessions(_) => attached || self.visible.contains(id),
        }
    }
}

#[cfg(test)]
#[path = "grant_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "owner_gate_tests.rs"]
mod owner_gate_tests;

#[cfg(test)]
#[path = "write_grant_tests.rs"]
mod write_grant_tests;

#[cfg(test)]
#[path = "grant_push_tests.rs"]
mod grant_push_tests;
