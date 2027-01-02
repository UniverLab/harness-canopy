//! Guest invite codes: host-issued, bound on redeem, hash-only at rest.
//!
//! A guest has no paired device, so it cannot `pair_init` and owns no device
//! row. The host instead issues it an invite code in two parts joined by a
//! dot: the door part, the canonical `CNR-` plus 16 Crockford base32
//! characters (80-bit crypto-random) as before, and a binding secret of 26
//! Crockford symbols (130-bit crypto-random). Only the door part is hashed
//! (SHA256 hex) and published to the room's `guest_allow` frame, so the
//! relay sees the door but never the secret; the guest's redeeming offer
//! proves its device key with a MAC under the secret (see
//! [`super::guest_bind`]), which the relay cannot forge.
//!
//! An invite is bound, not burnt: the first accepted guest offer binds
//! every live invite for that uid to the redeeming device
//! ([`crate::db::Database::bind_invites_for_uid`]) once its answer is built.
//! The binding forgets the secret, so nothing can bind a second key, but the
//! invite stays live: it keeps opening the door for that device after a cut
//! or a reload, until it expires or the owner revokes it. A bare door part
//! from an old link cannot bind a key: without the secret no MAC verifies.

use anyhow::{bail, Result};
use rand::{rngs::SysRng, TryRng as _};
use sha2::{Digest as _, Sha256};

use super::pairing::ALPHABET;
use super::trust;
use crate::db::Database;

/// Days an invite stays live when the issuer names no other lifetime.
pub const DEFAULT_DAYS: i64 = 7;
/// Seconds in one invite day.
const DAY_SECONDS: i64 = 86_400;
/// Random bytes behind one code: 80 bits, shown as 16 five-bit symbols.
const CODE_BYTES: usize = 10;
/// Symbols in one code (without the `CNR-` prefix and dashes).
const CODE_SYMBOLS: usize = 16;
/// Symbols in one binding secret (130 random bits, five bits per symbol).
pub const SECRET_SYMBOLS: usize = 26;
/// Random bytes behind one secret: 17 bytes MSB-first, the last 6 bits
/// dropped, so 26 symbols carry exactly 130 bits.
const SECRET_BYTES: usize = 17;

/// A freshly issued invite: the code in cleartext, printed once and never
/// stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedInvite {
    /// The full form `door.secret`: the canonical `CNR-…` door, a dot,
    /// and the 26-symbol binding secret.
    pub code: String,
    /// The binding secret alone, stored in the invite row for MAC checks.
    pub secret: String,
    /// Unix seconds when the invite stops opening the door.
    pub expires_at: i64,
}

/// One live invite as the `guest_allow` publish carries it: hash only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishedInvite {
    /// SHA256 hex of the canonical code.
    pub code_hash: String,
    /// The invited login's GitHub uid.
    pub uid: u64,
    /// Unix seconds when the invite stops opening the door.
    pub expires: i64,
}

/// Issue an invite for `login` (already uid-resolved by the caller), live
/// for `days` days from `now`. Stores the door hash plus the binding
/// secret; the returned cleartext is printed once by the CLI and never
/// logged.
pub fn issue(db: &Database, login: &str, uid: u64, now: i64, days: i64) -> Result<IssuedInvite> {
    let login = trust::normalize_login(login);
    if login.is_empty() {
        bail!("invite login must not be blank");
    }
    let door = generate_code()?;
    let secret = generate_secret()?;
    let expires_at = now.saturating_add(days.saturating_mul(DAY_SECONDS));
    db.insert_invite(&code_hash(&door), &login, uid, expires_at, &secret)?;
    Ok(IssuedInvite {
        code: format!("{door}.{secret}"),
        secret,
        expires_at,
    })
}

