//! Answers a `tools/call` for `workspace` locally, without forwarding it to
//! the daemon's MCP surface.
//!
//! Every call names its registered project with a required `project`
//! argument (the project's path). The path is resolved through the project
//! registry, then the jail confines the file actions to that root. `exec`
//! runs only inside a live trust window or after the owner approves it.
//! Failures are tool errors (`isError: true`) that say why, so the caller
//! can act. Every call is recorded in the project's activity log.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::activity;
use super::approval::{self, Gate};
use super::edit::{apply_edit, read_range, write_atomic};
use super::exec::{self, Outcome};
use super::jail::{guarded_file, resolve_in_root, root_for_project};
use super::trust;
use crate::daemon::handler_seeds_skills::redact_secrets;
use crate::db::Database;
use crate::domain::project::Project;
use crate::remote::mcp_scope::WORKSPACE;
use crate::remote::push_notify;

/// The MCP tool name this module answers.
pub const TOOL: &str = "workspace";

/// Whether a JSON-RPC body is a `tools/call` for the `workspace` tool.
pub fn is_workspace_call(body: &Value) -> bool {
    body.get("method").and_then(Value::as_str) == Some("tools/call")
        && body.pointer("/params/name").and_then(Value::as_str) == Some(TOOL)
}

/// The `workspace` entry advertised in `tools/list` to tokens holding the
/// workspace scope. Its input schema names every argument the handler reads.
pub fn tool_entry() -> Value {
    json!({
        "name": TOOL,
        "description": "Work inside a registered project: run a shell command (exec, \
            each call waits for owner approval unless trust mode is active), read a \
            file or line range (read), or replace one exact occurrence of text (edit).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["exec", "read", "edit"] },
                "project": { "type": "string", "description": "Registered project path" },
                "command": { "type": "string", "description": "exec: shell command" },
                "cwd": { "type": "string", "description": "exec: directory inside the project" },
                "approval_id": { "type": "string", "description": "exec: id of a pending approval to retry" },
                "path": { "type": "string", "description": "read/edit: file inside the project" },
                "from": { "type": "integer", "description": "read: first line, 1-based" },
                "to": { "type": "integer", "description": "read: last line, inclusive" },
                "find": { "type": "string", "description": "edit: exact text, must occur once" },
                "replace": { "type": "string", "description": "edit: replacement text" }
            },
            "required": ["action", "project"]
        }
    })
}

/// Adds the `workspace` entry to a `tools/list` reply for a token that holds
/// the workspace scope. Any other request or token gets the reply unchanged.
pub fn advertise(body: &Value, granted: &[String], mut reply: Value) -> Value {
    let lists_tools = body.get("method").and_then(Value::as_str) == Some("tools/list");
    if !lists_tools || !granted.iter().any(|scope| scope == WORKSPACE) {
        return reply;
    }
    if let Some(tools) = reply
        .pointer_mut("/result/tools")
        .and_then(Value::as_array_mut)
    {
        let listed = tools
            .iter()
            .any(|tool| tool.get("name").and_then(Value::as_str) == Some(TOOL));
        if !listed {
            tools.push(tool_entry());
        }
    }
    reply
}

/// What one call did, for the activity log.
#[derive(Default)]
struct Call {
    action: String,
    workdir: String,
    target: String,
    trust: bool,
    outcome: &'static str,
}

/// The JSON-RPC reply for one `workspace` call made with `token_id`.
pub fn reply(db: &Database, canopy_dir: &Path, token_id: &str, body: &Value) -> Value {
    exec::ensure_reaper(db);
    let id = body.get("id").cloned().unwrap_or(Value::Null);
    let args = body
        .pointer("/params/arguments")
        .cloned()
        .unwrap_or(Value::Null);
    let mut call = Call {
        action: args
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        workdir: args
            .get("project")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        ..Call::default()
    };
    let result = run(db, canopy_dir, token_id, &args, &mut call);
    let outcome = match &result {
        Err(_) => "error",
        Ok(_) if !call.outcome.is_empty() => call.outcome,
        Ok(_) => "ok",
    };
    record(db, token_id, &call, outcome);
    let (text, is_error) = match result {
        Ok(text) => (text, false),
        Err(message) => (message, true),
    };
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": [{ "type": "text", "text": text }], "isError": is_error },
    })
}

fn record(db: &Database, token_id: &str, call: &Call, outcome: &str) {
    let payload = json!({
        "token_id": token_id,
        "action": call.action,
        "path_or_cmd": call.target,
        "outcome": outcome,
        "trust": call.trust,
    });
    let message = format!("workspace {}: {outcome}", call.action);
    activity::record(
        db,
        &call.workdir,
        token_id,
        "workspace_call",
        &message,
        Some(&payload),
    );
}

