//! Model-invoked handoff ("relevo"): one structured record saved and
//! delivered through the existing scheduled-delivery path in a single call.
//! Only an explicit model call reaches `handoff_save_impl` — no hook, no
//! close path and no quota path invokes it (pinned by
//! `no_automatic_handoff_trigger_in_hooks_close_or_quota` below).

use axum::http::request::Parts;
use chrono::{DateTime, Utc};
use rmcp::model::CallToolResult;
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;

use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::handler_scheduled_prompts::{validated_send_target, SendTargetFailure};
use crate::daemon::helpers::{error_result, success_result};
use crate::daemon::params::HandoffSaveParams;
use crate::daemon::params_extract::Parameters;
use crate::db::handoffs::NewHandoff;
use crate::db::scheduled_prompts::ScheduledPromptProvenance;

/// Max `goal` length in characters.
pub(crate) const HANDOFF_GOAL_MAX_CHARS: usize = 500;
/// Max length of every other handoff text field in characters.
pub(crate) const HANDOFF_FIELD_MAX_CHARS: usize = 2000;
/// A handoff carries one to five next steps.
pub(crate) const HANDOFF_STEP_MIN: usize = 1;
pub(crate) const HANDOFF_STEP_MAX: usize = 5;
/// Cap on the serialized steps array, mirroring the `steps_json` DDL `CHECK`.
pub(crate) const HANDOFF_STEPS_JSON_MAX_CHARS: usize = 40_000;

/// A handoff that passed validation, ready to store and deliver.
#[derive(Debug)]
pub(crate) struct ValidatedHandoff {
    goal: String,
    state: String,
    running_work: String,
    report_back: String,
    rules: String,
    steps: Vec<String>,
    fire_at: DateTime<Utc>,
}

fn non_empty_capped(name: &str, value: &str, max: usize) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("`{name}` must not be empty."));
    }
    if trimmed.chars().count() > max {
        return Err(format!("`{name}` is over the {max}-character cap."));
    }
    Ok(trimmed.to_string())
}

fn parse_handoff_fire_at(
    at: Option<&str>,
    in_seconds: Option<i64>,
) -> Result<DateTime<Utc>, String> {
    match (at, in_seconds) {
        (Some(_), Some(_)) => Err("Pass either `at` or `in_seconds`, not both.".to_string()),
        (None, None) => Err(
            "Provide either `at` (an ISO 8601 timestamp) or `in_seconds` (a relative delay in seconds)."
                .to_string(),
        ),
        (Some(at), None) => chrono::DateTime::parse_from_rfc3339(at)
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(|e| format!("Invalid ISO 8601 timestamp '{at}': {e}")),
        (None, Some(secs)) => {
            if secs < 0 {
                return Err("`in_seconds` must be zero or positive.".to_string());
            }
            Ok(Utc::now() + chrono::Duration::seconds(secs))
        }
    }
}

/// Validate a handoff save: every section present and capped, one to five
/// next steps, and exactly one of `at` / `in_seconds`.
pub(crate) fn validate_handoff(params: &HandoffSaveParams) -> Result<ValidatedHandoff, String> {
    let goal = non_empty_capped("goal", &params.goal, HANDOFF_GOAL_MAX_CHARS)?;
    let state = non_empty_capped("state", &params.state, HANDOFF_FIELD_MAX_CHARS)?;
    let running_work = non_empty_capped(
        "running_work",
        &params.running_work,
        HANDOFF_FIELD_MAX_CHARS,
    )?;
    let report_back =
        non_empty_capped("report_back", &params.report_back, HANDOFF_FIELD_MAX_CHARS)?;
    let rules = non_empty_capped("rules", &params.rules, HANDOFF_FIELD_MAX_CHARS)?;
    if !(HANDOFF_STEP_MIN..=HANDOFF_STEP_MAX).contains(&params.steps.len()) {
        return Err(format!(
            "`steps` must hold one to five steps, got {}.",
            params.steps.len()
        ));
    }
    let mut steps = Vec::with_capacity(params.steps.len());
    for (index, step) in params.steps.iter().enumerate() {
        steps.push(non_empty_capped(
            &format!("steps[{index}]"),
            step,
            HANDOFF_FIELD_MAX_CHARS,
        )?);
    }
    let fire_at = parse_handoff_fire_at(params.at.as_deref(), params.in_seconds)?;
    Ok(ValidatedHandoff {
        goal,
        state,
        running_work,
        report_back,
        rules,
        steps,
        fire_at,
    })
}

