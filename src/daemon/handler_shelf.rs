//! MCP handler tools split out of `daemon::handler` (session shelf tools):
//! `session_send_file` (agent → shelf), `session_list_files` and
//! `session_read_file` (agent → shelf reads). Remote users reach the same
//! shelf through the `shelf_put_*` protocol frames.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::daemon::handler::{OptionalExtension, TaskTriggerHandler};
use crate::daemon::handler_alias::with_deprecation;
use crate::daemon::helpers::error_result;
use crate::daemon::params::*;
use crate::daemon::params_extract::Parameters;
use crate::db::Database;
use crate::sessions::shelf::{MAX_CAPTION_CHARS, MAX_PATHS_PER_CALL};
use axum::http::request::Parts;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::tool;
use rmcp::tool_router;
use rmcp::ErrorData as McpError;

#[tool_router(router = tool_router_shelf, vis = "pub(crate)")]
impl TaskTriggerHandler {
    /// Copy files onto the session shelf (FR2).
    #[tool(
        name = "session_send_file",
        description = "Deprecated alias: use `shelf` with action `send` instead. Copy files onto the session shelf — the session's file tray, surfaced live to its TUI over `/sessions/ws`. Pass 1 to 10 absolute paths per call; any file type is accepted (content sniffing only decides how it is displayed) and each file is at most 20 MiB. Only files inside the calling session's workdir, the target session's workdir when `session_id` names a resolvable session, or the shelf directory are accepted (a caller with no session and no explicit target may only send from the shelf directory); anything else is refused with code `forbidden`. Omit `session_id` to shelve under your own session; a caller with no session shelves on the host shelf. One bad path never blocks the others: the result lists `items` (`file_id`, `name`, `mime`, `size`) and per-path `errors` (`path`, `code`, `message`), with codes `not_found`, `not_a_file`, `too_large`, `forbidden`, `io`."
    )]
    pub(crate) async fn session_send_file(
        &self,
        Parameters(params): Parameters<SessionSendFileParams>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let result = self.session_send_file_impl(params, parts).await?;
        Ok(with_deprecation(
            result,
            "session_send_file",
            "`shelf` with action `send`",
        ))
    }

    pub(crate) async fn session_send_file_impl(
        &self,
        params: SessionSendFileParams,
        parts: Option<Parts>,
    ) -> Result<CallToolResult, McpError> {
        self.record_harness_id(parts.as_ref());

        if let Err(refusal) = validate_send_params(&params) {
            return Ok(refusal);
        }

        // ── Session resolution (FR2): an explicit id wins, else the
        // session this caller runs in (header/env identity mapped to its
        // session row — a mapping failure falls through), else the host
        // shelf (`None`). The `from` label is the *sender's* session name
        // (FR1): the caller's own session, even when `session_id` names
        // another shelf; `host` when the caller has no session. ─────────
        let caller_session = self
            .resolve_sync_agent_id(parts.as_ref())
            .ok()
            .and_then(|id| self.db.get_hookable_session(&id).ok().flatten());
        let explicit_session_id: Option<String> = params
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let session_id: Option<String> = explicit_session_id
            .clone()
            .or_else(|| caller_session.as_ref().map(|s| s.id.clone()));
        let from_label = caller_session
            .as_ref()
            .map(|s| s.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "host".to_string());

        // ── F-01 confinement roots: the canonical form of the caller's
        // own session workdir (even when `session_id` names another
        // shelf) plus the canonical form of the explicit target session's
        // workdir when `session_id` names a resolvable session, plus the
        // canonical shelf directory; a caller with no session row and no
        // explicit target has the shelf directory only. A root whose
        // canonical form does not resolve still contributes its raw form,
        // so a missing path inside it reaches `insert` (`not_found`)
        // instead of looking forbidden. An unresolvable explicit id adds
        // no root (fail closed). ─────────────────────────────────────
        let mut allowed_roots: Vec<PathBuf> = Vec::new();
        if let Some(session) = caller_session.as_ref() {
            let workdir = PathBuf::from(&session.working_dir);
            match std::fs::canonicalize(&workdir) {
                Ok(canonical) => allowed_roots.push(canonical),
                Err(_) => allowed_roots.push(workdir),
            }
        }
        if let Some(explicit) = explicit_session_id.as_deref() {
            if let Ok(Some(target)) = self.db.get_hookable_session(explicit) {
                let workdir = PathBuf::from(&target.working_dir);
                match std::fs::canonicalize(&workdir) {
                    Ok(canonical) => allowed_roots.push(canonical),
                    Err(_) => allowed_roots.push(workdir),
                }
            }
        }
        let data_dir = crate::ensure_data_dir().unwrap_or_else(|_| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".canopy")
        });
        let shelf_dir = data_dir.join("shelf");
        match std::fs::canonicalize(&shelf_dir) {
            Ok(canonical) => allowed_roots.push(canonical),
            Err(_) => allowed_roots.push(shelf_dir),
        }

        // ── Per-path inserts: file IO up to 20 MiB per file, off the
        // async runtime. One bad path is an entry in `errors`, never a
        // tool error and never a block on the other paths. ───────────
        let shelf = Arc::clone(&self.shelf);
        let paths = params.paths.clone();
        let caption = params.caption.clone();
        let (items, errors) = tokio::task::spawn_blocking(move || {
            let mut items = Vec::new();
            let mut errors = Vec::new();
            for path in paths {
                let src = PathBuf::from(&path);
                if let Err(confined) = crate::sessions::confine(&src, &allowed_roots, &data_dir) {
                    errors.push(serde_json::json!({
                        "path": path,
                        "code": confined.code,
                        "message": confined.message,
                    }));
                    continue;
                }
                match shelf.insert(&src, session_id.as_deref(), caption.as_deref(), &from_label) {
                    Ok(item) => items.push(serde_json::json!({
                        "file_id": item.file_id,
                        "name": item.name,
                        "mime": item.mime,
                        "size": item.size,
                    })),
                    Err(e) => errors.push(serde_json::json!({
                        "path": path,
                        "code": e.code,
                        "message": e.message,
                    })),
                }
            }
            (items, errors)
        })
        .await
        .map_err(|e| McpError::internal_error(e.to_string(), None))?;

        let out = serde_json::json!({ "items": items, "errors": errors });
        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()),
        )]))
    }

    /// List one session shelf with `origin`, which the wire `shelf` frame
    /// omits.
    #[tool(
        name = "session_list_files",
        description = "Deprecated alias: use `shelf` with action `list` instead. List one session shelf, newest first. Each item carries `file_id`, `name`, `size`, `mime`, `origin` (`agent` when an agent sent it, `user` when a remote user uploaded it) and `created_at`. Omit `session_id` to list your own session's shelf; a caller with no session lists the host shelf."
    )]
    pub(crate) async fn session_list_files(
        &self,
        Parameters(params): Parameters<SessionListFilesParams>,
        OptionalExtension(parts): OptionalExtension<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let result = self.session_list_files_impl(params, parts).await?;
        Ok(with_deprecation(
            result,
            "session_list_files",
            "`shelf` with action `list`",
        ))
    }

    pub(crate) async fn session_list_files_impl(
        &self,
        params: SessionListFilesParams,
        parts: Option<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let session_id = params
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                self.resolve_sync_agent_id(parts.as_ref())
                    .ok()
                    .and_then(|id| self.db.get_hookable_session(&id).ok().flatten())
                    .map(|session| session.id)
            });
        let shelf = Arc::clone(&self.shelf);
        let db = Arc::clone(&self.db);
        let rows = tokio::task::spawn_blocking(move || shelf.list_rows(session_id.as_deref()))
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let items: Vec<serde_json::Value> = rows
            .into_iter()
            .map(|row| {
                let (seen_at, comment_count, decision) = db
                    .shelf_review_meta(&row.file_id)
                    .unwrap_or((None, 0, None));
                let mut item = serde_json::json!({
                    "file_id": row.file_id,
                    "name": row.name,
                    "size": row.size,
                    "mime": row.mime,
                    "origin": row.origin,
                    "created_at": row.created_at,
                    "seen": seen_at.is_some(),
                    "seen_at": seen_at,
                    "comment_count": comment_count,
                    "decision": decision,
                });
                if self.shelf.size_damaged(&row.file_id, row.size) {
                    item["damaged"] = serde_json::Value::Bool(true);
                }
                item
            })
            .collect();
        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&serde_json::json!({ "items": items }))
                .unwrap_or_else(|_| "{\"items\":[]}".to_string()),
        )]))
    }

    /// The caller's session id: the sync identity mapped to its session
    /// row, or `None` for a caller with no session (the host shelf). The
    /// same resolution `session_list_files_impl` uses.
    fn caller_session_id(&self, parts: Option<&Parts>) -> Option<String> {
        self.resolve_sync_agent_id(parts)
            .ok()
            .and_then(|id| self.db.get_hookable_session(&id).ok().flatten())
            .map(|session| session.id)
    }

    /// Delete one file of the caller's own session: the same
    /// `ShelfStore::delete` path the TUI and Remote delete use (row, bytes
    /// and link dropped, `ShelfRemoved` broadcast). A file of another
    /// session — or of the host shelf when the caller has a session — is
    /// refused and left intact.
    pub(crate) async fn session_delete_file_impl(
        &self,
        params: SessionDeleteFileParams,
        parts: Option<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let file_id = params.file_id.trim().to_string();
        let Some(row) = self.shelf.get(&file_id) else {
            return Ok(error_result(&format!("no shelf file '{file_id}'")));
        };
        let caller = self.caller_session_id(parts.as_ref());
        if row.session_id.as_deref() != caller.as_deref() {
            return Ok(error_result(&format!(
                "shelf file '{file_id}' belongs to another session"
            )));
        }
        let shelf = Arc::clone(&self.shelf);
        let id_for_delete = file_id.clone();
        let deleted = tokio::task::spawn_blocking(move || shelf.delete(&id_for_delete))
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        if !deleted {
            return Ok(error_result(&format!("no shelf file '{file_id}'")));
        }
        let out = serde_json::json!({ "deleted": true, "file_id": file_id });
        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()),
        )]))
    }

    /// Read the owner's review of sent files, when the owner asks: with a
    /// file id, with a session, or with neither for every file the calling
    /// session sent. Only the owner's surfaces write the review, so every
    /// comment and decision in the answer says `by: owner`, with its time
    /// and origin (the hub or the paired device's label). `new_only`
    /// returns only what the calling session has not read yet; what the
    /// sending session reads this way is taken out of its pending message,
    /// and a message left empty is not sent.
    pub(crate) async fn session_shelf_feedback_impl(
        &self,
        params: SessionShelfFeedbackParams,
        parts: Option<Parts>,
    ) -> Result<CallToolResult, McpError> {
        let caller = self.caller_session_id(parts.as_ref());
        let file_id = params
            .file_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        let session_id = params
            .session_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        let new_only = params.new_only.unwrap_or(false);
        let shelf = Arc::clone(&self.shelf);
        let db = Arc::clone(&self.db);
        let reader = caller.clone().unwrap_or_else(|| "host".to_string());
        let out = tokio::task::spawn_blocking(move || {
            let rows = if let Some(file_id) = file_id.as_deref() {
                match shelf.get(file_id) {
                    Some(row) => vec![row],
                    None => anyhow::bail!("no shelf file '{file_id}'"),
                }
            } else {
                let target = session_id.as_deref().or(caller.as_deref());
                shelf.list_rows(target)
            };
            let mut files = Vec::new();
            for row in &rows {
                files.push(feedback_file_json(
                    &db,
                    &reader,
                    caller.as_deref(),
                    row,
                    new_only,
                ));
            }
            Ok::<_, anyhow::Error>(serde_json::json!({ "files": files }))
        })
        .await
        .map_err(|e| McpError::internal_error(e.to_string(), None))?
        .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()),
        )]))
    }

    /// Read one shelf file: text when the bytes are valid UTF-8, base64
    /// otherwise. Binary reads are capped at 1 MiB (`truncated:true` past
    /// it).
    #[tool(
        name = "session_read_file",
        description = "Deprecated alias: use `shelf` with action `read` instead. Read one shelf file by `file_id`. Returns `file_id`, `name`, `mime`, `size`, `enc` (`text` or `b64`), `content` and `truncated`. Text files come back as UTF-8 text; binary files come back as base64 capped at 1 MiB, with `truncated:true` when the file is larger."
    )]
    pub(crate) async fn session_read_file(
        &self,
        Parameters(params): Parameters<SessionReadFileParams>,
    ) -> Result<CallToolResult, McpError> {
        let result = self.session_read_file_impl(params).await?;
        Ok(with_deprecation(
            result,
            "session_read_file",
            "`shelf` with action `read`",
        ))
    }

    pub(crate) async fn session_read_file_impl(
        &self,
        params: SessionReadFileParams,
    ) -> Result<CallToolResult, McpError> {
        let Some(row) = self.shelf.get(params.file_id.trim()) else {
            return Ok(error_result(&format!(
                "no shelf file '{}'",
                params.file_id.trim()
            )));
        };
        let shelf = Arc::clone(&self.shelf);
        let file_id = row.file_id.clone();
        let bytes = tokio::task::spawn_blocking(move || shelf.read_file_checked(&file_id))
            .await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(crate::sessions::shelf::review::ShelfReadError::Missing) => {
                return Err(McpError::internal_error(
                    format!("shelf file '{}' has no bytes on disk", row.file_id),
                    None,
                ));
            }
            Err(crate::sessions::shelf::review::ShelfReadError::Damaged { expected, actual }) => {
                return Ok(error_result(&format!(
                    "shelf file '{}' is damaged (code: damaged): expected {expected} bytes, found {actual}",
                    row.file_id
                )));
            }
            Err(crate::sessions::shelf::review::ShelfReadError::Io(message)) => {
                return Err(McpError::internal_error(
                    format!("shelf file '{}' read failed: {message}", row.file_id),
                    None,
                ));
            }
        };
        const CAP: usize = 1024 * 1024;
        let truncated = bytes.len() > CAP;
        // The encoding is decided by the whole file, not the capped prefix:
        // deciding from the prefix would mislabel a text file as binary
        // whenever the cap splits a multi-byte character. Text truncates at
        // a character boundary; binary truncates at the raw byte cap.
        let (enc, content) = match std::str::from_utf8(&bytes) {
            Ok(text) => {
                let mut end = text.len().min(CAP);
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                ("text", text[..end].to_string())
            }
            Err(_) => {
                use base64::Engine as _;
                (
                    "b64",
                    base64::engine::general_purpose::STANDARD
                        .encode(&bytes[..bytes.len().min(CAP)]),
                )
            }
        };
        let out = serde_json::json!({
            "file_id": row.file_id,
            "name": row.name,
            "mime": row.mime,
            "size": row.size,
            "enc": enc,
            "content": content,
            "truncated": truncated,
        });
        Ok(CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()),
        )]))
    }
}

