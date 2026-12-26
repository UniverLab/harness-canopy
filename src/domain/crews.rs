//! CM49: crews — named, ordered member lists kept in one place.
//!
//! A crew is a named list of `(platform, model)` members that ensembles,
//! agent nodes and agent hooks can bind to instead of carrying literal
//! pairs. Editing a crew reaches every bound ensemble at its next dispatch
//! (see `Database::sync_ensemble_with_crew`). Pure validation and types —
//! no IO; all SQL lives in `crate::db::crews`.
//!
//! Member order is meaningful: `cascade` tries members in position order,
//! `round_robin` rotates through them in position order, and a bound agent
//! node or hook takes the first member in position order that the roster
//! (CM48 `effective_state`) reports available.

use serde::{Deserialize, Serialize};

/// A crew holds at least one member. (Ensembles need two — that bound is
/// enforced at bind time, because a crew is kind-agnostic.)
pub const CREW_MIN_MEMBERS: usize = 1;

/// One crew: the stored header row. Members live in `crew_members`, keyed by
/// `(crew_id, position)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crew {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// Bumped by one in the same transaction as every write to the member
    /// list. Bound ensembles store the version they last applied
    /// (`ensembles.crew_version_applied`) so the lazy sync can tell there is
    /// work to do.
    pub version: i64,
}

/// One member of a crew. Deliberately has NO `prompt_override`: a bound
/// ensemble renders its shared `prompt_template` for every member, so
/// per-member review angles stay literal ensembles (spec req 4).
///
/// `position` is the meaningful order (0-based): the order `cascade` tries,
/// `round_robin` rotates through, and a bound agent node walks for the first
/// available member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrewMember {
    pub position: i64,
    pub platform: String,
    pub model: Option<String>,
    /// Named model entry this member tracks (`crew_models.name`), or `None`
    /// for a literal member. A member with a `model_ref` always stores the
    /// entry's current `platform`/`model` in its own columns, so the engine
    /// and every reader keep working unchanged.
    pub model_ref: Option<String>,
    pub timeout_minutes: Option<i64>,
    pub infra_retry_limit: Option<i64>,
    pub infra_crash_max_seconds: Option<i64>,
    pub infra_backoff_seconds: Option<i64>,
}

/// A member as submitted: exactly one of `platform` (literal pair) or
/// `model_ref` (track a named entry) must be present. Resolution against
/// the entry table happens inside the member-write transaction; this type
/// carries the unresolved form across that boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnresolvedCrewMember {
    pub platform: Option<String>,
    pub model: Option<String>,
    pub model_ref: Option<String>,
    pub timeout_minutes: Option<i64>,
    pub infra_retry_limit: Option<i64>,
    pub infra_crash_max_seconds: Option<i64>,
    pub infra_backoff_seconds: Option<i64>,
}

/// Reads one model entry by (trimmed) name: the `platform` plus optional
/// `model` a tracked member materializes.
pub type CrewModelLookup<'a> = &'a dyn Fn(&str) -> Result<Option<(String, Option<String>)>, String>;

impl UnresolvedCrewMember {
    /// Materialize one member: a literal keeps its own pair, a reference
    /// takes the entry's current pair. `lookup` reads the entry table.
    /// Errors name the member's index.
    pub fn resolve(&self, index: usize, lookup: CrewModelLookup<'_>) -> Result<CrewMember, String> {
        match (self.platform.as_ref(), self.model_ref.as_ref()) {
            (Some(_), Some(_)) | (None, None) => Err(format!(
                "member {index}: exactly one of platform/model_ref must be given"
            )),
            (Some(platform), None) => Ok(CrewMember {
                position: index as i64,
                platform: platform.clone(),
                model: self.model.clone(),
                model_ref: None,
                timeout_minutes: self.timeout_minutes,
                infra_retry_limit: self.infra_retry_limit,
                infra_crash_max_seconds: self.infra_crash_max_seconds,
                infra_backoff_seconds: self.infra_backoff_seconds,
            }),
            (None, Some(model_ref)) => {
                if self.model.is_some() {
                    return Err(format!(
                        "member {index}: model cannot be combined with model_ref"
                    ));
                }
                let name = model_ref.trim();
                let (platform, model) =
                    lookup(name)?.ok_or_else(|| format!("unknown model_ref '{name}'"))?;
                Ok(CrewMember {
                    position: index as i64,
                    platform,
                    model,
                    model_ref: Some(name.to_string()),
                    timeout_minutes: self.timeout_minutes,
                    infra_retry_limit: self.infra_retry_limit,
                    infra_crash_max_seconds: self.infra_crash_max_seconds,
                    infra_backoff_seconds: self.infra_backoff_seconds,
                })
            }
        }
    }
}

