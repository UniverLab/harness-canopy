//! CM49: MCP tools for crews — named, ordered member lists that ensembles,
//! agent nodes and agent hooks bind to.
//!
//! Member order is meaningful: `cascade` tries members in order,
//! `round_robin` rotates through them, and a bound agent node or hook takes
//! the first member the roster reports available.
//!
//! These tools are the only write path (besides the CLI, which calls them) to
//! the `crews`/`crew_members` tables.
//!
//! A crew's `members` output is its effective list (own members plus included
//! crews' members, de-duplicated); `own_members` is the crew's own rows and
//! `includes` the direct include names in order.

use crate::daemon::handler::TaskTriggerHandler;
use crate::daemon::handler_formatting::internal_error;
use crate::daemon::helpers::{error_result, success_result};
use crate::daemon::params::*;
use crate::domain::crews::CrewMember;
use rmcp::model::CallToolResult;
use rmcp::ErrorData as McpError;

pub(crate) fn member_json(member: &CrewMember) -> serde_json::Value {
    let mut body = serde_json::json!({
        "position": member.position,
        "platform": member.platform,
        "model": member.model,
        "timeout_minutes": member.timeout_minutes,
        "infra_retry_limit": member.infra_retry_limit,
        "infra_crash_max_seconds": member.infra_crash_max_seconds,
        "infra_backoff_seconds": member.infra_backoff_seconds,
    });
    if let Some(model_ref) = member.model_ref.as_deref() {
        body["model_ref"] = serde_json::json!(model_ref);
    }
    body
}

fn member_json_with_from(member: &CrewMember, from: &str) -> serde_json::Value {
    let mut body = member_json(member);
    body["from"] = serde_json::json!(from);
    body
}

/// The three member lists in a `get`/`list` reply: the effective members
/// (each with `from`), the crew's own members, and the direct include names.
type CrewMemberLists = (Vec<serde_json::Value>, Vec<serde_json::Value>, Vec<String>);

impl TaskTriggerHandler {
    fn crew_output(&self, name: &str) -> Result<CrewMemberLists, McpError> {
        let effective = self
            .db
            .crew_effective_owners(name)
            .map_err(internal_error)?;
        let own = self.db.crew_own_members_of(name).map_err(internal_error)?;
        let includes = self.db.crew_include_names(name).map_err(internal_error)?;
        let members = effective
            .iter()
            .map(|(member, from)| member_json_with_from(member, from))
            .collect();
        let own_members = own.iter().map(member_json).collect();
        Ok((members, own_members, includes))
    }

    pub(crate) async fn crew_list_impl(&self) -> Result<CallToolResult, McpError> {
        let crews = self.db.crew_list().map_err(internal_error)?;
        let counts = self.db.crew_binding_counts().map_err(internal_error)?;
        let mut body = Vec::with_capacity(crews.len());
        for (crew, _) in &crews {
            let (members, own_members, includes) = self.crew_output(&crew.name)?;
            let count = counts.get(&crew.id).copied().unwrap_or_default();
            body.push(serde_json::json!({
                "name": crew.name,
                "description": crew.description,
                "version": crew.version,
                "members": members,
                "own_members": own_members,
                "includes": includes,
                "bindings": {
                    "ensembles": count.ensembles,
                    "nodes": count.nodes,
                    "hooks": count.hooks,
                },
            }));
        }
        Ok(success_result(
            &serde_json::to_string_pretty(&body).unwrap_or_default(),
        ))
    }

    pub(crate) async fn crew_get_impl(
        &self,
        params: CrewGetParams,
    ) -> Result<CallToolResult, McpError> {
        let Some((crew, _)) = self.db.crew_get(&params.name).map_err(internal_error)? else {
            return Ok(error_result(&format!("crew '{}' not found.", params.name)));
        };
        let (members, own_members, includes) = self.crew_output(&crew.name)?;
        let bindings = self
            .db
            .crew_bindings(&params.name)
            .map_err(internal_error)?;
        let binding_json: Vec<serde_json::Value> = bindings
            .iter()
            .map(|binding| {
                serde_json::json!({
                    "graph": binding.graph,
                    "kind": binding.kind.as_str(),
                    "name": binding.name,
                })
            })
            .collect();
        Ok(success_result(
            &serde_json::to_string_pretty(&serde_json::json!({
                "name": crew.name,
                "description": crew.description,
                "version": crew.version,
                "members": members,
                "own_members": own_members,
                "includes": includes,
                "bindings": binding_json,
            }))
            .unwrap_or_default(),
        ))
    }