/// One file's share of a `shelf` `feedback` answer: the seen time, the
/// decision and the comments with their times, origins and `by: owner`.
/// Reading advances the reader's cursor, and what the sending session
/// reads is taken out of its own pending message.
pub(crate) fn feedback_file_json(
    db: &Database,
    reader: &str,
    caller: Option<&str>,
    row: &crate::db::shelf::ShelfRow,
    new_only: bool,
) -> serde_json::Value {
    let (last_comment_id, last_decision_at) = db
        .shelf_feedback_cursor(reader, &row.file_id)
        .unwrap_or((0, None));
    let comments = db.list_shelf_comments(&row.file_id).unwrap_or_default();
    let visible: Vec<_> = comments
        .iter()
        .filter(|c| !new_only || c.id > last_comment_id)
        .map(feedback_comment_json)
        .collect();
    let decision_meta = db.shelf_decision_meta(&row.file_id).unwrap_or(None);
    let unread_decision = decision_meta.as_ref().is_some_and(|meta| {
        !new_only || last_decision_at.as_deref() != Some(meta.decided_at.as_str())
    });
    let decision = decision_meta
        .as_ref()
        .filter(|_| unread_decision)
        .map(|meta| {
            serde_json::json!({
                "decision": meta.decision,
                "decided_at": meta.decided_at,
                "by": "owner",
                "origin": meta.origin,
            })
        });
    let max_comment_id = comments
        .iter()
        .map(|c| c.id)
        .max()
        .unwrap_or(last_comment_id);
    let decided_at = decision_meta.as_ref().map(|m| m.decided_at.clone());
    let read_until = decided_at.as_deref().or(last_decision_at.as_deref());
    let _ = db.set_shelf_feedback_cursor(
        reader,
        &row.file_id,
        max_comment_id.max(last_comment_id),
        read_until,
    );
    if row.session_id.as_deref() == caller {
        if let Some(session) = row.session_id.as_deref() {
            crate::sessions::shelf_feedback::trim_read_events(
                db,
                session,
                &row.file_id,
                max_comment_id.max(last_comment_id),
                read_until,
                decision_meta
                    .as_ref()
                    .map(|m| (m.decision.as_str(), m.decided_at.as_str())),
            );
        }
    }
    serde_json::json!({
        "file_id": row.file_id,
        "name": row.name,
        "sha256": row.sha256,
        "seen_at": db.shelf_seen_at(&row.file_id).unwrap_or(None),
        "decision": decision,
        "comments": visible,
    })
}