/// Validate a crew name: trimmed, non-empty, at most 64 characters.
pub fn validate_crew_name(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("crew name must not be empty".to_string());
    }
    if trimmed.len() > 64 {
        return Err(format!(
            "crew name must be at most 64 characters, got {}",
            trimmed.len()
        ));
    }
    Ok(())
}

/// Validate a member list: 1..=`max` entries, each platform non-empty after
/// trim, each optional numeric non-negative. `max` is
/// `graphs.ensemble_max_members_sequential` (a crew is kind-agnostic, so it
/// takes the sequential cap; kind-specific bounds are enforced at bind time).
pub fn validate_crew_members(members: &[CrewMember], max: usize) -> Result<(), String> {
    if members.len() < CREW_MIN_MEMBERS {
        return Err(format!(
            "a crew needs at least {CREW_MIN_MEMBERS} member(s)"
        ));
    }
    if members.len() > max {
        return Err(format!(
            "a crew holds at most {max} members, got {}",
            members.len()
        ));
    }
    for (index, member) in members.iter().enumerate() {
        if member.platform.trim().is_empty() {
            return Err(format!("member {index}: platform must not be empty"));
        }
        for (label, value) in [
            ("timeout_minutes", member.timeout_minutes),
            ("infra_retry_limit", member.infra_retry_limit),
            ("infra_crash_max_seconds", member.infra_crash_max_seconds),
            ("infra_backoff_seconds", member.infra_backoff_seconds),
        ] {
            if value.is_some_and(|v| v < 0) {
                return Err(format!(
                    "member {index}: {label} must be a non-negative integer"
                ));
            }
        }
    }
    Ok(())
}

/// One consumer's partial specialization of a crew: the base lives once in
/// the crew table, each consumer (`spec_review`, `gardener`) keeps one of
/// these inline in its config section. `model` (empty = keep) replaces the
/// model of every resolved member, `add_members` appends extra members, and
/// the numeric fields (each `None` — or `0` from a hand edit — means keep
/// the base value) override every member's own setting.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrewOverride {
    /// Model every resolved member runs with; empty keeps each member's own.
    #[serde(default)]
    pub model: String,
    /// Extra members appended after the base crew, resolved like any other
    /// member (a `model_ref` entry must exist). Skipped when empty so the
    /// default config carries no unregistered leaf key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub add_members: Vec<UnresolvedCrewMember>,
    /// Per-member timeout override in minutes; `None` (or `0`) keeps base.
    #[serde(default)]
    pub timeout_minutes: Option<i64>,
    /// Infra retry budget override; `None` (or `0`) keeps base.
    #[serde(default)]
    pub infra_retry_limit: Option<i64>,
    /// Infra crash window override in seconds; `None` (or `0`) keeps base.
    #[serde(default)]
    pub infra_crash_max_seconds: Option<i64>,
    /// Infra backoff override in seconds; `None` (or `0`) keeps base.
    #[serde(default)]
    pub infra_backoff_seconds: Option<i64>,
}

/// Where one resolved value came from: the crew's base, the consumer's
/// override, or neither (the platform default at runtime).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueSource {
    Base,
    Override,
    Default,
}

impl ValueSource {
    /// The `base`/`override`/`default` label the inspect output prints.
    pub fn as_str(self) -> &'static str {
        match self {
            ValueSource::Base => "base",
            ValueSource::Override => "override",
            ValueSource::Default => "default",
        }
    }
}

