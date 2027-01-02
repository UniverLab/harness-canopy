//! Frame builders for session protocol v2: one `*_frame` helper per
//! host or client frame, plus the harness inventory the `hello` frame
//! carries. Split from `protocol.rs` for the file-size gate and re-exported
//! there, so every existing `protocol::…` import keeps working.

#[path = "protocol_frames/parse.rs"]
pub mod parse;

use std::path::Path;

use serde_json::Value;

use crate::domain::canopy_config::CanopyConfig;

use super::{
    encode_b64, SessionItem, ShelfItem, SpawnExt, ToastNotification, ERR_NOT_FOUND, PROTO_VERSION,
};

/// Names of the configured CLIs whose binary resolves right now, sorted
/// ascending. Resolution is the hub's own lookup
/// ([`crate::domain::cli_strategy::resolve_binary`]) plus an existence
/// check — absolute paths come back unchecked, so `.exists()` is mandatory.
pub fn installed_harnesses() -> Vec<String> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    harnesses_in(&home.join(".canopy"))
}

/// [`installed_harnesses`] against an explicit canopy dir, for tests.
pub(crate) fn harnesses_in(canopy_dir: &Path) -> Vec<String> {
    let config = CanopyConfig::load(canopy_dir);
    let mut names: Vec<String> = config
        .clis
        .iter()
        .filter(|c| {
            crate::domain::cli_strategy::resolve_binary(&c.binary).is_ok_and(|p| p.exists())
        })
        .map(|c| c.name.clone())
        .collect();
    names.sort();
    names
}

/// Features only the host owner's own devices are offered, on top of the
/// guest list.
pub const OWNER_FEATURES: &[&str] = &[
    "graph_control",
    "session_resume",
    "dir_list",
    "push",
    "push_kinds",
    "notifications",
];

/// `hello{proto,host_label,features,harnesses}`, sent on connect. `features`
/// advertises the optional extensions this host speaks — `shelf`,
/// `shelf_upload` and `snapshot_deflate` for every peer, followed by
/// [`OWNER_FEATURES`] for the host owner's own devices — so a client can tell
/// an older host from a newer one without probing. `harnesses` lists the
/// installed harness names (see [`installed_harnesses`]) so the New dialog
/// knows what to offer.
pub fn hello_frame(host_label: &str, harnesses: &[String], owner: bool) -> String {
    let mut features: Vec<&str> = vec!["shelf", "shelf_upload", "snapshot_deflate"];
    if owner {
        features.extend_from_slice(OWNER_FEATURES);
    }
    serde_json::json!({
        "t": "hello", "proto": PROTO_VERSION, "host_label": host_label,
        "features": features, "harnesses": harnesses,
    })
    .to_string()
}

/// `sessions{req,items}`, the answer to `list`.
pub fn sessions_frame(req: &str, items: &[SessionItem]) -> String {
    serde_json::json!({"t": "sessions", "req": req, "items": items}).to_string()
}

/// `snapshot{id,cols,rows,seq,data}`, sent on `attach` (and on lag resync).
pub fn snapshot_frame(id: &str, cols: u16, rows: u16, seq: u64, data: &[u8]) -> String {
    snapshot_frame_enc(id, cols, rows, seq, data, None)
}

/// [`snapshot_frame`] with an optional `enc` field naming the encoding of
/// `data` (`"deflate"`). `None` leaves the frame byte for byte as before.
pub fn snapshot_frame_enc(
    id: &str,
    cols: u16,
    rows: u16,
    seq: u64,
    data: &[u8],
    enc: Option<&str>,
) -> String {
    let mut frame = serde_json::json!({
        "t": "snapshot", "id": id, "cols": cols, "rows": rows, "seq": seq, "data": encode_b64(data),
    });
    if let Some(enc) = enc {
        frame["enc"] = Value::from(enc);
    }
    frame.to_string()
}

/// `out{id,seq,data}`: one output chunk after the snapshot's `seq`.
pub fn out_frame(id: &str, seq: u64, chunk: &[u8]) -> String {
    serde_json::json!({"t": "out", "id": id, "seq": seq, "data": encode_b64(chunk)}).to_string()
}

/// `snapshot_more{id,data,last}`: one continuation part of a snapshot whose
/// first part travelled in the `snapshot` frame. Remote peers use it because
/// a data-channel frame is size-bounded. `enc` (`"deflate"`) names the
/// encoding of `data` as on [`snapshot_frame_enc`]; `None` adds no field.
pub fn snapshot_more_frame_enc(id: &str, data: &[u8], last: bool, enc: Option<&str>) -> String {
    let mut frame = serde_json::json!({
        "t": "snapshot_more", "id": id, "data": encode_b64(data), "last": last,
    });
    if let Some(enc) = enc {
        frame["enc"] = Value::from(enc);
    }
    frame.to_string()
}