/// Render the saved handoff as one compact card with the five sections.
/// Structured fields only — terminal output is never replayed.
pub(crate) fn render_handoff_card(id: &str, handoff: &ValidatedHandoff) -> String {
    let steps: String = handoff
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| format!("{}. {step}\n", index + 1))
        .collect();
    format!(
        "# Handoff `{id}`\n\n## 1. Goal\n{goal}\n\n## 2. State\n{state}\n\n\
         ## 3. Running work\n{running}\n\nReport back to: {report}\n\n\
         ## 4. Rules\n{rules}\n\n## 5. Next steps\n{steps}",
        goal = handoff.goal,
        state = handoff.state,
        running = handoff.running_work,
        report = handoff.report_back,
        rules = handoff.rules,
    )
}

/// Names for a graph-hook transfer, resolved before any write: `(from, to)`
/// session names when the request asks for a transfer, `None` otherwise.
fn hook_transfer_names(
    db: &crate::db::Database,
    from_id: &str,
    to_id: &str,
    requested: Option<bool>,
) -> Result<Option<(String, String)>, String> {
    if !requested.unwrap_or(false) {
        return Ok(None);
    }
    let name_of = |id: &str| -> Result<String, String> {
        db.get_interactive_session(id)
            .map_err(|e| e.to_string())?
            .map(|session| session.name)
            .ok_or_else(|| format!("Cannot transfer graph hooks: session '{id}' is not found."))
    };
    Ok(Some((name_of(from_id)?, name_of(to_id)?)))
}

/// Retarget the hooks named by a transfer and describe each change for the
/// reply. Empty when no transfer was requested.
fn describe_hook_transfer(
    db: &crate::db::Database,
    names: Option<&(String, String)>,
) -> Result<String, McpError> {
    let Some((from, to)) = names else {
        return Ok(String::new());
    };
    let changes = if from == to {
        Vec::new()
    } else {
        db.retarget_session_name_hooks(from, to)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?
    };
    let mut text = format!(
        "\nGraph hooks transferred from '{from}' to '{to}': {}.",
        changes.len()
    );
    for change in &changes {
        text.push_str(&format!(
            "\n- graph '{}' {:?} hook #{}",
            change.graph_id, change.event, change.index
        ));
    }
    Ok(text)
}