fn run(
    db: &Database,
    canopy_dir: &Path,
    token_id: &str,
    args: &Value,
    call: &mut Call,
) -> Result<String, String> {
    let (project, root) = resolve_project(db, args)?;
    call.workdir = root.to_string_lossy().into_owned();
    match arg(args, "action")? {
        "read" => {
            call.target = arg(args, "path")?.to_string();
            read(&root, args)
        }
        "edit" => {
            call.target = arg(args, "path")?.to_string();
            edit(&root, args)
        }
        "exec" => exec(db, canopy_dir, token_id, &project, &root, args, call),
        other => Err(format!("unknown action '{other}'")),
    }
}

/// The registered project named by `project`, and its canonical root.
fn resolve_project(db: &Database, args: &Value) -> Result<(Project, PathBuf), String> {
    let requested = arg(args, "project")?;
    let project = Path::new(requested)
        .canonicalize()
        .ok()
        .map(|path| db.get_project_by_path(&path))
        .transpose()
        .map_err(|err| err.to_string())?
        .flatten();
    let root = root_for_project(project.clone())?;
    let project = project.ok_or_else(|| "project is not registered".to_string())?;
    Ok((project, root))
}

fn exec(
    db: &Database,
    canopy_dir: &Path,
    token_id: &str,
    project: &Project,
    root: &Path,
    args: &Value,
    call: &mut Call,
) -> Result<String, String> {
    let command = arg(args, "command")?;
    call.target = redact_secrets(command);
    let now = chrono::Utc::now().timestamp();
    // The approval covers the command as it will run, `cd` prefix included,
    // so an approved command cannot be retried under a different `cwd`.
    let full = with_cwd(root, args, command)?;
    if trust::is_active(db, token_id, project, now)? {
        call.trust = true;
        return execute(token_id, project, root, &full);
    }
    let approval_id = args.get("approval_id").and_then(Value::as_str);
    match approval::gate(db, token_id, &project.hash, &full, approval_id, now)? {
        Gate::Run => execute(token_id, project, root, &full),
        Gate::Pending(id) => {
            push_notify::notify_workspace_approval(db, canopy_dir, &id);
            call.outcome = "pending_approval";
            Ok(json!({ "status": "pending_approval", "approval_id": id }).to_string())
        }
    }
}

fn execute(
    token_id: &str,
    project: &Project,
    root: &Path,
    command: &str,
) -> Result<String, String> {
    let outcome = exec::run_in_registry(token_id, &project.hash, root, command)?;
    Ok(format_outcome(&outcome))
}

fn format_outcome(outcome: &Outcome) -> String {
    let mut text = format!("exit {}\n{}", outcome.exit, redact_secrets(&outcome.output));
    if outcome.truncated {
        text.push_str("\n[output truncated at 64 KiB]");
    }
    text
}

/// Prefix `command` with a `cd` into the optional `cwd`, which must be a
/// directory inside the root.
fn with_cwd(root: &Path, args: &Value, command: &str) -> Result<String, String> {
    let Some(dir) = args.get("cwd").and_then(Value::as_str) else {
        return Ok(command.to_string());
    };
    let resolved = resolve_in_root(root, dir)?;
    if !resolved.is_dir() {
        return Err(format!("'{dir}' is not a directory"));
    }
    let quoted = resolved.to_string_lossy().replace('\'', "'\\''");
    Ok(format!("cd '{quoted}' && {command}"))
}

fn read(root: &Path, args: &Value) -> Result<String, String> {
    let path = guarded_file(root, arg(args, "path")?)?;
    let content = fs::read_to_string(&path).map_err(|err| format!("cannot read: {err}"))?;
    Ok(read_range(
        &content,
        number(args, "from"),
        number(args, "to"),
    ))
}

fn edit(root: &Path, args: &Value) -> Result<String, String> {
    let requested = arg(args, "path")?;
    let path = guarded_file(root, requested)?;
    let content = fs::read_to_string(&path).map_err(|err| format!("cannot read: {err}"))?;
    let updated = apply_edit(&content, arg(args, "find")?, arg(args, "replace")?)?;
    write_atomic(&path, &updated)?;
    Ok(format!("edited {requested}"))
}

fn arg<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("argument '{key}' is required"))
}

fn number(args: &Value, key: &str) -> Option<usize> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
}