/// `exited{id,code}`.
pub fn exited_frame(id: &str, code: i32) -> String {
    serde_json::json!({"t": "exited", "id": id, "code": code}).to_string()
}

/// `foreground{id,shell}`: the PTY's foreground process group changed.
/// `shell` is true when the shell's own group holds it again.
pub fn foreground_frame(id: &str, shell: bool) -> String {
    serde_json::json!({"t": "foreground", "id": id, "shell": shell}).to_string()
}

/// `resized{id,cols,rows,remote?,remote_name?}`: the session's PTY size
/// changed (some client resized it). Sent to every connection attached to
/// the session, only when the size actually changes. `remote: true` is added
/// only when a remote owner device holds the size, so older clients see the
/// same frame; `remote_name` is added only when that device has a label.
pub fn resized_frame(
    id: &str,
    cols: u16,
    rows: u16,
    remote: bool,
    remote_name: Option<&str>,
) -> String {
    let mut frame = serde_json::json!({"t": "resized", "id": id, "cols": cols, "rows": rows});
    if remote {
        frame["remote"] = serde_json::Value::Bool(true);
    }
    if let Some(name) = remote_name {
        frame["remote_name"] = serde_json::Value::String(name.to_string());
    }
    frame.to_string()
}

/// `size_released{id}`: the device that sized the session let go (or
/// vanished). Sent to every attached connection, which re-asserts its own
/// size on seeing it.
pub fn size_released_frame(id: &str) -> String {
    serde_json::json!({"t": "size_released", "id": id}).to_string()
}

/// `session_added{item}`, broadcast to every connection.
pub fn session_added_frame(item: &SessionItem) -> String {
    serde_json::json!({"t": "session_added", "item": item}).to_string()
}

/// `session_removed{id}`, broadcast to every connection.
pub fn session_removed_frame(id: &str) -> String {
    serde_json::json!({"t": "session_removed", "id": id}).to_string()
}

/// `session_renamed{id,name}`, broadcast to every connection.
pub fn session_renamed_frame(id: &str, name: &str) -> String {
    serde_json::json!({"t": "session_renamed", "id": id, "name": name}).to_string()
}

/// `spawned{req,id}`, the answer to `spawn`.
pub fn spawned_frame(req: &str, id: &str) -> String {
    serde_json::json!({"t": "spawned", "req": req, "id": id}).to_string()
}

/// `ok{req}`, the answer to `prompt` and `kill`.
pub fn ok_frame(req: &str) -> String {
    serde_json::json!({"t": "ok", "req": req}).to_string()
}

/// `error{req?,code,message}`; `req` is omitted when the frame carried none.
pub fn error_frame(req: Option<&str>, code: &str, message: &str) -> String {
    let mut frame = serde_json::json!({"t": "error", "code": code, "message": message});
    if let Some(req) = req {
        frame["req"] = Value::String(req.to_string());
    }
    frame.to_string()
}

/// `shelf{req,id?,items}`: the answer to `shelf_list`, newest first.
pub fn shelf_frame(req: &str, id: Option<&str>, items: &[ShelfItem]) -> String {
    serde_json::json!({"t": "shelf", "req": req, "id": id, "items": items}).to_string()
}

/// `shelf_added{item}`, broadcast to every connection when a shelf gains a
/// file.
pub fn shelf_added_frame(item: &ShelfItem) -> String {
    serde_json::json!({"t": "shelf_added", "item": item}).to_string()
}

/// `shelf{req,id?,items}` built from already-serialised items, so an owner's
/// items can carry the host `path` ([`super::shelf_path`]).
pub fn shelf_frame_values(req: &str, id: Option<&str>, items: &[Value]) -> String {
    serde_json::json!({"t": "shelf", "req": req, "id": id, "items": items}).to_string()
}

/// `shelf_added{item}` from an already-serialised item (see
/// [`shelf_frame_values`]).
pub fn shelf_added_value_frame(item: &Value) -> String {
    serde_json::json!({"t": "shelf_added", "item": item}).to_string()
}

/// `shelf_removed{file_id}`, broadcast to every connection when a shelf
/// loses a file (delete, prune, retention or orphan sweep).
pub fn shelf_removed_frame(file_id: &str) -> String {
    serde_json::json!({"t": "shelf_removed", "file_id": file_id}).to_string()
}

