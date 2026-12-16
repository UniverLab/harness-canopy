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
}

fn with_includes_suffix(includes: &[String]) -> String {
    if includes.is_empty() {
        String::new()
    } else {
        format!(" and includes ({})", includes.join(", "))
    }
}
