//! Trust mode: a time-boxed window in which `exec` runs without asking.
//!
//! The window never exceeds four hours and never outlives the token. Setting,
//! ending and expiry are each recorded in the activity log.

use crate::db::Database;
use crate::domain::project::Project;

use super::activity;

/// Longest trust window the owner can open: four hours, in seconds.
pub const MAX_TRUST_SECS: i64 = 4 * 60 * 60;

/// The token's expiry as unix seconds, when its stored value parses.
pub fn token_expiry(expires_at: Option<&str>) -> Option<i64> {
    let text = expires_at?.trim();
    text.parse::<i64>().ok().or_else(|| {
        chrono::DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|time| time.timestamp())
    })
}

/// The end of a trust window asked for `minutes` from `now`: capped at four
/// hours and at the token's expiry. `None` when nothing is left to trust.
pub fn window_end(now: i64, minutes: u64, token_expires: Option<i64>) -> Option<i64> {
    let requested = i64::try_from(minutes)
        .unwrap_or(i64::MAX)
        .saturating_mul(60);
    let mut until = now.saturating_add(requested.min(MAX_TRUST_SECS));
    if let Some(expiry) = token_expires {
        until = until.min(expiry);
    }
    (until > now).then_some(until)
}

/// Open a trust window for one token and project, logging the setting.
pub fn start(db: &Database, token: &str, project: &Project, until: i64) -> Result<(), String> {
    db.set_workspace_trust(token, &project.hash, until)
        .map_err(|err| err.to_string())?;
    let message = format!("trust mode on until {until}");
    activity::record(db, &project.path, token, "workspace_trust", &message, None);
    Ok(())
}

/// End a trust window early, logging the ending. Returns whether one existed.
pub fn end(db: &Database, token: &str, project: &Project) -> Result<bool, String> {
    let removed = db
        .clear_workspace_trust(token, &project.hash)
        .map_err(|err| err.to_string())?;
    if removed {
        activity::record(
            db,
            &project.path,
            token,
            "workspace_trust",
            "trust mode off",
            None,
        );
    }
    Ok(removed)
}

/// Whether trust mode is on at `now`. A window that has run out is removed
/// and its expiry logged, so approval is required again from then on.
pub fn is_active(db: &Database, token: &str, project: &Project, now: i64) -> Result<bool, String> {
    let until = db
        .get_workspace_trust(token, &project.hash)
        .map_err(|err| err.to_string())?;
    match until {
        Some(until) if until > now => Ok(true),
        Some(_) => {
            db.clear_workspace_trust(token, &project.hash)
                .map_err(|err| err.to_string())?;
            activity::record(
                db,
                &project.path,
                token,
                "workspace_trust",
                "trust mode expired",
                None,
            );
            Ok(false)
        }
        None => Ok(false),
    }
}
