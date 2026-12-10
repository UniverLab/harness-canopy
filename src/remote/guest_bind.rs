//! Secret-bound guest key redemption (audit finding F-04).
//!
//! The invite code has two parts: the door (`CNR-…`), which the relay sees
//! and checks, and a 26-symbol binding secret, which never reaches the
//! relay. The guest's redeeming offer carries its `pubkey` plus a `bind`
//! MAC proving it holds the secret for a live invite of its login; only
//! then does the host store the key. A relay that sees the door can redeem
//! nothing: without the secret no MAC verifies, and the offer is refused
//! as `bad_signature`.
//!
//! Wire contract. `bind` is the standard-base64 HMAC-SHA256 whose key is
//! the UTF-8 bytes of the 26-symbol secret in canonical uppercase and
//! whose message is these lines joined by `\n`, with no trailing newline:
//!
//! ```text
//! canopy-guest-bind-v1
//! <host id>
//! <normalized login>
//! <uid in decimal>
//! <ts string exactly as sent>
//! <SDP exactly as sent>
//! <pubkey string exactly as sent>
//! ```
//!
//! Worked example (asserted by the tests, so the web page can reproduce it
//! byte for byte): secret `ABCDABCDABCDABCDABCDABCDAB`, host
//! `76805a63a6980c18`, login `octocat`, uid `7`, ts `"1800000000"`, SDP
//! `v=0`, pubkey `c3BpaS1leGFtcGxl` — the message above with those lines
//! MACs to `+oZj1BxazuIcAEQ5iXFlw5dGbAmxpbkGYfzrIrNxTZo=`.
//!
//! Never log the secret, the MAC, the signature or the key: failures name
//! the login only.

use hmac::{Hmac, KeyInit as _, Mac as _};
use serde_json::Value;
use sha2::Sha256;

use super::signaling;
use super::trust;
use crate::db::Database;

/// First line of the bind message: pins this MAC to guest key binding.
pub const BIND_PREFIX: &str = "canopy-guest-bind-v1";

/// Worked-example secret (26 symbols), also in the module docs above.
#[cfg(test)]
pub const WORKED_SECRET: &str = "ABCDABCDABCDABCDABCDABCDAB";
/// Worked-example host id.
#[cfg(test)]
pub const WORKED_HOST_ID: &str = "76805a63a6980c18";
/// Worked-example login.
#[cfg(test)]
pub const WORKED_LOGIN: &str = "octocat";
/// Worked-example uid.
#[cfg(test)]
pub const WORKED_UID: u64 = 7;
/// Worked-example timestamp, exactly as sent.
#[cfg(test)]
pub const WORKED_TS: &str = "1800000000";
/// Worked-example SDP, exactly as sent.
#[cfg(test)]
pub const WORKED_SDP: &str = "v=0";
/// Worked-example pubkey string, exactly as sent.
#[cfg(test)]
pub const WORKED_PUBKEY: &str = "c3BpaS1leGFtcGxl";
/// Worked-example `bind`: the standard-base64 HMAC-SHA256 of the message
/// built from the lines above under the secret above.
#[cfg(test)]
pub const WORKED_BIND: &str = "+oZj1BxazuIcAEQ5iXFlw5dGbAmxpbkGYfzrIrNxTZo=";

/// The exact bytes the guest MACs: prefix, host, normalized login, uid,
/// ts, SDP and pubkey joined by `\n`, each sent spelling kept verbatim.
pub fn bind_message_text(
    host_id: &str,
    login: &str,
    uid: u64,
    ts: &str,
    sdp: &str,
    pubkey: &str,
) -> String {
    format!(
        "{BIND_PREFIX}\n{host_id}\n{}\n{uid}\n{ts}\n{sdp}\n{pubkey}",
        trust::normalize_login(login)
    )
}

/// Whether `bind_b64` is the standard-base64 HMAC-SHA256 of `message`
/// under `secret`. The comparison is the HMAC crate's constant-time
/// `verify`; garbage reads false. The secret folds to uppercase, the
/// canonical form the issuer stores.
pub fn bind_verifies(secret: &str, message: &str, bind_b64: &str) -> bool {
    let Some(bind) = signaling::decode_b64(bind_b64) else {
        return false;
    };
    if bind.len() != 32 {
        return false;
    }
    let mac = Hmac::<Sha256>::new_from_slice(secret.to_ascii_uppercase().as_bytes());
    let Ok(mut mac) = mac else {
        return false;
    };
    mac.update(message.as_bytes());
    mac.verify_slice(&bind).is_ok()
}

/// Whether `body` redeems a live invite of `login`: the timestamp is
/// inside the clock window, the body carries a non-empty `pubkey` and
/// `bind`, some live invite of this login (at `now`) holds a secret the
/// MAC verifies against, and the signature proves possession of the
/// claimed key. Anything else reads false — a `pubkey` without a valid
/// MAC binds nothing.
pub(crate) fn redeeming_proof_ok(
    db: &Database,
    host_id: &str,
    login: &str,
    uid: u64,
    body: &Value,
    now: i64,
) -> bool {
    let Some((ts, ts_text)) = signaling::offer_ts(body) else {
        return false;
    };
    if (ts - now).abs() > signaling::MAX_CLOCK_SKEW_SECS {
        return false;
    }
    let (Some(sdp), Some(pubkey), Some(bind)) = (
        body.get("sdp").and_then(Value::as_str),
        body.get("pubkey").and_then(Value::as_str),
        body.get("bind").and_then(Value::as_str),
    ) else {
        return false;
    };
    if pubkey.is_empty() || bind.is_empty() {
        return false;
    }
    let Ok(live) = db.live_invites_for_login(login, now) else {
        return false;
    };
    if !live
        .iter()
        .filter_map(|row| row.secret.as_deref())
        .any(|secret| {
            bind_verifies(
                secret,
                &bind_message_text(host_id, login, uid, &ts_text, sdp, pubkey),
                bind,
            )
        })
    {
        return false;
    }
    super::guest::guest_proof_verifies(host_id, login, uid, sdp, body, pubkey, now)
}

#[cfg(test)]
#[path = "guest_bind_tests.rs"]
mod tests;