impl TaskTriggerHandler {
    /// Save one handoff record and schedule its card delivery in a single
    /// call: validate, insert the record session-associated, then reuse the
    /// scheduled-delivery path (`validated_send_target` +
    /// `insert_scheduled_prompt`) with the card as the prompt.
    pub(crate) async fn handoff_save_impl(
        &self,
        params: HandoffSaveParams,
        parts: Option<&Parts>,
    ) -> Result<CallToolResult, McpError> {
        self.record_harness_id(parts);
        let agent_id = self.resolve_sync_agent_id(parts)?;
        let validated = match validate_handoff(&params) {
            Ok(validated) => validated,
            Err(message) => return Ok(error_result(&message)),
        };
        let target_id = params
            .target_session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let target_name = params
            .target_session_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let resolved_target = if target_id.is_none() && target_name.is_none() {
            match self
                .db
                .resolve_target_session(Some(agent_id.as_str()), None)
            {
                Ok(resolved) => resolved,
                Err(err) => return Ok(error_result(&err.to_string())),
            }
        } else {
            match self.db.resolve_target_session(target_id, target_name) {
                Ok(resolved) => resolved,
                Err(err) => return Ok(error_result(&err.to_string())),
            }
        };
        let validated_target = match validated_send_target(&self.db, resolved_target) {
            Ok(validated) => validated,
            Err(SendTargetFailure::User(message)) => return Ok(error_result(&message)),
            Err(SendTargetFailure::Internal(err)) => return Err(err),
        };
        let transfer = match hook_transfer_names(
            &self.db,
            &agent_id,
            &validated_target.id,
            params.transfer_graph_hooks,
        ) {
            Ok(names) => names,
            Err(message) => return Ok(error_result(&message)),
        };

        let handoff_id = format!("ho-{}", uuid::Uuid::new_v4());
        let steps_json = serde_json::to_string(&validated.steps)
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        if steps_json.chars().count() > HANDOFF_STEPS_JSON_MAX_CHARS {
            return Ok(error_result(
                "`steps` serialize to more than 40000 characters; shorten them.",
            ));
        }
        self.db
            .insert_handoff(&NewHandoff {
                id: &handoff_id,
                session_id: &agent_id,
                receiver_session_id: &validated_target.id,
                goal: &validated.goal,
                state: &validated.state,
                running_work: &validated.running_work,
                report_back: &validated.report_back,
                rules: &validated.rules,
                steps_json: &steps_json,
            })
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;

        let card = render_handoff_card(&handoff_id, &validated);
        let send_id = format!("ss-{}", uuid::Uuid::new_v4());
        let provenance = ScheduledPromptProvenance::agent(&agent_id);
        if let Err(e) = self.db.insert_scheduled_prompt(
            &send_id,
            &card,
            &validated_target.id,
            validated_target.workdir.as_deref(),
            validated.fire_at,
            None,
            Some(&provenance),
        ) {
            // The record insert above already committed: remove it so one
            // call never leaves a stored handoff with no delivery scheduled.
            let _ = self.db.delete_handoff(&handoff_id);
            return Err(McpError::internal_error(e.to_string(), None));
        }

        self.scheduled_prompt_notify.notify_one();
        let transfer_note = describe_hook_transfer(&self.db, transfer.as_ref())?;

        Ok(success_result(&format!(
            "Handoff '{handoff_id}' saved for session '{}' — delivery fires at {}.{transfer_note}",
            validated_target.id,
            validated.fire_at.to_rfc3339()
        )))
    }
}

