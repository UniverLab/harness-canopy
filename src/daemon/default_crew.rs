//! Default engine for spawns that name no explicit CLI.
//!
//! Subagent and background-agent spawns without an engine resolve against the
//! `facet-spec-review` crew in cascade order: the first member the roster
//! reports available wins. When the crew is missing or no member is
//! available, resolution fails loudly and nothing is spawned — there is
//! deliberately no silent fallback to another engine.

use chrono::Utc;

use crate::db::Database;
use crate::domain::roster::effective_state;

/// The crew implicit spawns resolve against, in cascade order.
pub(crate) const DEFAULT_CREW: &str = "facet-spec-review";

/// First available platform of the default crew, in crew (cascade) order.
///
/// `Err` names the crew and why no member could be used; callers surface it
/// verbatim and spawn nothing.
pub(crate) fn resolve_default_platform(db: &Database) -> Result<String, String> {
    let (_, members) = db
        .crew_get(DEFAULT_CREW)
        .map_err(|e| format!("default crew '{DEFAULT_CREW}' unavailable: {e}"))?
        .ok_or_else(|| format!("default crew '{DEFAULT_CREW}' unavailable: crew not found"))?;
    if members.is_empty() {
        return Err(format!(
            "default crew '{DEFAULT_CREW}' unavailable: crew has no members"
        ));
    }
    let now = Utc::now();
    let mut reasons = Vec::with_capacity(members.len());
    for member in &members {
        let entries = db
            .roster_list_for_platform(&member.platform)
            .map_err(|e| format!("default crew '{DEFAULT_CREW}' unavailable: {e}"))?;
        let state = effective_state(&entries, &member.platform, member.model.as_deref(), &now);
        if state.available {
            return Ok(member.platform.clone());
        }
        reasons.push(describe_unavailable(
            &member.platform,
            member.model.as_deref(),
            state.reason.as_deref(),
        ));
    }
    Err(format!(
        "default crew '{DEFAULT_CREW}' unavailable: no member available ({})",
        reasons.join(", ")
    ))
}

/// `platform/model (reason)` for one skipped member — the detail the noisy
/// failure carries so the operator knows what to fix.
fn describe_unavailable(platform: &str, model: Option<&str>, reason: Option<&str>) -> String {
    match (model, reason) {
        (Some(model), Some(reason)) => format!("{platform}/{model} ({reason})"),
        (Some(model), None) => format!("{platform}/{model} (unavailable)"),
        (None, Some(reason)) => format!("{platform} ({reason})"),
        (None, None) => format!("{platform} (unavailable)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::roster_entries::{NewRosterEntry, RosterState};
    use crate::domain::crews::CrewMember;

    fn test_db() -> Database {
        let dir = tempfile::tempdir().unwrap();
        Database::new(&dir.path().join("test.db")).unwrap()
    }

    fn member(platform: &str) -> CrewMember {
        CrewMember {
            position: 0,
            platform: platform.to_string(),
            model: None,
            model_ref: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        }
    }

    fn mark_unavailable(db: &Database, platform: &str) {
        db.roster_upsert(NewRosterEntry {
            platform,
            model_pattern: None,
            state: RosterState::Unavailable,
            reason: Some("quota"),
            until: None,
        })
        .unwrap();
    }

    fn default_crew_db() -> Database {
        let db = test_db();
        db.crew_create(
            DEFAULT_CREW,
            None,
            &[member("antigravity"), member("muse"), member("claude")],
            &[],
        )
        .unwrap();
        db
    }

    #[test]
    fn resolves_first_available_member_in_crew_order() {
        let db = default_crew_db();
        mark_unavailable(&db, "antigravity");
        assert_eq!(resolve_default_platform(&db).unwrap(), "muse");
    }

    #[test]
    fn resolves_first_member_when_all_available() {
        let db = default_crew_db();
        assert_eq!(resolve_default_platform(&db).unwrap(), "antigravity");
    }

    #[test]
    fn exhausted_crew_fails_naming_crew_and_members() {
        let db = default_crew_db();
        mark_unavailable(&db, "antigravity");
        mark_unavailable(&db, "muse");
        mark_unavailable(&db, "claude");
        let err = resolve_default_platform(&db).unwrap_err();
        assert!(
            err.contains(DEFAULT_CREW),
            "failure must name the crew: {err}"
        );
        assert!(
            err.contains("antigravity"),
            "failure must detail members: {err}"
        );
        assert!(err.contains("muse"), "failure must detail members: {err}");
        assert!(err.contains("claude"), "failure must detail members: {err}");
    }

    #[test]
    fn missing_crew_fails_naming_crew() {
        let db = test_db();
        let err = resolve_default_platform(&db).unwrap_err();
        assert!(
            err.contains(DEFAULT_CREW),
            "failure must name the crew: {err}"
        );
    }
}