/// `error{code:"not_found"}` for one shelf file, by request.
pub fn shelf_missing_frame(req: &str, file_id: &str) -> String {
    error_frame(
        Some(req),
        ERR_NOT_FOUND,
        &format!("no shelf file '{file_id}'"),
    )
}

/// `file{req,file_id,part,data,last}`: one base64 chunk of a `shelf_get`
/// answer, at most [`crate::sessions::shelf::READ_CHUNK_BYTES`] raw bytes
/// per part; `last` marks the final chunk (an empty file is one empty part
/// with `last: true`).
pub fn file_frame(req: &str, file_id: &str, part: u32, data: &[u8], last: bool) -> String {
    serde_json::json!({
        "t": "file", "req": req, "file_id": file_id, "part": part,
        "data": encode_b64(data), "last": last,
    })
    .to_string()
}

// ── Client frame builders ─────────────────────────────────────────────
// The TUI builds its outbound frames with these; each one round-trips
// through `parse_client_frame`.

/// `list{req}`: ask for the `sessions` listing.
pub fn list_frame(req: &str) -> String {
    serde_json::json!({"t": "list", "req": req}).to_string()
}

/// `attach{id}`: subscribe to one session's snapshot plus `out` frames.
pub fn attach_frame(id: &str) -> String {
    serde_json::json!({"t": "attach", "id": id}).to_string()
}

/// `attach{id,accept}`: a client that can read the listed encodings (for
/// example `["deflate"]`) asks for them.
#[cfg(test)]
pub fn attach_frame_accept(id: &str, accept: &[&str]) -> String {
    serde_json::json!({"t": "attach", "id": id, "accept": accept}).to_string()
}

/// `detach{id}`: drop one session subscription.
pub fn detach_frame(id: &str) -> String {
    serde_json::json!({"t": "detach", "id": id}).to_string()
}

/// `input{id,data}`: raw bytes for one session's PTY stdin.
pub fn input_frame(id: &str, data: &[u8]) -> String {
    serde_json::json!({"t": "input", "id": id, "data": encode_b64(data)}).to_string()
}

/// `prompt{req,id,text}`: one submitted prompt through the paste path.
pub fn prompt_frame(req: &str, id: &str, text: &str) -> String {
    serde_json::json!({"t": "prompt", "req": req, "id": id, "text": text}).to_string()
}

/// `quick_prompt{req,id,text}`: one quick prompt, held hub-side while the
/// session holds unsent input.
pub fn quick_prompt_frame(req: &str, id: &str, text: &str) -> String {
    serde_json::json!({"t": "quick_prompt", "req": req, "id": id, "text": text}).to_string()
}

/// `resize{id,cols,rows}`: resize one session's PTY and parser.
pub fn resize_frame(id: &str, cols: u16, rows: u16) -> String {
    serde_json::json!({"t": "resize", "id": id, "cols": cols, "rows": rows}).to_string()
}

/// `resize_release{id}`: stop sizing one session's PTY so other clients
/// keep the size they give it.
pub fn resize_release_frame(id: &str) -> String {
    serde_json::json!({"t": "resize_release", "id": id}).to_string()
}

/// `spawn{req,kind,cli?,model?,workdir,name?,prompt?,interactive_args?,fallback_args?,model_flag?,id??,accent?,harness_conversation_id?,yolo?,preserve_args?}`:
/// spawn a hub session. `cli` may be absent or `null` for `kind:"terminal"`
/// (the default shell opens); agents still require it. The agent launch fields mirror what the TUI passes to
/// `InteractiveAgent::spawn` today: explicit args (resume/yolo included),
/// the resume identity, the accent (`"r,g,b"`), and the harness's
/// own conversation identifier. `yolo` (default
/// `false`) asks the hub to append the harness's registry `yolo_flag` to the
/// interactive args; it is refused for `kind:"terminal"` and for a harness
/// with no such flag. `workdir` may start with `~/` (or be `~` alone) to mean
/// the host user's home, must be absolute after that expansion, and must name
/// an existing directory. `None` values serialize as `null`, which the hub
/// reads as absent and falls back to the registry for.
pub fn spawn_frame(
    req: &str,
    kind: &str,
    cli: &str,
    model: Option<&str>,
    workdir: &str,
    name: Option<&str>,
    prompt: Option<&str>,
) -> String {
    spawn_frame_full(&SpawnFrameArgs {
        req,
        kind,
        cli,
        model,
        workdir,
        name,
        prompt,
        ext: &SpawnExt::default(),
    })
}