/// One comment as `feedback` carries it: `by: owner`, with its time and
/// origin (the hub or the paired device's label).
pub(crate) fn feedback_comment_json(comment: &crate::db::shelf::ShelfComment) -> serde_json::Value {
    serde_json::json!({
        "id": comment.id,
        "body": comment.body,
        "media_sec": comment.media_sec,
        "created_at": comment.created_at,
        "by": "owner",
        "origin": comment.origin,
    })
}

/// Whole-call input checks for `shelf` send: the path count, absolute paths
/// and the caption length. A refusal rejects the whole call.
fn validate_send_params(params: &SessionSendFileParams) -> Result<(), CallToolResult> {
    if params.paths.is_empty() || params.paths.len() > MAX_PATHS_PER_CALL {
        return Err(error_result(&format!(
            "Pass between 1 and {MAX_PATHS_PER_CALL} `paths`."
        )));
    }
    for path in &params.paths {
        if !Path::new(path).is_absolute() {
            return Err(error_result(&format!(
                "Path '{path}' is not absolute: pass absolute file paths."
            )));
        }
    }
    if let Some(caption) = params.caption.as_deref() {
        if caption.trim().chars().count() > MAX_CAPTION_CHARS {
            return Err(error_result(&format!(
                "`caption` is at most {MAX_CAPTION_CHARS} characters."
            )));
        }
    }
    Ok(())
}
