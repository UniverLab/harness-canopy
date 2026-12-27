//! CM49: binding a crew to an ensemble, unbinding it, and resolving a crew's
//! member pair at dispatch. Storage for the `crews`/`crew_members` tables
//! lives in `crate::db::crews`; this module is the write edge the tools call
//! and the read edge the engine and preflight share.
//!
//! The one row writer remains [`Database::sync_ensemble_with_crew`]: bind
//! stamps the binding columns and funnels through it, so bind and later crew
//! edits share the same clamp/rewrite logic.

use anyhow::{anyhow, Result};
use chrono::Utc;
use rusqlite::{params, OptionalExtension};

use crate::db::Database;
use crate::domain::crews::Crew;
use crate::domain::graphs::{member_bounds, EnsembleDetails};
use crate::domain::roster::effective_state;

impl Database {
    /// Bind an ensemble to a crew by name. Refused when the ensemble's current
    /// members carry a `prompt_override` (a per-member angle cannot come from
    /// a crew) or when the crew's size is outside the ensemble kind's bounds.
    /// Materialises the crew's members through the one sync path.
    pub fn bind_ensemble_to_crew(&self, ensemble_id: &str, crew_name: &str) -> Result<Crew> {
        let (crew, crew_members) = self.crew_get(crew_name)?.ok_or_else(|| {
            anyhow!("crew '{crew_name}' not found. Create it with `crew create` first.")
        })?;
        let details = self
            .get_ensemble_details(ensemble_id)?
            .ok_or_else(|| anyhow!("ensemble '{ensemble_id}' not found."))?;
        check_bindable(&details, crew_members.len())?;
        self.stamp_crew_binding(ensemble_id, &crew.id, &crew.name)?;
        self.sync_ensemble_with_crew(ensemble_id)?;
        Ok(crew)
    }

    /// Unbind an ensemble from its crew. The current member rows stay exactly
    /// as they are (they become literal members, spec req 4); only the three
    /// binding columns are cleared.
    pub fn unbind_ensemble_crew(&self, ensemble_id: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "UPDATE ensembles
             SET crew_id = NULL, crew_name = NULL, crew_version_applied = NULL
             WHERE id = ?1",
            params![ensemble_id],
        )?;
        Ok(())
    }

    fn stamp_crew_binding(&self, ensemble_id: &str, crew_id: &str, crew_name: &str) -> Result<()> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| anyhow!("Lock poisoned: {}", e))?;
        conn.execute(
            "UPDATE ensembles
             SET crew_id = ?1, crew_name = ?2, crew_version_applied = NULL
             WHERE id = ?3",
            params![crew_id, crew_name, ensemble_id],
        )?;
        Ok(())
    }

    /// Resolve the `(platform, model, index)` a crew-bound node or hook should
    /// run: the first member, in crew order, that CM48's `effective_state`
    /// reports available. `after` is the index to resume *after* (wrapping) —
    /// `None` starts at the first member; an infra retry passes the failed
    /// member's index. `ov` is the consumer's partial override (graph
    /// consumers pass an empty one — graphs keep the base crew); the
    /// rotation runs over the effective list, base plus added members.
    /// Returns `None` when the crew is missing or no member is available;
    /// callers turn both into a block naming the crew. An invalid override
    /// is an `Err` — it fails here, before anything runs with it.
    pub fn resolve_crew_pair(
        &self,
        crew_name: &str,
        after: Option<usize>,
        ov: &crate::domain::crews::CrewOverride,
    ) -> Result<Option<(String, Option<String>, usize)>> {
        let Some((_crew, members)) = self.crew_get(crew_name)? else {
            return Ok(None);
        };
        if members.is_empty() && ov.add_members.is_empty() {
            return Ok(None);
        }
        let effective = crate::domain::crews::resolve_crew_override(&members, ov, &|name| {
            self.crew_model_pair(name)
        })
        .map_err(|e| anyhow!("crew '{crew_name}' override: {e}"))?;
        if effective.is_empty() {
            return Ok(None);
        }
        let now = Utc::now();
        let start = match after {
            Some(index) => (index + 1) % effective.len(),
            None => 0,
        };
        for offset in 0..effective.len() {
            let index = (start + offset) % effective.len();
            let member = &effective[index].member;
            let entries = self.roster_list_for_platform(&member.platform)?;
            let state = effective_state(&entries, &member.platform, member.model.as_deref(), &now);
            if state.available {
                return Ok(Some((member.platform.clone(), member.model.clone(), index)));
            }
        }
        Ok(None)
    }

    /// The number of effective members a run of `crew_name` rotates over:
    /// the base crew with `ov` applied. `None` when the crew does not exist.
    pub fn crew_effective_member_count(
        &self,
        crew_name: &str,
        ov: &crate::domain::crews::CrewOverride,
    ) -> Result<Option<usize>> {
        let Some((_crew, members)) = self.crew_get(crew_name)? else {
            return Ok(None);
        };
        let effective = crate::domain::crews::resolve_crew_override(&members, ov, &|name| {
            self.crew_model_pair(name)
        })
        .map_err(|e| anyhow!("crew '{crew_name}' override: {e}"))?;
        Ok(Some(effective.len()))
    }

    /// Every effective member of `crew_name` with `ov` applied, in crew order,
    /// as `(platform, model)`. Unlike [`Database::resolve_crew_pair`] nothing
    /// is filtered by availability: an ensemble starts every member. Empty
    /// when the crew does not exist.
    pub fn resolve_crew_members(
        &self,
        crew_name: &str,
        ov: &crate::domain::crews::CrewOverride,
    ) -> Result<Vec<(String, Option<String>)>> {
        let Some((_crew, members)) = self.crew_get(crew_name)? else {
            return Ok(Vec::new());
        };
        if members.is_empty() && ov.add_members.is_empty() {
            return Ok(Vec::new());
        }
        let effective = crate::domain::crews::resolve_crew_override(&members, ov, &|name| {
            self.crew_model_pair(name)
        })
        .map_err(|e| anyhow!("crew '{crew_name}' override: {e}"))?;
        Ok(effective
            .into_iter()
            .map(|resolved| (resolved.member.platform, resolved.member.model))
            .collect())
    }

    /// The `(platform, model)` one model entry names, for override
    /// `model_ref` resolution. `None` when the entry does not exist.
    fn crew_model_pair(&self, name: &str) -> Result<Option<(String, Option<String>)>, String> {
        let conn = self
            .conn
            .lock_read()
            .map_err(|e| format!("Lock poisoned: {e}"))?;
        conn.query_row(
            "SELECT platform, model FROM crew_models WHERE name = ?1",
            params![name.trim()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())
    }
}

/// The kind-bounds and prompt-override rules a bind must satisfy.
fn check_bindable(details: &EnsembleDetails, crew_len: usize) -> Result<()> {
    if details
        .members
        .iter()
        .any(|member| member.prompt_override.is_some())
    {
        anyhow::bail!(
            "ensemble '{}' has per-member prompt_override and cannot bind a crew; \
             parallel review panels stay literal.",
            details.ensemble.name
        );
    }
    let caps = crate::domain::graphs::MemberCaps::from_graphs(
        &crate::domain::canopy_config::CanopyConfig::load(&crate::domain::prompts::canopy_dir())
            .graphs,
    );
    let (min, max) = member_bounds(details.ensemble.kind, caps);
    if crew_len < min || crew_len > max {
        anyhow::bail!(
            "{}",
            crate::domain::graphs::member_count_message(details.ensemble.kind, caps, crew_len)
        );
    }
    Ok(())
}