/// All fields of a `spawn` frame; the launch extras travel boxed in `ext`.
pub struct SpawnFrameArgs<'a> {
    pub req: &'a str,
    pub kind: &'a str,
    pub cli: &'a str,
    pub model: Option<&'a str>,
    pub workdir: &'a str,
    pub name: Option<&'a str>,
    pub prompt: Option<&'a str>,
    pub ext: &'a SpawnExt,
}

/// Full `spawn` frame with the agent launch fields.
pub fn spawn_frame_full(args: &SpawnFrameArgs<'_>) -> String {
    let ext = args.ext;
    serde_json::json!({
        "t": "spawn", "req": args.req, "kind": args.kind, "cli": args.cli,
        "model": args.model, "workdir": args.workdir, "name": args.name, "prompt": args.prompt,
        "interactive_args": ext.interactive_args, "fallback_args": ext.fallback_args,
        "model_flag": ext.model_flag, "id": ext.id, "accent": ext.accent,
        "harness_conversation_id": ext.harness_conversation_id,
        "yolo": ext.yolo, "preserve_args": ext.preserve_args,
    })
    .to_string()
}

/// `kill{req,id}`: end one session.
pub fn kill_frame(req: &str, id: &str) -> String {
    serde_json::json!({"t": "kill", "req": req, "id": id}).to_string()
}

/// `shelf_list{req,id?}`: ask for one shelf's items; `id` absent asks for
/// the host shelf.
pub fn shelf_list_frame(req: &str, id: Option<&str>) -> String {
    serde_json::json!({"t": "shelf_list", "req": req, "id": id}).to_string()
}

/// `shelf_get{req,file_id}`: ask for one file's bytes as `file` parts.
pub fn shelf_get_frame(req: &str, file_id: &str) -> String {
    shelf_get_from_frame(req, file_id, None)
}

/// `shelf_get{req,file_id,from_part?}`: ask for one file's bytes starting at
/// `from_part`; `None` sends the whole file from the start.
pub fn shelf_get_from_frame(req: &str, file_id: &str, from_part: Option<u32>) -> String {
    match from_part {
        Some(part) => {
            serde_json::json!({"t": "shelf_get", "req": req, "file_id": file_id, "from_part": part})
                .to_string()
        }
        None => serde_json::json!({"t": "shelf_get", "req": req, "file_id": file_id}).to_string(),
    }
}

/// `shelf_delete{req,file_id}`: ask the host to remove one shelf file.
pub fn shelf_delete_frame(req: &str, file_id: &str) -> String {
    serde_json::json!({"t": "shelf_delete", "req": req, "file_id": file_id}).to_string()
}

/// `shelf_seen{req,file_id}`: mark one shelf file seen.
pub fn shelf_seen_frame(req: &str, file_id: &str) -> String {
    serde_json::json!({"t": "shelf_seen", "req": req, "file_id": file_id}).to_string()
}

/// `shelf_comment{req,file_id,body,media_sec?}`: add an owner review comment.
pub fn shelf_comment_frame(req: &str, file_id: &str, body: &str, media_sec: Option<i64>) -> String {
    serde_json::json!({
        "t": "shelf_comment",
        "req": req,
        "file_id": file_id,
        "body": body,
        "media_sec": media_sec,
    })
    .to_string()
}

/// `shelf_comment_delete{req,file_id,comment_id}`: delete one of the
/// owner's review comments. Test-only: the hub socket parses it, but only
/// paired owner devices send it (see `bridge_shelf_review`).
#[cfg(test)]
pub fn shelf_comment_delete_frame(req: &str, file_id: &str, comment_id: i64) -> String {
    serde_json::json!({
        "t": "shelf_comment_delete",
        "req": req,
        "file_id": file_id,
        "comment_id": comment_id,
    })
    .to_string()
}

/// `shelf_comments{req,file_id}`: list a shelf file's comments oldest first.
pub fn shelf_comments_frame(req: &str, file_id: &str) -> String {
    serde_json::json!({"t": "shelf_comments", "req": req, "file_id": file_id}).to_string()
}

/// `shelf_comments{req,file_id,comments}`: answer with a file's comments.
pub fn shelf_comments_answer_frame(
    req: &str,
    file_id: &str,
    comments: &[crate::db::shelf::ShelfComment],
) -> String {
    serde_json::json!({
        "t": "shelf_comments",
        "req": req,
        "file_id": file_id,
        "comments": comments,
    })
    .to_string()
}

