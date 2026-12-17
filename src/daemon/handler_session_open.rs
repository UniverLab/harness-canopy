use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::helpers::error_result;
use crate::daemon::params::*;
use crate::daemon::params_extract::Parameters;
use crate::sessions::{SessionKind, SpawnRequest};
use axum::http::request::Parts;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;

const SESSION_LIMIT: usize = 32;
const SESSION_LIMIT_MESSAGE: &str =
    "Too many live sessions (limit 32). Close one before opening another.";

#[tool_router(router = tool_router_session_open, vis = "pub(crate)")]
impl TaskTriggerHandler {
    #[tool(
        name = "session_open",
        description = "Open a new interactive agent session in a workdir and return its id and name. The session appears in the TUI like one a person opened. Pass `prompt` to give it a first task. Use `session_list` to find it later and a scheduled send to message it."
    )]
    pub(crate) async fn session_open(
        &self,
        Parameters(params): Parameters<SessionOpenParams>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let spawn = match build_open_request(params) {
            Ok(spawn) => spawn,
            Err(message) => return Ok(error_result(&message)),
        };
        let Some(hub) = self.hub.clone() else {
            return Ok(error_result(
                "Interactive sessions are not available on this daemon.",
            ));
        };
        if let Err(message) = check_session_limit(hub.list().len()) {
            return Ok(error_result(message));
        }

        let cli = spawn.cli.clone();
        let workdir = spawn.workdir.clone();
        let caller = self
            .resolve_sync_agent_id(parts.as_ref())
            .ok()
            .unwrap_or_else(|| "unknown".to_string());
        let opened = tokio::task::spawn_blocking(move || hub.spawn(&spawn)).await;
        let session = match opened {
            Ok(Ok(session)) => session,
            Ok(Err(error)) => {
                return Ok(error_result(&format!(
                    "Could not open the session: {error}"
                )))
            }
            Err(error) => {
                return Ok(error_result(&format!(
                    "Could not open the session: {error}"
                )))
            }
        };

        tracing::info!(
            "session_open: caller={} opened session={} cli={}",
            caller,
            session.id,
            cli
        );
        let first_prompt = session.first_prompt_status();
        let mut result = serde_json::json!({
            "session_id": session.id,
            "name": session.name(),
            "cli": cli,
            "workdir": workdir,
            "prompt_status": first_prompt.as_str(),
        });
        if first_prompt == crate::sessions::FirstPrompt::Pending {
            result["pending_reason"] = serde_json::json!(if session.has_startup_question() {
                "startup question on screen"
            } else {
                "harness not ready"
            });
        }
        Ok(CallToolResult::success(vec![ContentBlock::text(
            result.to_string(),
        )]))
    }
}

fn build_open_request(params: SessionOpenParams) -> Result<SpawnRequest, String> {
    let cli = params.cli.trim().to_string();
    if cli.is_empty() {
        return Err("`cli` is required.".to_string());
    }
    let workdir = params.workdir.trim().to_string();
    if workdir.is_empty() {
        return Err("`workdir` is required.".to_string());
    }

    let mut spawn = SpawnRequest {
        kind: SessionKind::Agent,
        cli,
        model: nonblank(params.model),
        workdir,
        name: nonblank(params.name),
        prompt: nonblank(params.prompt),
        interactive_args: None,
        fallback_args: None,
        model_flag: None,
        id: None,
        harness_conversation_id: None,
        accent: None,
        yolo: false,
        preserve_args: false,
    };
    crate::sessions::ws::validate_spawn_extensions(&mut spawn)?;
    Ok(spawn)
}

fn nonblank(value: Option<String>) -> Option<String> {
    value.and_then(|value| {
        let value = value.trim();
        (!value.is_empty()).then(|| value.to_string())
    })
}

fn check_session_limit(session_count: usize) -> Result<(), &'static str> {
    if session_count >= SESSION_LIMIT {
        Err(SESSION_LIMIT_MESSAGE)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(cli: &str, workdir: &str) -> SessionOpenParams {
        SessionOpenParams {
            cli: cli.to_string(),
            workdir: workdir.to_string(),
            model: None,
            name: None,
            prompt: None,
        }
    }

    fn open_error(params: SessionOpenParams) -> String {
        build_open_request(params)
            .err()
            .expect("invalid open request")
    }

    #[test]
    fn build_open_request_rejects_empty_required_fields() {
        assert_eq!(open_error(params("  ", "")), "`cli` is required.");
        assert_eq!(open_error(params("claude", "  ")), "`workdir` is required.");
    }

    #[test]
    fn build_open_request_uses_spawn_validator_for_bad_workdirs() {
        assert_eq!(
            open_error(params("claude", "relative/path")),
            "spawn: field 'workdir' must be an absolute path"
        );
        let parent = tempfile::tempdir().unwrap();
        let missing = parent.path().join("missing");
        assert_eq!(
            open_error(params("claude", &missing.to_string_lossy())),
            format!(
                "spawn: workdir '{}' does not exist or is not a directory",
                missing.display()
            )
        );
    }

    #[test]
    fn build_open_request_trims_values_and_disables_yolo() {
        let workdir = tempfile::tempdir().unwrap();
        let mut input = params(" claude ", workdir.path().to_str().unwrap());
        input.model = Some(" model ".to_string());
        input.name = Some(" named ".to_string());
        input.prompt = Some(" first task ".to_string());

        let spawn = build_open_request(input).unwrap();
        assert_eq!(spawn.kind, SessionKind::Agent);
        assert_eq!(spawn.cli, "claude");
        assert_eq!(spawn.workdir, workdir.path().to_string_lossy());
        assert_eq!(spawn.model.as_deref(), Some("model"));
        assert_eq!(spawn.name.as_deref(), Some("named"));
        assert_eq!(spawn.prompt.as_deref(), Some("first task"));
        assert_eq!(spawn.interactive_args, None);
        assert_eq!(spawn.fallback_args, None);
        assert_eq!(spawn.model_flag, None);
        assert_eq!(spawn.id, None);
        assert_eq!(spawn.harness_conversation_id, None);
        assert_eq!(spawn.accent, None);
        assert!(!spawn.yolo);
        assert!(!spawn.preserve_args);
    }

    #[test]
    fn blank_optional_values_are_absent() {
        let workdir = tempfile::tempdir().unwrap();
        let mut input = params("claude", workdir.path().to_str().unwrap());
        input.model = Some("  ".to_string());
        input.name = Some("\t".to_string());
        input.prompt = Some("\n".to_string());
        let spawn = build_open_request(input).unwrap();

        assert_eq!(spawn.model, None);
        assert_eq!(spawn.name, None);
        assert_eq!(spawn.prompt, None);
    }

    #[test]
    fn session_limit_refuses_at_32_sessions() {
        assert_eq!(check_session_limit(31), Ok(()));
        assert_eq!(
            check_session_limit(32),
            Err("Too many live sessions (limit 32). Close one before opening another.")
        );
    }
}