    pub(crate) async fn crew_create_impl(
        &self,
        params: CrewCreateParams,
    ) -> Result<CallToolResult, McpError> {
        let includes = params.includes.as_ref().filter(|list| !list.is_empty());
        match (
            params.members.as_ref(),
            params.from_ensemble.as_ref(),
            includes,
        ) {
            (Some(_), Some(_), _) => Ok(error_result(
                "pass crew members or from_ensemble, never both.",
            )),
            (_, Some(_), Some(_)) => {
                Ok(error_result("pass from_ensemble or includes, never both."))
            }
            (None, None, None) => Ok(error_result(
                "pass crew members, from_ensemble, or includes.",
            )),
            (Some(members), None, resolved_includes) => {
                let members = unresolved_from_json(members.clone());
                let own_count = members.len();
                let include_list = resolved_includes.cloned().unwrap_or_default();
                match self.db.crew_create_resolved(
                    &params.name,
                    params.description.as_deref(),
                    &members,
                    &include_list,
                ) {
                    Ok(crew) => Ok(success_result(&format!(
                        "Crew '{}' created with {} member(s){}, version {}.",
                        crew.name,
                        own_count,
                        with_includes_suffix(&include_list),
                        crew.version
                    ))),
                    Err(e) => Ok(error_result(&e.to_string())),
                }
            }
            (None, Some(ensemble_id), None) => match self.db.crew_create_from_ensemble(
                &params.name,
                params.description.as_deref(),
                ensemble_id,
                &[],
            ) {
                Ok(crew) => Ok(success_result(&format!(
                    "Crew '{}' created from ensemble '{}', version {}.",
                    crew.name, ensemble_id, crew.version
                ))),
                Err(e) => Ok(error_result(&e.to_string())),
            },
            (None, None, Some(include_list)) => {
                match self.db.crew_create_resolved(
                    &params.name,
                    params.description.as_deref(),
                    &[],
                    include_list,
                ) {
                    Ok(crew) => Ok(success_result(&format!(
                        "Crew '{}' created with includes ({}), version {}.",
                        crew.name,
                        include_list.join(", "),
                        crew.version
                    ))),
                    Err(e) => Ok(error_result(&e.to_string())),
                }
            }
        }
    }

    pub(crate) async fn crew_update_impl(
        &self,
        params: CrewUpdateParams,
    ) -> Result<CallToolResult, McpError> {
        let members = params
            .members
            .as_ref()
            .map(|m| unresolved_from_json(m.clone()));
        let crew = match self.db.crew_update_resolved(
            &params.name,
            members.as_deref(),
            params.description.as_deref(),
            params.rename.as_deref(),
            params.includes.as_deref(),
        ) {
            Ok(crew) => crew,
            Err(e) => return Ok(error_result(&e.to_string())),
        };
        let sync = self.sync_crew_bound_ensembles(&crew.name).await?;
        Ok(success_result(
            &serde_json::to_string_pretty(&serde_json::json!({
                "name": crew.name,
                "description": crew.description,
                "version": crew.version,
                "sync": sync,
            }))
            .unwrap_or_default(),
        ))
    }

    pub(crate) async fn crew_delete_impl(
        &self,
        params: CrewDeleteParams,
    ) -> Result<CallToolResult, McpError> {
        match self.db.crew_delete(&params.name) {
            Ok(()) => Ok(success_result(&format!("Crew '{}' deleted.", params.name))),
            Err(e) => Ok(error_result(&e.to_string())),
        }
    }

    /// Show what one internal consumer effectively runs. `spec_review` and
    /// `gardener` print their crew's base plus the consumer's override, every
    /// value labelled `base`, `override` or `default`, then the shared
    /// `internal_model:` block; `help` and `gardener_review` print only that
    /// block. An invalid override fails here, naming the consumer and field,
    /// before anything runs with it.
    pub(crate) async fn crew_resolve_impl(
        &self,
        params: CrewResolveParams,
    ) -> Result<CallToolResult, McpError> {
        let consumer = params.consumer.trim().to_string();
        let dir = crate::daemon::helpers::data_dir()?;
        let config = crate::domain::canopy_config::CanopyConfig::load(&dir);
        if !INTERNAL_CONSUMERS.contains(&consumer.as_str()) {
            return Ok(error_result(&format!(
                "unknown consumer '{consumer}': expected 'spec_review', 'help', 'gardener' or 'gardener_review'"
            )));
        }
        let block = internal_model_block(&config, &consumer);
        if matches!(consumer.as_str(), "help" | "gardener_review") {
            return Ok(success_result(&block));
        }
        match self.crew_resolve_lines(&consumer, &config) {
            Ok(text) => Ok(success_result(&format!("{text}\n{block}"))),
            Err(message) => Ok(error_result(&message)),
        }
    }

