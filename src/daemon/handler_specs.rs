//! MCP handler tools split out of `daemon::handler` (spec tools).
//! Moved verbatim; tool names, schemas, and behaviour unchanged.

use crate::daemon::handler::{TaskTriggerHandler, SPEC_LIST_DEFAULT_LIMIT};
use crate::daemon::handler_formatting::{
    build_id_result, build_spec_update_response, internal_error,
};
use crate::daemon::handler_specs_helpers::{
    effective_spec_review_for_graph, mark_spec_dirty_for_effective_review, normalize_spec_intent,
    spec_create_result, spec_review_enabled, spec_summary_json, validate_at_least_one_bool,
};
use crate::daemon::handler_validate::{
    resolve_prefix_or_error, validate_non_empty, validate_position_conflict,
    validate_spec_deletable, validate_spec_exists, validate_spec_set_status_target,
    validate_spec_status, validate_spec_workdir,
};
use crate::daemon::helpers::{error_result, success_result};
use crate::daemon::params::*;
use crate::db::Database;
use crate::domain::graphs::{
    validate_spec_description_template, GraphSpec, GraphSpecStatus, SpecAdminStatusOutcome,
};
use crate::domain::spec_type::{check_subject, resolve_spec_naming, SpecNaming};
use crate::domain::specs::{extract_spec_section, SpecSection, SpecSectionResult};
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::ErrorData as McpError;

impl TaskTriggerHandler {
    pub(crate) async fn graph_add_spec_impl(
        &self,
        params: GraphAddSpecParams,
        parts: Option<&axum::http::request::Parts>,
    ) -> Result<CallToolResult, McpError> {
        let name = params.name.trim();
        if let Err(e) = validate_non_empty(name, "Graph spec name") {
            return Ok(error_result(&e));
        }
        let graph_resolved = resolve_prefix_or_error(
            &self.db,
            params.graph_id.trim(),
            Database::resolve_graph_id_by_prefix,
            "graph",
        );
        let Ok(Some(graph)) = self.db.get_graph(&match graph_resolved {
            Ok(id) => id,
            Err(e) => return Ok(e),
        }) else {
            return Ok(error_result(&format!(
                "Graph '{}' not found.",
                params.graph_id.trim()
            )));
        };
        let graph_id = graph.id.clone();
        // SPECCODE: a conventional title (`fix(tui): ...`) without an explicit
        // type is parsed — type and scope come from the title, the name is
        // stored as the subject alone; explicit type/scope beat the title.
        let naming = resolve_spec_naming(params.spec_type, params.spec_scope, name);
        // Every stored subject obeys the shared subject rule (a name that
        // carries a header on a typed spec is refused either way).
        if let Err(error) = check_subject(naming.spec_type, &naming.name) {
            return Ok(error_result(&error));
        }
        if graph.require_spec_type && naming.spec_type.is_none() {
            return Ok(error_result(&format!(
                "Spec '{}' has no type: graph '{}' requires a spec type (one of feat, fix, \
                 docs, style, refactor, perf, test, build, ci, chore, revert) before it can \
                 accept specs or run, so check nodes get a deterministic commit message.",
                naming.name, graph.name
            )));
        }
        // SPECCODE: the code counts against the graph's workdir and is never settable by callers.
        let code = match &naming.spec_type {
            Some(spec_type) => Some(
                self.db
                    .next_spec_code(&graph.workdir, *spec_type)
                    .map_err(internal_error)?,
            ),
            None => None,
        };

        if self
            .db
            .list_graph_specs(&graph_id)
            .map_err(internal_error)?
            .iter()
            .any(|spec| spec.position == params.position)
        {
            return Ok(error_result(&format!(
                "Graph '{graph_id}' already has a spec at position {}.",
                params.position
            )));
        }
        let Some(description) = params.description.as_deref().map(str::trim) else {
            return Ok(error_result(
                "Graph spec description is required and must follow the minimum template.",
            ));
        };
        if let Err(error) = validate_spec_description_template(description) {
            return Ok(error_result(&error));
        }

        let review_enabled = effective_spec_review_for_graph(&self.db, Some(&graph_id))?;
        let created_by_session = self.resolve_sync_agent_id(parts).ok();
        let spec = Self::build_attached_spec(AttachedSpecInputs {
            naming: &naming,
            graph_id,
            description,
            position: params.position,
            parallelizable: params.parallelizable,
            code,
            review_enabled,
            created_by_session,
        });

        self.db.insert_graph_spec(&spec).map_err(internal_error)?;
        if review_enabled {
            crate::graph_engine::spec_review::wake_spec_review_worker();
        }

        Ok(build_id_result(&spec.id, "spec_id"))
    }

