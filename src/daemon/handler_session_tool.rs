//! The consolidated `session` and `shelf` tools.
//!
//! `session` dispatches the interactive-session actions (`list`, `open`,
//! `rename`, `set_conversation`, `screen`) and `handoff_save`; `shelf`
//! dispatches the session file tray (`send`, `list`, `read`, `delete`). Each action
//! calls the same `_impl` body its deprecated alias calls, so behaviour is
//! identical. The old names live on as hidden aliases (see `handler_alias`).

use crate::daemon::actions::{action_params, resource_action_object, ActionSpec, ToolSpec};
use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::params::*;
use crate::daemon::params_extract::Parameters;
use axum::http::request::Parts;
use rmcp::model::CallToolResult;
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;

pub(crate) static SESSION: ToolSpec = ToolSpec {
    name: "session",
    actions: &[
        ActionSpec {
            name: "list",
            required: &[],
            optional: &["session_id", "limit"],
        },
        ActionSpec {
            name: "open",
            required: &["cli", "workdir"],
            optional: &["model", "name", "prompt", "yolo", "conversation_id"],
        },
        ActionSpec {
            name: "rename",
            required: &["target", "new_name"],
            optional: &[],
        },
        ActionSpec {
            name: "set_conversation",
            required: &["target", "conversation_id"],
            optional: &[],
        },
        ActionSpec {
            name: "screen",
            required: &["session"],
            optional: &[],
        },
        ActionSpec {
            name: "handoff_save",
            required: &[
                "goal",
                "state",
                "running_work",
                "report_back",
                "rules",
                "steps",
            ],
            optional: &[
                "at",
                "in_seconds",
                "target_session_id",
                "target_session_name",
                "transfer_graph_hooks",
            ],
        },
    ],
};

resource_action_object!(
    SessionObject,
    SESSION,
    [
        ("list", SessionListParams),
        ("open", SessionOpenParams),
        ("rename", SessionRenameParams),
        ("set_conversation", SessionSetConversationParams),
        ("screen", SessionScreenParams),
        ("handoff_save", HandoffSaveParams),
    ]
);

pub(crate) static SHELF: ToolSpec = ToolSpec {
    name: "shelf",
    actions: &[
        ActionSpec {
            name: "send",
            required: &["paths"],
            optional: &["caption", "session_id"],
        },
        ActionSpec {
            name: "list",
            required: &[],
            optional: &["session_id"],
        },
        ActionSpec {
            name: "read",
            required: &["file_id"],
            optional: &[],
        },
        ActionSpec {
            name: "delete",
            required: &["file_id"],
            optional: &[],
        },
        ActionSpec {
            name: "seen",
            required: &["file_id"],
            optional: &[],
        },
        ActionSpec {
            name: "comment",
            required: &["file_id", "body"],
            optional: &["media_sec"],
        },
        ActionSpec {
            name: "decide",
            required: &["file_id"],
            optional: &["decision"],
        },
    ],
};

resource_action_object!(
    ShelfObject,
    SHELF,
    [
        ("send", SessionSendFileParams),
        ("list", SessionListFilesParams),
        ("read", SessionReadFileParams),
        ("delete", SessionDeleteFileParams),
        ("seen", SessionShelfSeenParams),
        ("comment", SessionShelfCommentParams),
        ("decide", SessionShelfDecideParams),
    ]
);