/// `shelf_decide{req,file_id,decision?}`: set (`"approved"`/
/// `"changes_requested"`) or clear (`None`) a file's decision.
pub fn shelf_decide_frame(req: &str, file_id: &str, decision: Option<&str>) -> String {
    serde_json::json!({
        "t": "shelf_decide",
        "req": req,
        "file_id": file_id,
        "decision": decision,
    })
    .to_string()
}

/// `resumable_list{req}`: ask for the resumable recorded conversations.
#[cfg(test)]
pub fn resumable_list_frame(req: &str) -> String {
    serde_json::json!({"t": "resumable_list", "req": req}).to_string()
}

/// `session_resume{req,id}`: bring one recorded conversation back under its
/// own id.
#[cfg(test)]
pub fn session_resume_frame(req: &str, id: &str) -> String {
    serde_json::json!({"t": "session_resume", "req": req, "id": id}).to_string()
}

/// `toast{id,event_id,title,body,event_at,snooze_minutes}`: global calendar
/// reminder toast pushed by the daemon.
pub fn toast_frame(toast: &ToastNotification) -> String {
    serde_json::json!({
        "t": "toast",
        "id": toast.id,
        "event_id": toast.event_id,
        "title": toast.title,
        "body": toast.body,
        "event_at": toast.event_at,
        "snooze_minutes": toast.snooze_minutes,
    })
    .to_string()
}

/// `toast_dismiss{req,event_id}`: dismiss a calendar reminder toast.
pub fn toast_dismiss_frame(req: &str, event_id: &str) -> String {
    serde_json::json!({"t": "toast_dismiss", "req": req, "event_id": event_id}).to_string()
}

/// `push_prefs{req,kinds}`: the answer to `push_prefs` and `push_prefs_set`,
/// the device's switch per push kind, keyed by kind (`true` = on).
pub fn push_prefs_frame(req: &str, kinds: &std::collections::BTreeMap<String, bool>) -> String {
    serde_json::json!({"t": "push_prefs", "req": req, "kinds": kinds}).to_string()
}

/// `push_key{req,key}`: the answer to `push_key`, carrying the host's
/// VAPID public key as an unpadded base64url uncompressed P-256 point.
pub fn push_key_frame(req: &str, key: &str) -> String {
    serde_json::json!({"t": "push_key", "req": req, "key": key}).to_string()
}

/// `toast_snooze{req,event_id,minutes}`: snooze a calendar reminder toast.
pub fn toast_snooze_frame(req: &str, event_id: &str, minutes: Option<u32>) -> String {
    serde_json::json!({
        "t": "toast_snooze",
        "req": req,
        "event_id": event_id,
        "minutes": minutes,
    })
    .to_string()
}

/// `tunnel_list{req,ports:[{port,loopback}]}`: the forwarded loopback ports.
pub fn tunnel_list_frame(req: &str, ports: &[(u16, bool)]) -> String {
    let items: Vec<serde_json::Value> = ports
        .iter()
        .map(|(port, loopback)| serde_json::json!({"port": port, "loopback": loopback}))
        .collect();
    serde_json::json!({"t": "tunnel_list", "req": req, "ports": items}).to_string()
}

/// `http_res{id,status,headers}`: upstream status plus filtered headers.
pub fn http_res_frame(id: &str, status: u16, headers: &[(String, String)]) -> String {
    let map: serde_json::Map<String, serde_json::Value> = headers
        .iter()
        .map(|(name, value)| (name.clone(), serde_json::Value::String(value.clone())))
        .collect();
    serde_json::json!({"t": "http_res", "id": id, "status": status, "headers": map}).to_string()
}

/// `http_body{id,chunk,last}`: one base64 body piece of at most 12 KiB raw.
pub fn http_body_frame(id: &str, chunk: &[u8], last: bool) -> String {
    serde_json::json!({"t": "http_body", "id": id, "chunk": encode_b64(chunk), "last": last})
        .to_string()
}

/// `http_err{id,code}`: a tunnel request failure (`not_forwarded`,
/// `too_large`, `busy`, `unreachable`, `invalid_port`, `too_many`,
/// `timeout`, `cancelled`, `bad_method`, `bad_response`).
pub fn http_err_frame(id: &str, code: &str) -> String {
    serde_json::json!({"t": "http_err", "id": id, "code": code}).to_string()
}

/// `tunnel_closed{port}`: a forward ended (closed, revoked or idle).
pub fn tunnel_closed_frame(port: u16) -> String {
    serde_json::json!({"t": "tunnel_closed", "port": port}).to_string()
}