/// One effective member: the base row plus the consumer's override, with
/// the provenance of every value the inspect command prints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCrewMember {
    pub member: CrewMember,
    pub platform_source: ValueSource,
    pub model_source: ValueSource,
    pub timeout_minutes_source: ValueSource,
    pub infra_retry_limit_source: ValueSource,
    pub infra_crash_max_seconds_source: ValueSource,
    pub infra_backoff_seconds_source: ValueSource,
    /// True for members the override appended (every value is override).
    pub added_by_override: bool,
}

/// A numeric override counts only when positive: `None` — or a hand-edited
/// `0`, which `config set` never writes (it removes the key instead) — keeps
/// the base value.
fn override_or_none(value: Option<i64>) -> Option<i64> {
    value.filter(|v| *v > 0)
}

/// Check an override before it is ever used: non-negative scalars, every
/// added member resolvable (unknown `model_ref`, empty platform) and the
/// total within the crew cap. Errors name the field (`add_members[i]`, the
/// scalar name); the caller prefixes the consumer.
pub fn validate_crew_override(
    ov: &CrewOverride,
    base_len: usize,
    max_members: usize,
    lookup: CrewModelLookup<'_>,
) -> Result<(), String> {
    for (label, value) in [
        ("timeout_minutes", ov.timeout_minutes),
        ("infra_retry_limit", ov.infra_retry_limit),
        ("infra_crash_max_seconds", ov.infra_crash_max_seconds),
        ("infra_backoff_seconds", ov.infra_backoff_seconds),
    ] {
        if value.is_some_and(|v| v < 0) {
            return Err(format!("{label} must be a non-negative integer"));
        }
    }
    if ov.add_members.is_empty() {
        return Ok(());
    }
    let mut resolved = Vec::with_capacity(ov.add_members.len());
    for (index, member) in ov.add_members.iter().enumerate() {
        resolved.push(
            member
                .resolve(index, lookup)
                .map_err(|e| format!("add_members[{index}]: {e}"))?,
        );
    }
    validate_crew_members(&resolved, max_members).map_err(|e| format!("add_members: {e}"))?;
    if base_len + resolved.len() > max_members {
        return Err(format!(
            "add_members adds {} member(s) to a crew of {base_len}: at most {max_members} members",
            resolved.len()
        ));
    }
    Ok(())
}

/// The effective crew for one consumer: base members with the override
/// applied, then the override's added members. Validates first, so an
/// invalid override fails here — before anything runs with it.
pub fn resolve_crew_override(
    base: &[CrewMember],
    ov: &CrewOverride,
    lookup: CrewModelLookup<'_>,
) -> Result<Vec<ResolvedCrewMember>, String> {
    let max =
        crate::domain::settings::default_int("graphs.ensemble_max_members_sequential") as usize;
    validate_crew_override(ov, base.len(), max, lookup)?;
    let swap_model = !ov.model.trim().is_empty();
    let timeout_minutes = override_or_none(ov.timeout_minutes);
    let infra_retry_limit = override_or_none(ov.infra_retry_limit);
    let infra_crash_max_seconds = override_or_none(ov.infra_crash_max_seconds);
    let infra_backoff_seconds = override_or_none(ov.infra_backoff_seconds);
    let mut out = Vec::with_capacity(base.len() + ov.add_members.len());
    for member in base {
        out.push(apply_to_base(
            member.clone(),
            swap_model.then(|| ov.model.trim().to_string()),
            timeout_minutes,
            infra_retry_limit,
            infra_crash_max_seconds,
            infra_backoff_seconds,
            false,
        ));
    }
    for (index, member) in ov.add_members.iter().enumerate() {
        let mut resolved = member
            .resolve(index, lookup)
            .map_err(|e| format!("add_members[{index}]: {e}"))?;
        resolved.position = (base.len() + index) as i64;
        // The model swap is consumer-wide; the scalar overrides fill in
        // only what the added member leaves unset.
        if swap_model {
            resolved.model = Some(ov.model.trim().to_string());
        }
        resolved.timeout_minutes = override_or_none(resolved.timeout_minutes).or(timeout_minutes);
        resolved.infra_retry_limit =
            override_or_none(resolved.infra_retry_limit).or(infra_retry_limit);
        resolved.infra_crash_max_seconds =
            override_or_none(resolved.infra_crash_max_seconds).or(infra_crash_max_seconds);
        resolved.infra_backoff_seconds =
            override_or_none(resolved.infra_backoff_seconds).or(infra_backoff_seconds);
        out.push(apply_to_base(
            resolved,
            None,
            timeout_minutes,
            infra_retry_limit,
            infra_crash_max_seconds,
            infra_backoff_seconds,
            true,
        ));
    }
    Ok(out)
}