#[tool_router(router = tool_router_session_tool, vis = "pub(crate)")]
impl TaskTriggerHandler {
    #[tool(
        name = "session",
        description = "Work with interactive agent sessions and handoffs. Pass `action` plus the parameters listed for it. \
        Actions (required params; optional params): \
        `list` (required: none; optional: session_id, limit) — list live interactive sessions with the ids an interactive graph hook's target_session_id accepts; read-only, no session is woken. \
        `open` (required: cli, workdir; optional: model, name, prompt, yolo, conversation_id) — open a new interactive session in a workdir and return its id and name; `yolo` is refused from inside a graph node run. \
        `rename` (required: target, new_name; optional: none) — rename a live session; new_name is 1-32 chars of a-z, 0-9 or '-'. \
        `set_conversation` (required: target, conversation_id; optional: none) — set the harness conversation id of a stored session. \
        `screen` (required: session; optional: none) — read one live session's terminal screen as plain text; read-only. \
        `handoff_save` (required: goal, state, running_work, report_back, rules, steps; optional: at, in_seconds, target_session_id, target_session_name, transfer_graph_hooks) — save a handoff record and schedule its delivery; exactly one of `at` or `in_seconds`; steps is one to five ordered next steps."
    )]
    pub(crate) async fn session(
        &self,
        Parameters(params): Parameters<SessionObject>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let mut params = params.into_value();
        SessionObject::coerce(&mut params);
        let action = SESSION.validate(&params)?;
        let spec = SESSION.action(action).expect("validated action");
        match action {
            "list" => self.session_list_impl(action_params(&params, spec)?).await,
            "open" => {
                self.session_open_impl(action_params(&params, spec)?, parts)
                    .await
            }
            "rename" => {
                self.session_rename_impl(action_params(&params, spec)?)
                    .await
            }
            "set_conversation" => {
                self.session_set_conversation_impl(action_params(&params, spec)?)
                    .await
            }
            "screen" => {
                self.session_screen_impl(action_params(&params, spec)?, parts)
                    .await
            }
            "handoff_save" => {
                self.handoff_save_impl(action_params(&params, spec)?, parts.as_ref())
                    .await
            }
            _ => unreachable!("validated action"),
        }
    }

    #[tool(
        name = "shelf",
        description = "Work with the session shelf, the file tray surfaced live to the TUI. Pass `action` plus the parameters listed for it. \
        Actions (required params; optional params): \
        `send` (required: paths; optional: caption, session_id) — copy 1 to 10 absolute file paths onto the shelf; each file is at most 20 MiB; the result lists `items` and per-path `errors`. \
        `list` (required: none; optional: session_id) — list one shelf, newest first, with each item's origin. \
        `read` (required: file_id; optional: none) — read one shelf file: UTF-8 text, or base64 capped at 1 MiB with `truncated` set when larger. \
        `delete` (required: file_id; optional: none) — delete one file of your own session's shelf for good; a file id that is unknown or belongs to another session is refused. \
        `seen` (required: file_id; optional: none) — mark one shelf file as seen. \
        `comment` (required: file_id, body; optional: media_sec) — append a review comment to a shelf file. \
        `decide` (required: file_id; optional: decision) — set (`approved` or `changes`) or clear (omit `decision`) a shelf file's review decision. \
        To delete shelf files, run `canopy shelf delete <file-id>...` or `canopy shelf delete --all <session> --yes` in a terminal when the owner asks; deletion removes files for good, and `--all` needs `--yes` outside a terminal."
    )]
    pub(crate) async fn shelf(
        &self,
        Parameters(params): Parameters<ShelfObject>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let mut params = params.into_value();
        ShelfObject::coerce(&mut params);
        let action = SHELF.validate(&params)?;
        let spec = SHELF.action(action).expect("validated action");
        match action {
            "send" => {
                self.session_send_file_impl(action_params(&params, spec)?, parts)
                    .await
            }
            "list" => {
                self.session_list_files_impl(action_params(&params, spec)?, parts)
                    .await
            }
            "read" => {
                self.session_read_file_impl(action_params(&params, spec)?)
                    .await
            }
            "delete" => {
                self.session_delete_file_impl(action_params(&params, spec)?, parts)
                    .await
            }
            "seen" => {
                self.session_shelf_seen_impl(action_params(&params, spec)?)
                    .await
            }
            "comment" => {
                self.session_shelf_comment_impl(action_params(&params, spec)?)
                    .await
            }
            "decide" => {
                self.session_shelf_decide_impl(action_params(&params, spec)?)
                    .await
            }
            _ => unreachable!("validated action"),
        }
    }
}