    /// Build the graph-bound spec row for `graph_add_spec_impl`: a pending
    /// spec queued for review (or pre-approved while review is off),
    /// attributed to the session that attached it.
    fn build_attached_spec(inputs: AttachedSpecInputs<'_>) -> GraphSpec {
        GraphSpec {
            intent: None,
            id: uuid::Uuid::new_v4().to_string(),
            graph_id: Some(inputs.graph_id),
            name: inputs.naming.name.clone(),
            description: Some(inputs.description.to_string()),
            position: inputs.position,
            parallelizable: inputs.parallelizable,
            status: GraphSpecStatus::Pending,
            started_at: None,
            completed_at: None,
            spec_start_head: None,
            spec_start_dirty: None,
            spec_end_dirty: None,
            spec_end_dirty_paths: None,
            spec_committed_head: None,
            workdir: None,
            completed_via: None,
            completed_via_reason: None,
            completed_via_at: None,
            spec_type: inputs.naming.spec_type,
            spec_scope: inputs.naming.scope.clone(),
            spec_code: inputs.code,
            review_state: if inputs.review_enabled {
                crate::domain::graphs::SpecReviewState::Unreviewed
            } else {
                crate::domain::graphs::SpecReviewState::Approved
            },
            review_findings: None,
            created_by_session: inputs.created_by_session,
        }
    }

    pub(crate) async fn graph_update_spec_impl(
        &self,
        params: GraphUpdateSpecParams,
        parts: Option<&axum::http::request::Parts>,
    ) -> Result<CallToolResult, McpError> {
        let spec_id = match resolve_prefix_or_error(
            &self.db,
            params.spec_id.trim(),
            |db, id| db.resolve_spec_id_by_prefix(id, None),
            "spec",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        let spec = match validate_spec_exists(&self.db, &spec_id) {
            Ok(spec) => spec,
            Err(e) => return Ok(error_result(&e)),
        };

        let name = match params.name.as_deref().map(str::trim) {
            Some("") => return Ok(error_result("Graph spec name must not be empty.")),
            Some(value) => Some(value),
            None => None,
        };
        let description = match params.description.as_deref().map(str::trim) {
            Some("") => {
                return Ok(error_result(
                    "Graph spec description must not be empty and must follow the template.",
                ))
            }
            Some(value) => {
                if let Err(error) = validate_spec_description_template(value) {
                    return Ok(error_result(&error));
                }
                Some(value)
            }
            None => None,
        };

        if let Some(position) = params.position {
            if let Err(e) =
                validate_position_conflict(&self.db, spec.graph_id.as_deref(), &spec_id, position)
            {
                return Ok(error_result(&e));
            }
        }

        // SPECCODE: a conventional title in `name` is parsed exactly like
        // the other surfaces; the stored name is the subject alone; a type
        // change through the name never re-codes a coded spec.
        let store_name = match Self::apply_graph_spec_naming(
            &self.db,
            &spec_id,
            &spec,
            name,
            params.spec_type,
            &params.spec_scope,
        ) {
            Ok(Ok(store_name)) => store_name,
            Ok(Err(e)) => return Ok(e),
            Err(e) => return Err(e),
        };

        if let Err(e) = validate_at_least_one_bool(
            &[
                name.is_some(),
                description.is_some(),
                params.position.is_some(),
                params.parallelizable.is_some(),
                params.spec_type.is_some(),
                params.spec_scope.is_some(),
            ],
            "graph_edit",
        ) {
            return Ok(error_result(&e));
        }

        self.db
            .update_graph_spec_details(
                &spec_id,
                store_name.as_deref(),
                description,
                params.position,
                params.parallelizable,
            )
            .map_err(internal_error)?;
        // Every successful update re-attributes the spec to its caller (NULL
        // without a session), mirroring `spec_edit update`; the re-review
        // below stays content-gated so position-only tweaks never reset it.
        let created_by_session = self.resolve_sync_agent_id(parts).ok();
        self.db
            .set_graph_spec_created_by_session(&spec_id, created_by_session.as_deref())
            .map_err(internal_error)?;
        if store_name.is_some() || description.is_some() {
            let effective = effective_spec_review_for_graph(&self.db, spec.graph_id.as_deref())?;
            mark_spec_dirty_for_effective_review(&self.db, &spec_id, effective)?;
        }

        Ok(build_spec_update_response(&spec_id))
    }
}

/// The validated `graph_add_spec_impl` row inputs, borrowed where possible.
struct AttachedSpecInputs<'a> {
    naming: &'a SpecNaming,
    graph_id: String,
    description: &'a str,
    position: i64,
    parallelizable: bool,
    code: Option<String>,
    review_enabled: bool,
    created_by_session: Option<String>,
}