/// Wrap one member with the provenance of each value. `swap_model` carries
/// the consumer-wide replacement for base members; added members already
/// carry it in `member`, so they pass `None` and read override provenance
/// from their own fields.
fn apply_to_base(
    member: CrewMember,
    swap_model: Option<String>,
    timeout_minutes: Option<i64>,
    infra_retry_limit: Option<i64>,
    infra_crash_max_seconds: Option<i64>,
    infra_backoff_seconds: Option<i64>,
    added_by_override: bool,
) -> ResolvedCrewMember {
    let (model, model_source) = match (swap_model, &member.model) {
        (Some(model), _) => (Some(model), ValueSource::Override),
        (None, Some(model)) if added_by_override => (Some(model.clone()), ValueSource::Override),
        (None, Some(model)) => (Some(model.clone()), ValueSource::Base),
        (None, None) => (None, ValueSource::Default),
    };
    let (timeout_minutes, timeout_source) =
        pick_override(member.timeout_minutes, timeout_minutes, added_by_override);
    let (infra_retry_limit, retry_source) = pick_override(
        member.infra_retry_limit,
        infra_retry_limit,
        added_by_override,
    );
    let (infra_crash_max_seconds, crash_source) = pick_override(
        member.infra_crash_max_seconds,
        infra_crash_max_seconds,
        added_by_override,
    );
    let (infra_backoff_seconds, backoff_source) = pick_override(
        member.infra_backoff_seconds,
        infra_backoff_seconds,
        added_by_override,
    );
    ResolvedCrewMember {
        member: CrewMember {
            model,
            timeout_minutes,
            infra_retry_limit,
            infra_crash_max_seconds,
            infra_backoff_seconds,
            ..member
        },
        platform_source: if added_by_override {
            ValueSource::Override
        } else {
            ValueSource::Base
        },
        model_source,
        timeout_minutes_source: timeout_source,
        infra_retry_limit_source: retry_source,
        infra_crash_max_seconds_source: crash_source,
        infra_backoff_seconds_source: backoff_source,
        added_by_override,
    }
}