/// Every live invite (unused and unexpired) at `now`, ascending by hash so
/// the publish is byte-stable. An unreadable store reads as no invites —
/// fail closed, like the uid allowlist. Expired secrets are NULLed on the
/// way through so they never linger past their invite.
pub fn live(db: &Database, now: i64) -> Vec<PublishedInvite> {
    let _ = db.purge_expired_invite_secrets(now);
    let rows = match db.list_invites() {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!("remote: invites: cannot list the invite store: {error:#}");
            return Vec::new();
        }
    };
    let mut out: Vec<PublishedInvite> = rows
        .into_iter()
        .filter(|row| !row.used && row.expires_at > now)
        .map(|row| PublishedInvite {
            code_hash: row.code_hash,
            uid: row.uid,
            expires: row.expires_at,
        })
        .collect();
    out.sort_by(|left, right| left.code_hash.cmp(&right.code_hash));
    out
}

/// SHA256 hex (lowercase) of the canonical door: the only form ever stored
/// or published. The binding secret is never hashed here — only the door
/// opens the relay door.
pub fn code_hash(door: &str) -> String {
    Sha256::digest(door.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// One parsed code input: the canonical door plus the binding secret when
/// the input carried one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCode {
    /// The canonical `CNR-…` door.
    pub door: String,
    /// The 26-symbol binding secret in canonical uppercase, or `None` for
    /// a bare door from an old link — which cannot bind a key.
    pub secret: Option<String>,
}

/// Parse hand-typed input into its door and secret: either part ignores
/// case, dashes and spaces and folds Crockford confusables (`I`/`L`→`1`,
/// `O`→`0`). A bare door parses with `secret: None`. `None` when the door
/// is not a code at all, or when a secret part is present but malformed.
pub fn parse_code_input(input: &str) -> Option<ParsedCode> {
    let (door_part, secret_part) = match input.split_once('.') {
        Some((door, secret)) => (door, Some(secret)),
        None => (input, None),
    };
    let door = normalize_code_input(door_part)?;
    let secret = match secret_part {
        None => None,
        Some(raw) => {
            let folded: String = raw
                .chars()
                .map(fold_char)
                .filter(|c| *c != '-' && !c.is_whitespace())
                .collect();
            if folded.len() != SECRET_SYMBOLS
                || !folded.bytes().all(|byte| ALPHABET.contains(&byte))
            {
                return None;
            }
            Some(folded)
        }
    };
    Some(ParsedCode { door, secret })
}

/// Parse hand-typed input back to the canonical `CNR-…` door: case and
/// dashes/spaces ignored, Crockford confusables folded (`I`/`L`→`1`,
/// `O`→`0`, like [`super::pairing::normalize_code`]), the `CNR` prefix
/// optional. A dotted `door.secret` code yields its door. `None` when the
/// input is not a code at all.
pub fn normalize_code_input(input: &str) -> Option<String> {
    let door_part = input.split('.').next().unwrap_or(input);
    let mut core: String = door_part
        .chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .map(fold_char)
        .collect();
    if core.len() == 3 + CODE_SYMBOLS && core.starts_with("CNR") {
        core = core[3..].to_string();
    }
    if core.len() != CODE_SYMBOLS || !core.bytes().all(|byte| ALPHABET.contains(&byte)) {
        return None;
    }
    Some(format_code(&core))
}

/// The guest link for one invite: `<relay_url>/g/<owner_uid>/<host_id>`
/// with the code in the fragment (`#invite=<code>`), which browsers never
/// send to the relay or put in a `Referer`; the guest page reads it, keeps
/// it for that tab only and strips it from the address bar. The relay URL
/// is also the web origin, as in [`super::relay::pair_link`]. `None` when
/// the relay URL is not an `http(s)://` origin, the uid is zero, or the
/// host id is not 16 lowercase hex — the web would refuse the link anyway.
pub fn guest_link(relay_url: &str, owner_uid: u64, host_id: &str, code: &str) -> Option<String> {
    let origin = relay_url.trim().trim_end_matches('/');
    let rest = origin
        .strip_prefix("https://")
        .or_else(|| origin.strip_prefix("http://"))?;
    if rest.is_empty() || owner_uid == 0 {
        return None;
    }
    let host_id_ok = host_id.len() == 16
        && host_id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !host_id_ok {
        return None;
    }
    Some(format!("{origin}/g/{owner_uid}/{host_id}#invite={code}"))
}

/// Why `canopy remote invite` printed the code without a guest link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoGuestLink {
    /// No host key yet: the host never paired or connected, so it has no
    /// `host_id` for the link to name.
    NoHostKey,
    /// `[remote] relay_url` is not an `http(s)://` origin.
    BadRelayUrl,
}