impl TaskTriggerHandler {
    /// SPECCODE: resolve a `graph_edit update_spec` name through the shared
    /// conventional-title parse, validate the stored subject, and write a
    /// newly-assigned type/scope/code. Returns the subject to store (`None`
    /// when no name was given). A name carrying a header on a typed spec is
    /// refused; an already-coded spec keeps its code on a type change.
    fn apply_graph_spec_naming(
        db: &Database,
        spec_id: &str,
        spec: &GraphSpec,
        name: Option<&str>,
        explicit_type: Option<crate::domain::graphs::SpecType>,
        explicit_scope: &Option<String>,
    ) -> Result<Result<Option<String>, CallToolResult>, McpError> {
        let naming =
            name.map(|raw| resolve_spec_naming(explicit_type, explicit_scope.clone(), raw));
        let effective_type = naming
            .as_ref()
            .and_then(|naming| naming.spec_type)
            .or(explicit_type)
            .or(spec.spec_type);
        let effective_scope = match explicit_scope {
            Some(scope) => Some(scope.clone()),
            None => naming
                .as_ref()
                .and_then(|naming| naming.scope.clone())
                .or_else(|| spec.spec_scope.clone()),
        };
        let effective_name: &str = naming
            .as_ref()
            .map(|naming| naming.name.as_str())
            .or(name)
            .unwrap_or(&spec.name);
        if let Err(error) = check_subject(effective_type, effective_name) {
            return Ok(Err(error_result(&error)));
        }
        if let Some(spec_type) = effective_type {
            if spec.spec_type.is_none() {
                let key = db.spec_code_counter_key(spec).map_err(internal_error)?;
                let code = db.next_spec_code(&key, spec_type).map_err(internal_error)?;
                db.set_graph_spec_type(spec_id, spec_type, effective_scope.as_deref(), Some(&code))
                    .map_err(internal_error)?;
            } else if effective_type != spec.spec_type || effective_scope != spec.spec_scope {
                db.set_graph_spec_type(spec_id, spec_type, effective_scope.as_deref(), None)
                    .map_err(internal_error)?;
            }
        } else if let Some(scope) = explicit_scope.as_deref().map(str::trim) {
            if let Some(existing_type) = spec.spec_type {
                db.set_graph_spec_type(spec_id, existing_type, Some(scope), None)
                    .map_err(internal_error)?;
            }
        }
        Ok(Ok(naming.map(|naming| naming.name)))
    }