/// One scalar with provenance: the consumer override wins when set,
/// otherwise the member's own value (base for crew rows, override for
/// added rows) or the runtime default when both are unset.
fn pick_override(
    member_value: Option<i64>,
    override_value: Option<i64>,
    added_by_override: bool,
) -> (Option<i64>, ValueSource) {
    if let Some(value) = override_or_none(override_value) {
        return (Some(value), ValueSource::Override);
    }
    match override_or_none(member_value) {
        Some(value) if added_by_override => (Some(value), ValueSource::Override),
        Some(value) => (Some(value), ValueSource::Base),
        None => (None, ValueSource::Default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn name_validation() {
        assert!(validate_crew_name("implementer").is_ok());
        assert!(validate_crew_name("  ").is_err());
        assert!(validate_crew_name(&"x".repeat(65)).is_err());
        assert!(validate_crew_name(&"x".repeat(64)).is_ok());
    }

    #[test]
    fn member_validation_bounds_and_values() {
        let default_max =
            crate::domain::settings::default_int("graphs.ensemble_max_members_sequential") as usize;
        assert!(validate_crew_members(&[member("opencode")], default_max).is_ok());
        assert!(validate_crew_members(&[], default_max).is_err());
        let many: Vec<CrewMember> = (0..default_max + 1)
            .map(|i| CrewMember {
                position: i as i64,
                ..member("opencode")
            })
            .collect();
        assert!(validate_crew_members(&many, default_max).is_err());
        let blank = CrewMember {
            platform: "   ".to_string(),
            ..member("opencode")
        };
        assert!(validate_crew_members(&[blank], default_max).is_err());
        let tracked = CrewMember {
            model_ref: Some("agy-main".to_string()),
            ..member("antigravity")
        };
        assert!(validate_crew_members(&[tracked], default_max).is_ok());
        let negative = CrewMember {
            timeout_minutes: Some(-1),
            ..member("opencode")
        };
        assert!(validate_crew_members(&[negative], default_max).is_err());
    }

    #[test]
    fn unresolved_member_resolve_rules() {
        let table = |name: &str| -> Result<Option<(String, Option<String>)>, String> {
            match name {
                "agy-main" => Ok(Some((
                    "antigravity".to_string(),
                    Some("gemini-4-hydrogen-medium".to_string()),
                ))),
                _ => Ok(None),
            }
        };
        let literal = UnresolvedCrewMember {
            platform: Some("opencode".to_string()),
            model: Some("m".to_string()),
            model_ref: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        };
        let member = literal.resolve(0, &table).unwrap();
        assert_eq!(member.platform, "opencode");
        assert_eq!(member.model_ref, None);
        let tracked = UnresolvedCrewMember {
            platform: None,
            model: None,
            model_ref: Some("  agy-main ".to_string()),
            timeout_minutes: Some(5),
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        };
        let member = tracked.resolve(2, &table).unwrap();
        assert_eq!(member.position, 2);
        assert_eq!(member.platform, "antigravity");
        assert_eq!(member.model.as_deref(), Some("gemini-4-hydrogen-medium"));
        assert_eq!(member.model_ref.as_deref(), Some("agy-main"));
        assert_eq!(member.timeout_minutes, Some(5));
        let both = UnresolvedCrewMember {
            platform: Some("x".to_string()),
            model: None,
            model_ref: Some("agy-main".to_string()),
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        };
        assert!(both.resolve(1, &table).unwrap_err().contains("member 1"));
        let neither = UnresolvedCrewMember {
            platform: None,
            model: None,
            model_ref: None,
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        };
        assert!(neither.resolve(3, &table).unwrap_err().contains("member 3"));
        let unknown = UnresolvedCrewMember {
            platform: None,
            model: None,
            model_ref: Some("nope".to_string()),
            timeout_minutes: None,
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        };
        let err = unknown.resolve(0, &table).unwrap_err();
        assert!(err.contains("unknown model_ref 'nope'"), "{err}");
    }

    fn base_member(platform: &str, model: Option<&str>) -> CrewMember {
        CrewMember {
            position: 0,
            platform: platform.to_string(),
            model: model.map(str::to_string),
            model_ref: None,
            timeout_minutes: Some(7),
            infra_retry_limit: None,
            infra_crash_max_seconds: None,
            infra_backoff_seconds: None,
        }
    }

    fn no_lookup(_: &str) -> Result<Option<(String, Option<String>)>, String> {
        Ok(None)
    }

    #[test]
    fn override_model_swap_resolves_with_provenance() {
        let base = vec![
            base_member("opencode", Some("weak")),
            base_member("claude", None),
        ];
        let ov = CrewOverride {
            model: "strong".to_string(),
            ..CrewOverride::default()
        };
        let resolved = resolve_crew_override(&base, &ov, &no_lookup).unwrap();
        assert_eq!(resolved.len(), 2);
        for row in &resolved {
            assert_eq!(row.member.model.as_deref(), Some("strong"));
            assert_eq!(row.model_source, ValueSource::Override);
            assert_eq!(row.platform_source, ValueSource::Base);
            assert!(!row.added_by_override);
        }
        // The base timeout survives; an unset scalar reports default.
        assert_eq!(resolved[0].member.timeout_minutes, Some(7));
        assert_eq!(resolved[0].timeout_minutes_source, ValueSource::Base);
        assert_eq!(resolved[0].infra_retry_limit_source, ValueSource::Default);
    }

    #[test]
    fn override_empty_means_base_unchanged() {
        let base = vec![base_member("opencode", Some("weak"))];
        let resolved = resolve_crew_override(&base, &CrewOverride::default(), &no_lookup).unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].member.model.as_deref(), Some("weak"));
        assert_eq!(resolved[0].model_source, ValueSource::Base);
        assert_eq!(resolved[0].platform_source, ValueSource::Base);
    }

    #[test]
    fn override_add_member_appends_with_override_provenance() {
        let base = vec![base_member("opencode", Some("weak"))];
        let ov = CrewOverride {
            timeout_minutes: Some(30),
            add_members: vec![UnresolvedCrewMember {
                platform: Some("antigravity".to_string()),
                model: Some("gen".to_string()),
                model_ref: None,
                timeout_minutes: None,
                infra_retry_limit: None,
                infra_crash_max_seconds: None,
                infra_backoff_seconds: None,
            }],
            ..CrewOverride::default()
        };
        let resolved = resolve_crew_override(&base, &ov, &no_lookup).unwrap();
        assert_eq!(resolved.len(), 2);
        let added = &resolved[1];
        assert!(added.added_by_override);
        assert_eq!(added.member.platform, "antigravity");
        assert_eq!(added.platform_source, ValueSource::Override);
        assert_eq!(added.member.model.as_deref(), Some("gen"));
        assert_eq!(added.model_source, ValueSource::Override);
        // The consumer-wide timeout fills the added member's unset field.
        assert_eq!(added.member.timeout_minutes, Some(30));
        assert_eq!(added.timeout_minutes_source, ValueSource::Override);
        // ... and overrides the base member too.
        assert_eq!(resolved[0].member.timeout_minutes, Some(30));
        assert_eq!(resolved[0].timeout_minutes_source, ValueSource::Override);
    }

    #[test]
    fn override_unknown_model_ref_is_rejected() {
        let base = vec![base_member("opencode", None)];
        let ov = CrewOverride {
            add_members: vec![UnresolvedCrewMember {
                platform: None,
                model: None,
                model_ref: Some("nope".to_string()),
                timeout_minutes: None,
                infra_retry_limit: None,
                infra_crash_max_seconds: None,
                infra_backoff_seconds: None,
            }],
            ..CrewOverride::default()
        };
        let err = resolve_crew_override(&base, &ov, &no_lookup).unwrap_err();
        assert!(err.contains("add_members[0]"), "{err}");
        assert!(err.contains("unknown model_ref 'nope'"), "{err}");
    }

    #[test]
    fn override_empty_platform_and_negative_timeout_are_rejected() {
        let base = vec![base_member("opencode", None)];
        let blank = CrewOverride {
            add_members: vec![UnresolvedCrewMember {
                platform: Some("   ".to_string()),
                model: None,
                model_ref: None,
                timeout_minutes: None,
                infra_retry_limit: None,
                infra_crash_max_seconds: None,
                infra_backoff_seconds: None,
            }],
            ..CrewOverride::default()
        };
        let err = resolve_crew_override(&base, &blank, &no_lookup).unwrap_err();
        assert!(err.contains("platform must not be empty"), "{err}");
        let negative = CrewOverride {
            timeout_minutes: Some(-1),
            ..CrewOverride::default()
        };
        let err = resolve_crew_override(&base, &negative, &no_lookup).unwrap_err();
        assert!(err.contains("timeout_minutes"), "{err}");
    }

    #[test]
    fn override_zero_numeric_keeps_base() {
        let base = vec![base_member("opencode", Some("weak"))];
        let ov = CrewOverride {
            timeout_minutes: Some(0),
            ..CrewOverride::default()
        };
        let resolved = resolve_crew_override(&base, &ov, &no_lookup).unwrap();
        assert_eq!(resolved[0].member.timeout_minutes, Some(7));
        assert_eq!(resolved[0].timeout_minutes_source, ValueSource::Base);
    }

    #[test]
    fn member_validation_reads_the_cap() {
        let m: Vec<CrewMember> = (0..3)
            .map(|i| CrewMember {
                position: i as i64,
                ..member("opencode")
            })
            .collect();
        assert!(validate_crew_members(&m, 3).is_ok());
        assert!(validate_crew_members(&m, 2).is_err());
    }
}