impl NoGuestLink {
    /// The one-line hint printed after the code instead of a link.
    pub fn hint(self) -> &'static str {
        match self {
            Self::NoHostKey => {
                "No guest link yet: this host has no remote identity. Run `canopy remote on`, \
                 let the daemon connect to the relay, then run `canopy remote invite` again \
                 (`canopy remote uninvite <code>` revokes this code)."
            }
            Self::BadRelayUrl => {
                "No guest link: [remote] relay_url is not an http(s) URL. Send the guest the \
                 code by hand; the guest page asks for it."
            }
        }
    }
}

/// [`guest_link`] for the CLI: the link, or why there is none. `host_id`
/// is `None` when this host has no key yet.
pub fn guest_link_for(
    relay_url: &str,
    owner_uid: u64,
    host_id: Option<&str>,
    code: &str,
) -> std::result::Result<String, NoGuestLink> {
    let Some(host_id) = host_id else {
        return Err(NoGuestLink::NoHostKey);
    };
    guest_link(relay_url, owner_uid, host_id, code).ok_or(NoGuestLink::BadRelayUrl)
}

/// One case/Crockford fold for hand-typed input: uppercase, `I`/`L`
/// read as `1`, `O` read as `0`.
fn fold_char(c: char) -> char {
    match c.to_ascii_uppercase() {
        'I' | 'L' => '1',
        'O' => '0',
        other => other,
    }
}

/// One fresh code: 10 OS-random bytes shown as 16 five-bit Crockford
/// symbols, MSB first, so every code carries exactly 80 bits.
fn generate_code() -> Result<String> {
    let mut bytes = [0u8; CODE_BYTES];
    SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|e| anyhow::anyhow!("OS random source failed: {e}"))?;
    let mut symbols = String::with_capacity(CODE_SYMBOLS);
    let mut acc: u32 = 0;
    let mut held: u32 = 0;
    for byte in bytes {
        acc = (acc << 8) | u32::from(byte);
        held += 8;
        while held >= 5 {
            held -= 5;
            symbols.push(ALPHABET[((acc >> held) & 31) as usize] as char);
        }
        acc &= (1 << held) - 1;
    }
    debug_assert!(held == 0, "80 bits split into sixteen 5-bit symbols");
    Ok(format_code(&symbols))
}

/// One fresh binding secret: 17 OS-random bytes shown as 26 five-bit
/// Crockford symbols, MSB first; the last 6 bits are dropped, so every
/// secret carries exactly 130 bits.
fn generate_secret() -> Result<String> {
    let mut bytes = [0u8; SECRET_BYTES];
    SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|e| anyhow::anyhow!("OS random source failed: {e}"))?;
    let mut secret = String::with_capacity(SECRET_SYMBOLS);
    let mut acc: u32 = 0;
    let mut held: u32 = 0;
    for byte in bytes {
        acc = (acc << 8) | u32::from(byte);
        held += 8;
        while held >= 5 && secret.len() < SECRET_SYMBOLS {
            held -= 5;
            secret.push(ALPHABET[((acc >> held) & 31) as usize] as char);
        }
        acc &= (1 << held) - 1;
    }
    debug_assert_eq!(
        secret.len(),
        SECRET_SYMBOLS,
        "136 bits hold twenty-six 5-bit symbols plus 6 dropped bits"
    );
    Ok(secret)
}

/// Render 16 symbols as `CNR-XXXX-XXXX-XXXX-XXXX`.
fn format_code(symbols: &str) -> String {
    format!(
        "CNR-{}-{}-{}-{}",
        &symbols[0..4],
        &symbols[4..8],
        &symbols[8..12],
        &symbols[12..16]
    )
}

#[cfg(test)]
#[path = "invite_tests.rs"]
mod tests;