#[tool_router(router = tool_router_handoff, vis = "pub(crate)")]
impl TaskTriggerHandler {
    #[tool(
        name = "handoff_save",
        description = "Deprecated alias: use `session` with action `handoff_save` instead. Save a model-invoked handoff record and schedule its delivery to a session in one call. Required: `goal` (max 500 chars), `state` (session/graph/spec/run ids plus where work stands), `running_work`, `report_back`, `rules`, `steps` (one to five next steps, in order), and exactly one of `at` (ISO 8601) or `in_seconds`. Optional: `target_session_id` or `target_session_name` (omit either to deliver to the owning session); `transfer_graph_hooks: true` retargets every interactive graph hook that names the calling session by name to the receiving session's name, and reports each hook changed (omitted or false transfers nothing). Only an explicit model call saves a handoff — nothing creates one automatically. The record stays pending until its receiver marks it received. Returns the handoff id."
    )]
    pub(crate) async fn handoff_save(
        &self,
        Parameters(params): Parameters<HandoffSaveParams>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let result = self.handoff_save_impl(params, parts.as_ref()).await?;
        Ok(crate::daemon::handler_alias::with_deprecation(
            result,
            "handoff_save",
            "`session` with action `handoff_save`",
        ))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::application::notification_service::DefaultNotificationService;
    use crate::application::notification_service::NotificationService;
    use crate::daemon::handler::HandlerDeps;
    use crate::daemon::handler::TaskTriggerHandler;
    use crate::db::Database;
    use crate::executor::Executor;
    use crate::graph_engine::GraphEngine;
    use crate::rag::ingestion::IngestionManager;
    use crate::watchers::WatcherEngine;
    use std::sync::Arc;
    use tokio::sync::Notify;

    pub(crate) fn make_handler() -> (tempfile::TempDir, Arc<Database>, TaskTriggerHandler) {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Database::new(&dir.path().join("test.db")).unwrap());
        let notif: Arc<dyn NotificationService> = Arc::new(DefaultNotificationService);
        let executor = Arc::new(Executor::new(Arc::clone(&db), Arc::clone(&notif)));
        let graph_engine = Arc::new(GraphEngine::new(Arc::clone(&db), Arc::clone(&notif)));
        let watcher_engine = Arc::new(WatcherEngine::new(
            Arc::clone(&db),
            Arc::clone(&executor),
            Arc::clone(&graph_engine),
        ));
        let ingestion = Arc::new(IngestionManager::new(
            Arc::clone(&db),
            dir.path().to_path_buf(),
        ));
        let dynamic_skills = Arc::new(crate::dynamic_skills::SkillStore::new(
            dir.path().join("skills"),
            Vec::new(),
            15,
        ));
        let handler = TaskTriggerHandler::with_deps(HandlerDeps {
            db: Arc::clone(&db),
            executor,
            watcher_engine,
            scheduler_notify: Arc::new(Notify::new()),
            scheduled_prompt_notify: Arc::new(Notify::new()),
            graph_engine,
            notification_service: notif,
            ingestion,
            dynamic_skills,
            shelf: crate::sessions::shelf::ShelfStore::for_test(&db),
            hub: None,
            held_sends: None,
            start_time: std::time::Instant::now(),
            port: 0,
        });
        (dir, db, handler)
    }

    pub(crate) fn add_session(db: &Database, id: &str, name: &str) {
        db.insert_interactive_session(
            id,
            name,
            "opencode",
            "/tmp",
            None,
            None,
            "interactive",
            None,
        )
        .unwrap();
    }

    pub(crate) fn text(result: &CallToolResult) -> String {
        result
            .content
            .iter()
            .filter_map(|b| b.as_text().map(|t| t.text.clone()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(crate) fn agent_parts(id: &str) -> axum::http::request::Parts {
        let req = axum::http::Request::builder()
            .header(crate::shared::sync_identity::CANOPY_AGENT_ID_HEADER, id)
            .body(())
            .unwrap();
        req.into_parts().0
    }

    fn valid_params() -> HandoffSaveParams {
        HandoffSaveParams {
            goal: "ship the relevo".to_string(),
            state: "session s1, graph g1, spec p1, run r1".to_string(),
            running_work: "engine work in flight".to_string(),
            report_back: "session s1".to_string(),
            rules: "no automatic triggers".to_string(),
            steps: vec!["one".to_string(), "two".to_string(), "three".to_string()],
            at: None,
            in_seconds: Some(60),
            target_session_id: None,
            target_session_name: None,
            transfer_graph_hooks: None,
        }
    }

    #[test]
    fn handoff_rejects_zero_steps() {
        let mut params = valid_params();
        params.steps.clear();
        let err = validate_handoff(&params).unwrap_err();
        assert!(err.contains("one to five"), "{err}");
        assert!(err.contains("got 0"), "{err}");
    }

    #[test]
    fn handoff_rejects_six_steps() {
        let mut params = valid_params();
        params.steps.push("six".to_string());
        params.steps.push("seven".to_string());
        params.steps.push("eight".to_string());
        let err = validate_handoff(&params).unwrap_err();
        assert!(err.contains("one to five"), "{err}");
        assert!(err.contains("got 6"), "{err}");
    }

    #[test]
    fn handoff_accepts_one_and_five_steps() {
        for count in [1, 5] {
            let mut params = valid_params();
            params.steps = vec!["step".to_string(); count];
            let validated = validate_handoff(&params).unwrap();
            assert_eq!(validated.steps.len(), count);
        }
    }

    #[test]
    fn card_numbers_every_step() {
        let mut params = valid_params();
        params.steps = vec!["alpha".to_string(), "beta".to_string()];
        let validated = validate_handoff(&params).unwrap();
        let card = render_handoff_card("ho-x", &validated);
        assert!(
            card.ends_with("## 5. Next steps\n1. alpha\n2. beta\n"),
            "{card}"
        );
    }

    fn interactive_hook(
        session_name: Option<&str>,
        session_id: Option<&str>,
    ) -> crate::domain::graphs::GraphCompletionHook {
        crate::domain::graphs::GraphCompletionHook {
            platform: None,
            crew: None,
            model: None,
            effort: None,
            prompt: Some("ping".to_string()),
            command: None,
            target_session_id: session_id.map(str::to_string),
            target_session_name: session_name.map(str::to_string),
            timeout_minutes: None,
            target_graph_id: None,
            queue_id: None,
            workdir_override: None,
            idea: None,
            spec_ids: None,
            raw: None,
        }
    }

    /// Store one graph whose OnCompleted hooks are the given list.
    fn insert_graph_with_hooks(
        db: &Database,
        hooks: Vec<crate::domain::graphs::GraphCompletionHook>,
    ) {
        let mut map = std::collections::BTreeMap::new();
        map.insert(crate::domain::graphs::GraphHookEvent::OnCompleted, hooks);
        db.insert_graph(&crate::domain::graphs::Graph {
            trigger_prompt: None,
            archived: false,
            paused_by_reconciliation: false,
            allow_dirty_start: false,
            approval_mode: crate::domain::graphs::ApprovalMode::Gate,
            infra_node_id: None,
            require_spec_type: false,
            spec_review_mode: Default::default(),
            id: "graph-1".to_string(),
            name: "Graph graph-1".to_string(),
            description: None,
            workdir: "/tmp/test".to_string(),
            status: crate::domain::graphs::GraphStatus::Draft,
            trigger: None,
            created_at: chrono::Utc::now(),
            started_at: None,
            completed_at: None,
            autorun_at: None,
            auto_continue_at: None,
            auto_continue_action: None,
            active_run_queue_id: None,
            hooks: map,
            enabled: true,
            enable_at: None,
            expires_at: None,
        })
        .unwrap();
    }

    fn hook_names(db: &Database) -> Vec<(Option<String>, Option<String>)> {
        db.get_graph("graph-1")
            .unwrap()
            .unwrap()
            .hooks
            .get(&crate::domain::graphs::GraphHookEvent::OnCompleted)
            .map(|list| {
                list.iter()
                    .map(|h| (h.target_session_name.clone(), h.target_session_id.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn handoff_transfer_retargets_only_name_matched_hooks() {
        let (_dir, db, handler) = make_handler();
        add_session(&db, "caller-1", "outgoing");
        add_session(&db, "dest-1", "incoming");
        insert_graph_with_hooks(
            &db,
            vec![
                interactive_hook(Some("outgoing"), None),
                interactive_hook(None, Some("other-id")),
                interactive_hook(Some("bystander"), None),
            ],
        );
        let parts = agent_parts("caller-1");
        let mut params = valid_params();
        params.in_seconds = Some(0);
        params.target_session_id = Some("dest-1".to_string());
        params.transfer_graph_hooks = Some(true);
        let result = handler
            .handoff_save_impl(params, Some(&parts))
            .await
            .unwrap();
        let out = text(&result);
        assert!(!result.is_error.unwrap_or(false), "{out}");
        assert!(
            out.contains("Graph hooks transferred from 'outgoing' to 'incoming': 1."),
            "{out}"
        );
        assert!(out.contains("graph 'graph-1' OnCompleted hook #0"), "{out}");
        assert_eq!(
            hook_names(&db),
            vec![
                (Some("incoming".to_string()), None),
                (None, Some("other-id".to_string())),
                (Some("bystander".to_string()), None),
            ]
        );
        assert_eq!(
            db.list_handoffs(Some("dest-1"), None).unwrap().len(),
            1,
            "the record is addressed to the receiver"
        );
    }

    #[tokio::test]
    async fn handoff_without_transfer_option_leaves_hooks_alone() {
        let (_dir, db, handler) = make_handler();
        add_session(&db, "caller-1", "outgoing");
        add_session(&db, "dest-1", "incoming");
        insert_graph_with_hooks(&db, vec![interactive_hook(Some("outgoing"), None)]);
        let parts = agent_parts("caller-1");
        let mut params = valid_params();
        params.in_seconds = Some(0);
        params.target_session_id = Some("dest-1".to_string());
        let result = handler
            .handoff_save_impl(params, Some(&parts))
            .await
            .unwrap();
        let out = text(&result);
        assert!(!result.is_error.unwrap_or(false), "{out}");
        assert!(!out.contains("transferred"), "{out}");
        assert_eq!(
            hook_names(&db),
            vec![(Some("outgoing".to_string()), None)],
            "no flag, no transfer"
        );
    }

    #[tokio::test]
    async fn handoff_rejects_steps_whose_serialized_form_overflows_the_column() {
        let (_dir, db, handler) = make_handler();
        add_session(&db, "caller-1", "caller");
        add_session(&db, "dest-1", "dest");
        let parts = agent_parts("caller-1");
        let mut params = valid_params();
        params.in_seconds = Some(0);
        params.target_session_id = Some("dest-1".to_string());
        // Control characters serialize to six chars each: five 2000-char
        // steps exceed the 40000-char steps_json bound.
        params.steps = vec!["\u{1}".repeat(2000); 5];
        let result = handler
            .handoff_save_impl(params, Some(&parts))
            .await
            .unwrap();
        let out = text(&result);
        assert!(result.is_error.unwrap_or(false), "{out}");
        assert!(out.contains("40000"), "{out}");
        assert!(db.list_handoffs(None, None).unwrap().is_empty());
    }

    #[test]
    fn handoff_rejects_missing_rules() {
        let mut params = valid_params();
        params.rules = "  ".to_string();
        let err = validate_handoff(&params).unwrap_err();
        assert!(err.contains("`rules`"), "{err}");
    }

    #[test]
    fn handoff_rejects_goal_over_500_chars() {
        let mut params = valid_params();
        params.goal = "x".repeat(501);
        let err = validate_handoff(&params).unwrap_err();
        assert!(err.contains("500"), "{err}");
    }

    #[test]
    fn handoff_accepts_goal_at_500_chars() {
        let mut params = valid_params();
        params.goal = "x".repeat(500);
        assert!(validate_handoff(&params).is_ok());
    }

    #[test]
    fn handoff_rejects_missing_timing() {
        let mut params = valid_params();
        params.in_seconds = None;
        let err = validate_handoff(&params).unwrap_err();
        assert!(err.contains("in_seconds"), "{err}");
    }

    #[tokio::test]
    async fn handoff_save_accepts_three_max_length_steps() {
        // Three 2000-char steps serialize to a ~6000-char JSON array: the
        // `steps_json` column bound must hold every input the per-step
        // handler caps accept, or this insert fails on the DDL `CHECK`.
        let (_dir, db, handler) = make_handler();
        add_session(&db, "caller-1", "caller");
        let parts = agent_parts("caller-1");
        let mut params = valid_params();
        params.in_seconds = Some(0);
        params.steps = vec!["s".to_string().repeat(2000); 3];
        let result = handler
            .handoff_save_impl(params, Some(&parts))
            .await
            .unwrap();
        let out = text(&result);
        assert!(!result.is_error.unwrap_or(false), "{out}");
        assert!(
            db.get_handoff(handoff_id_from(&out)).unwrap().is_some(),
            "max-length steps must persist"
        );
    }

    fn handoff_id_from(output: &str) -> &str {
        output
            .split('\'')
            .nth(1)
            .expect("success names the handoff id")
    }

    #[tokio::test]
    async fn handoff_save_writes_record_and_one_due_send_with_five_sections() {
        let (_dir, db, handler) = make_handler();
        add_session(&db, "caller-1", "caller");
        add_session(&db, "dest-1", "dest");
        let parts = agent_parts("caller-1");
        let mut params = valid_params();
        params.in_seconds = Some(0);
        params.target_session_id = Some("dest-1".to_string());
        let result = handler
            .handoff_save_impl(params, Some(&parts))
            .await
            .unwrap();
        let out = text(&result);
        assert!(!result.is_error.unwrap_or(false), "{out}");

        let stored = db
            .get_handoff(handoff_id_from(&out))
            .unwrap()
            .expect("handoff row must exist");
        assert_eq!(stored.goal, "ship the relevo");
        assert_eq!(stored.session_id, "caller-1");

        let due = db
            .list_due_scheduled_prompts(chrono::Utc::now() + chrono::Duration::seconds(5))
            .unwrap();
        assert_eq!(due.len(), 1, "one call schedules one delivery");
        assert_eq!(due[0].target_session_id, "dest-1");
        for section in [
            "## 1. Goal",
            "## 2. State",
            "## 3. Running work",
            "## 4. Rules",
            "## 5. Next steps",
        ] {
            assert!(due[0].prompt.contains(section), "card lacks {section}");
        }
        assert!(due[0].prompt.contains("ship the relevo"));
    }

    #[tokio::test]
    async fn handoff_send_consumes_once_and_defaults_to_owning_session() {
        let (_dir, db, handler) = make_handler();
        add_session(&db, "caller-1", "caller");
        let parts = agent_parts("caller-1");
        let mut params = valid_params();
        params.in_seconds = Some(0);
        let result = handler
            .handoff_save_impl(params, Some(&parts))
            .await
            .unwrap();
        let out = text(&result);
        assert!(!result.is_error.unwrap_or(false), "{out}");

        let due = db
            .list_due_scheduled_prompts(chrono::Utc::now() + chrono::Duration::seconds(5))
            .unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].target_session_id, "caller-1");
        assert!(db.delete_scheduled_prompt(&due[0].id).unwrap());
        assert!(!db.delete_scheduled_prompt(&due[0].id).unwrap());
        assert!(db
            .list_due_scheduled_prompts(chrono::Utc::now() + chrono::Duration::seconds(5))
            .unwrap()
            .is_empty());
    }

    /// Nothing creates a handoff on its own: the graph hooks, the session
    /// close paths and the quota path must never reference one. Only an
    /// explicit model call to `handoff_save` does.
    #[test]
    fn no_automatic_handoff_trigger_in_hooks_close_or_quota() {
        for (name, source) in [
            (
                "domain/graphs/hooks.rs",
                include_str!("../domain/graphs/hooks.rs"),
            ),
            (
                "db/session_finish.rs",
                include_str!("../db/session_finish.rs"),
            ),
            (
                "tui/app/agents/session_close.rs",
                include_str!("../tui/app/agents/session_close.rs"),
            ),
            ("daemon/cpu_quota.rs", include_str!("cpu_quota.rs")),
        ] {
            for needle in ["handoff", "Handoff"] {
                assert!(
                    !source.contains(needle),
                    "{name} must never reference a handoff ({needle}): only an explicit model call creates one"
                );
            }
        }
    }
}