    pub(crate) async fn graph_remove_spec_impl(
        &self,
        params: GraphRemoveSpecParams,
    ) -> Result<CallToolResult, McpError> {
        let graph_id = match resolve_prefix_or_error(
            &self.db,
            params.graph_id.trim(),
            Database::resolve_graph_id_by_prefix,
            "graph",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        // Fetch the graph so the spec code is resolved within the graph's
        // workdir (requirement 6: codes resolved within the graph's workdir).
        let graph = match self.db.get_graph(&graph_id) {
            Ok(Some(g)) => g,
            Ok(None) => {
                return Ok(error_result(&format!(
                    "Graph '{}' not found.",
                    params.graph_id.trim()
                )))
            }
            Err(e) => return Err(internal_error(&e)),
        };
        let spec_id = match resolve_prefix_or_error(
            &self.db,
            params.spec_id.trim(),
            |db, id| db.resolve_spec_id_by_prefix(id, Some(&graph.workdir)),
            "spec",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        self.do_graph_remove_spec(&graph_id, &spec_id).await
    }

    pub(crate) async fn spec_edit_create_impl(
        &self,
        params: SpecCreateParams,
        parts: Option<&axum::http::request::Parts>,
    ) -> Result<CallToolResult, McpError> {
        let name = params.name.trim();
        if let Err(e) = validate_non_empty(name, "Spec name") {
            return Ok(error_result(&e));
        }
        let description = params.description.trim();
        if let Err(e) = validate_non_empty(description, "Spec description") {
            return Ok(error_result(&e));
        }
        if let Err(error) = validate_spec_description_template(description) {
            return Ok(error_result(&error));
        }
        let intent = match normalize_spec_intent(params.intent.as_deref(), spec_review_enabled()?) {
            Ok(intent) => intent,
            Err(e) => return Ok(error_result(&e)),
        };
        let workdir = match params.workdir.as_deref().map(str::trim) {
            Some("") | None => None,
            Some(value) => {
                if let Err(e) = validate_spec_workdir(value) {
                    return Ok(error_result(&e));
                }
                Some(value.to_string())
            }
        };

        // SPECCODE: a conventional title (`fix(tui): ...`) without an
        // explicit type is parsed — type and scope come from the title and
        // the name is stored as the subject alone; an explicit type/scope
        // beat the title.
        let naming = resolve_spec_naming(params.spec_type, params.spec_scope, name);
        // Every stored subject obeys the shared subject rule (the header
        // check is skipped on untyped specs, which store the name verbatim).
        if let Err(error) = check_subject(naming.spec_type, &naming.name) {
            return Ok(error_result(&error));
        }
        // The code counts against the spec's own workdir tag (backlog specs
        // are not graph-bound yet), empty string when untagged.
        let code = match &naming.spec_type {
            Some(spec_type) => Some(
                self.db
                    .next_spec_code(workdir.as_deref().unwrap_or(""), *spec_type)
                    .map_err(internal_error)?,
            ),
            None => None,
        };
        let review_enabled = spec_review_enabled()?;
        let review_state = if review_enabled {
            crate::domain::graphs::SpecReviewState::Unreviewed
        } else {
            crate::domain::graphs::SpecReviewState::Approved
        };
        let created_by_session = self.resolve_sync_agent_id(parts).ok();
        let no_workdir = workdir.is_none();
        let spec = GraphSpec {
            intent,
            id: uuid::Uuid::new_v4().to_string(),
            graph_id: None,
            name: naming.name.clone(),
            description: Some(description.to_string()),
            position: 0,
            parallelizable: false,
            status: GraphSpecStatus::Pending,
            started_at: None,
            completed_at: None,
            spec_start_head: None,
            spec_start_dirty: None,
            spec_end_dirty: None,
            spec_end_dirty_paths: None,
            spec_committed_head: None,
            workdir,
            completed_via: None,
            completed_via_reason: None,
            completed_via_at: None,
            spec_type: naming.spec_type,
            spec_scope: naming.scope.clone(),
            spec_code: code,
            review_state,
            review_findings: None,
            created_by_session,
        };
        let queue_id = match params.queue_id.as_deref().map(str::trim) {
            Some(raw) if !raw.is_empty() => {
                match resolve_prefix_or_error(
                    &self.db,
                    raw,
                    Database::resolve_queue_id_by_prefix,
                    "Queue",
                ) {
                    Ok(id) => Some(id),
                    Err(e) => return Ok(e),
                }
            }
            _ => None,
        };
        self.db.insert_graph_spec(&spec).map_err(internal_error)?;
        self.finish_spec_create(&spec.id, &naming, no_workdir, review_enabled, queue_id)
            .await
    }

    /// Complete a `spec_edit create` with an optional queue target: while
    /// review is active the target is stored for the verdict to consume,
    /// while inactive the spec joins the queue now.
    async fn finish_spec_create(
        &self,
        spec_id: &str,
        naming: &SpecNaming,
        no_workdir: bool,
        review_enabled: bool,
        queue_id: Option<String>,
    ) -> Result<CallToolResult, McpError> {
        if review_enabled {
            if let Some(queue_id) = &queue_id {
                self.db
                    .set_spec_review_queue(spec_id, queue_id)
                    .map_err(internal_error)?;
            }
            crate::graph_engine::spec_review::wake_spec_review_worker();
        } else if let Some(queue_id) = &queue_id {
            let queued = self.do_queue_add_spec(queue_id, spec_id, None).await?;
            if queued.is_error == Some(true) {
                return Ok(queued);
            }
        }
        Ok(spec_create_result(spec_id, naming, no_workdir))
    }

    pub(crate) async fn spec_list_impl(
        &self,
        params: SpecListParams,
    ) -> Result<CallToolResult, McpError> {
        let status = match params.status.as_deref().map(str::trim) {
            Some(value) => match validate_spec_status(value) {
                Ok(status) => Some(status),
                Err(e) => return Ok(error_result(&e)),
            },
            None => None,
        };

        let specs: Vec<_> = self
            .db
            .list_specs(
                params.workdir.as_deref(),
                status,
                params.unassigned_only.unwrap_or(false),
                params.spec_type,
            )
            .map_err(internal_error)?
            .into_iter()
            // The blank-name row a spec-less / idea-driven run binds to its
            // graph to carry `{{spec_content}}` is engine bookkeeping, not work
            // — never a user-authored spec (`graph_edit` rejects an empty
            // name), so it must not surface here. Trimmed to match the
            // engine's bookkeeping sentinel (`is_no_spec_placeholder`).
            .filter(|s| !s.name.trim().is_empty())
            .collect();

        let include_descriptions = params.include_descriptions.unwrap_or(false);
        let limit = params
            .limit
            .unwrap_or(SPEC_LIST_DEFAULT_LIMIT)
            .clamp(1, 200) as usize;
        let offset = params.offset.unwrap_or(0) as usize;
        let total = specs.len();
        let visible: Vec<_> = specs.iter().skip(offset).take(limit).collect();
        let returned = visible.len();
        let remaining = total.saturating_sub(offset.saturating_add(returned));
        let truncated = remaining > 0;
        let omitted = remaining;

        let mut body = serde_json::json!({
            "specs": visible.iter().map(|s| spec_summary_json(s, include_descriptions)).collect::<Vec<_>>(),
            "total": total,
            "limit": limit,
            "offset": offset,
            "returned": returned,
        });
        if truncated {
            body["truncated"] = serde_json::json!(true);
            body["omitted"] = serde_json::json!(omitted);
        }

        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&body).unwrap_or_default(),
        )]))
    }

    /// The `spec` `get` action. No standalone `spec_get` tool ever existed;
    /// this is the row `spec` `list` would return for the one spec, with its
    /// full description.
    pub(crate) async fn spec_get_impl(
        &self,
        params: SpecGetParams,
    ) -> Result<CallToolResult, McpError> {
        let spec = match validate_spec_exists(&self.db, params.spec_id.trim()) {
            Ok(spec) => spec,
            Err(e) => return Ok(error_result(&e)),
        };
        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&spec_summary_json(&spec, true)).unwrap_or_default(),
        )]))
    }

    pub(crate) async fn spec_edit_set_status_impl(
        &self,
        params: SpecSetStatusParams,
    ) -> Result<CallToolResult, McpError> {
        let spec_id = match resolve_prefix_or_error(
            &self.db,
            params.spec_id.trim(),
            |db, id| db.resolve_spec_id_by_prefix(id, None),
            "spec",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        if let Err(e) = validate_spec_exists(&self.db, &spec_id) {
            return Ok(error_result(&e));
        }

        let status = match validate_spec_set_status_target(params.status.as_str()) {
            Ok(s) => s,
            Err(e) => return Ok(error_result(&e)),
        };

        let reason = params.reason.trim();
        if reason.is_empty() {
            return Ok(error_result("Reason must not be empty."));
        }

        match self.db.set_spec_admin_status(&spec_id, status, reason)
            .map_err(internal_error)? {
            SpecAdminStatusOutcome::Success => {
                Ok(success_result(&format!(
                    "Spec '{spec_id}' set to '{}' (admin): {reason}",
                    status.as_str()
                )))
            },
            SpecAdminStatusOutcome::NotFound => {
                Ok(error_result(&format!("Spec '{spec_id}' not found.")))
            },
            SpecAdminStatusOutcome::NotStandalone(graph_id) => {
                Ok(error_result(&format!(
                    "Spec '{spec_id}' is bound to graph '{graph_id}'; spec_edit set_status only \
                     administers standalone specs."
                )))
            },
            SpecAdminStatusOutcome::ActiveRun { graph_id, run_id } => {
                Ok(error_result(&format!(
                    "Spec '{spec_id}' is attached to an active run (graph '{graph_id}', run '{run_id}'); \
                     it cannot be administratively transitioned while running."
                )))
            },
        }
    }

    pub(crate) async fn spec_edit_delete_impl(
        &self,
        params: SpecDeleteParams,
    ) -> Result<CallToolResult, McpError> {
        let spec_id = match resolve_prefix_or_error(
            &self.db,
            params.spec_id.trim(),
            |db, id| db.resolve_spec_id_by_prefix(id, None),
            "spec",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        let spec = match validate_spec_exists(&self.db, &spec_id) {
            Ok(spec) => spec,
            Err(e) => return Ok(error_result(&e)),
        };
        if let Err(e) = validate_spec_deletable(&spec) {
            return Ok(error_result(&e));
        }

        self.db
            .delete_graph_spec(&spec_id)
            .map_err(internal_error)?;

        Ok(success_result(&format!("Spec '{spec_id}' deleted.")))
    }

    pub(crate) async fn spec_section_impl(
        &self,
        params: SpecSectionGetParams,
    ) -> Result<CallToolResult, McpError> {
        let spec_id = match resolve_prefix_or_error(
            &self.db,
            params.spec_id.trim(),
            |db, id| db.resolve_spec_id_by_prefix(id, None),
            "spec",
        ) {
            Ok(id) => id,
            Err(e) => return Ok(e),
        };
        let spec = match validate_spec_exists(&self.db, &spec_id) {
            Ok(spec) => spec,
            Err(e) => return Ok(error_result(&e)),
        };

        let section_name = params.section.trim();
        let Some(section) = SpecSection::from_tag(section_name) else {
            let valid = SpecSection::all()
                .iter()
                .map(|s| format!("<{}>", s.tag()))
                .collect::<Vec<_>>()
                .join(", ");
            return Ok(error_result(&format!(
                "unknown section '{}'. Valid sections: {}",
                section_name, valid
            )));
        };

        let description = spec.description.as_deref().unwrap_or("");
        match extract_spec_section(description, section) {
            Ok(SpecSectionResult::Tagged { content, present }) => {
                let body = serde_json::json!({
                    "spec_id": spec_id,
                    "section": section.tag(),
                    "content": content,
                    "present": present,
                    "needs_conversion": false,
                });
                Ok(CallToolResult::success(vec![ContentBlock::text(
                    serde_json::to_string_pretty(&body).unwrap_or_default(),
                )]))
            }
            Ok(SpecSectionResult::Legacy { content, present }) => {
                let body = serde_json::json!({
                    "spec_id": spec_id,
                    "section": section.tag(),
                    "content": content,
                    "present": present,
                    "needs_conversion": true,
                });
                Ok(CallToolResult::success(vec![ContentBlock::text(
                    serde_json::to_string_pretty(&body).unwrap_or_default(),
                )]))
            }
            Err(e) => Ok(error_result(&format!(
                "failed to extract section <{}> from spec '{}': {}",
                section.tag(),
                spec_id,
                e
            ))),
        }
    }
}