    /// The JSON of a `spec_review` or `gardener` consumer's effective crew,
    /// or the reason it cannot be shown.
    fn crew_resolve_lines(
        &self,
        consumer: &str,
        config: &crate::domain::canopy_config::CanopyConfig,
    ) -> Result<String, String> {
        let (crew, ov, platform, model) = if consumer == "spec_review" {
            let section = &config.spec_review;
            (
                section.crew.clone(),
                section.crew_override.clone(),
                section.platform.clone(),
                section.model.clone(),
            )
        } else {
            let section = &config.gardener;
            (
                section.crew.clone(),
                section.crew_override.clone(),
                section.platform.clone(),
                section.model.clone(),
            )
        };
        crate::daemon::handler_validate::validate_consumer_crew_override(
            &self.db, consumer, &crew, &ov,
        )?;
        if crew.trim().is_empty() {
            if platform.trim().is_empty() {
                return Err(format!(
                    "consumer '{consumer}' has no crew or platform configured"
                ));
            }
            let model_value = if model.trim().is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::json!(model)
            };
            let model_source = if model.trim().is_empty() {
                "default"
            } else {
                "base"
            };
            return Ok(serde_json::to_string_pretty(&serde_json::json!({
                "consumer": consumer,
                "crew": "",
                "platform": platform,
                "platform_source": "base",
                "model": model_value,
                "model_source": model_source,
                "members": [],
            }))
            .unwrap_or_default());
        }
        let Some((_, members)) = self.db.crew_get(&crew).map_err(|e| e.to_string())? else {
            return Err(format!(
                "{consumer}.crew '{crew}' not found. Create it with `crew create` first."
            ));
        };
        let entries = self.db.crew_model_list().map_err(|e| e.to_string())?;
        let resolved = crate::domain::crews::resolve_crew_override(&members, &ov, &|name| {
            Ok(entries
                .iter()
                .find(|(entry, _)| entry.name == name.trim())
                .map(|(entry, _)| (entry.platform.clone(), entry.model.clone())))
        })?;
        let body: Vec<serde_json::Value> = resolved.iter().map(resolved_member_json).collect();
        Ok(serde_json::to_string_pretty(&serde_json::json!({
            "consumer": consumer,
            "crew": crew,
            "members": body,
        }))
        .unwrap_or_default())
    }
}

/// The consumers `crew resolve` accepts: the four internal capabilities.
const INTERNAL_CONSUMERS: &[&str] = &["spec_review", "help", "gardener", "gardener_review"];

/// The `internal_model:` block of `crew resolve`: one line per field,
/// `<field> = <value> (<source>)`, for one capability's effective target.
fn internal_model_block(
    config: &crate::domain::canopy_config::CanopyConfig,
    capability: &str,
) -> String {
    let resolved = config.resolve_internal_model(capability);
    let sources = &resolved.sources;
    let text = |value: &str| {
        if value.is_empty() {
            "\"\"".to_string()
        } else {
            value.to_string()
        }
    };
    let lines = [
        ("harness", text(&resolved.harness), sources.harness),
        ("model", text(&resolved.model), sources.model),
        ("crew", text(&resolved.crew), sources.crew),
        ("mode", text(&resolved.mode), sources.mode),
        (
            "min_pass",
            resolved.min_pass.unwrap_or(0).to_string(),
            sources.min_pass,
        ),
        (
            "timeout_secs",
            resolved.timeout.to_string(),
            sources.timeout,
        ),
        ("enabled", resolved.enabled.to_string(), sources.enabled),
    ];
    let mut out = String::from("internal_model:\n");
    for (field, value, source) in lines {
        out.push_str(&format!("  {field} = {value} ({})\n", source.label()));
    }
    out.trim_end().to_string()
}

fn resolved_member_json(row: &crate::domain::crews::ResolvedCrewMember) -> serde_json::Value {
    let mut body = serde_json::json!({
        "position": row.member.position,
        "platform": row.member.platform,
        "platform_source": row.platform_source.as_str(),
        "model": row.member.model,
        "model_source": row.model_source.as_str(),
        "timeout_minutes": row.member.timeout_minutes,
        "timeout_minutes_source": row.timeout_minutes_source.as_str(),
        "infra_retry_limit": row.member.infra_retry_limit,
        "infra_retry_limit_source": row.infra_retry_limit_source.as_str(),
        "infra_crash_max_seconds": row.member.infra_crash_max_seconds,
        "infra_crash_max_seconds_source": row.infra_crash_max_seconds_source.as_str(),
        "infra_backoff_seconds": row.member.infra_backoff_seconds,
        "infra_backoff_seconds_source": row.infra_backoff_seconds_source.as_str(),
        "added_by_override": row.added_by_override,
    });
    if let Some(model_ref) = row.member.model_ref.as_deref() {
        body["model_ref"] = serde_json::json!(model_ref);
    }
    body
}

fn with_includes_suffix(includes: &[String]) -> String {
    if includes.is_empty() {
        String::new()
    } else {
        format!(" and includes ({})", includes.join(", "))
    }
}
