//! `spawn` and session-level frame parsers. Split from `protocol.rs` for
//! the file-size gate.

use serde_json::Value;

use super::{
    accept_field, data_field, id_field, opt_bool_field, opt_str_field, req_field, str_field,
};

use super::{ClientFrame, FrameError};

/// Explicit agent launch fields from the New dialog (boxed so the `Spawn`
/// variant stays small). `None` falls back to the registry hub-side.
#[derive(Debug, Default)]
pub struct SpawnExt {
    pub interactive_args: Option<String>,
    pub fallback_args: Option<String>,
    pub model_flag: Option<String>,
    pub id: Option<String>,
    pub accent: Option<String>,
    /// The harness's own conversation identifier for this launch, when the
    /// launcher knows it (a resume of a recorded conversation). The hub
    /// records it on the session row so the next resume of the same
    /// conversation resolves back to this session.
    pub harness_conversation_id: Option<String>,
    /// Skip the harness's approval prompts: the hub appends the registry's
    /// `yolo_flag` to the interactive args. Only for `kind:"agent"`, and only
    /// for a harness that defines one.
    pub yolo: bool,
    /// A resume relaunching an existing row: reactivate it without rewriting
    /// its recorded launch args. Absent or `null` reads as `false`.
    pub preserve_args: bool,
}

/// Parse the session-level client frames: `list`, `attach`, `detach`, `input`.
pub(super) fn parse_session_frame(value: &Value, frame: &str) -> Result<ClientFrame, FrameError> {
    match frame {
        "list" => Ok(ClientFrame::List {
            req: req_field(value, frame)?,
        }),
        "attach" => Ok(ClientFrame::Attach {
            id: id_field(value, frame)?,
            accept: accept_field(value),
        }),
        "detach" => Ok(ClientFrame::Detach {
            id: id_field(value, frame)?,
        }),
        _ => {
            let id = id_field(value, frame)?;
            let data = data_field(value, frame)?;
            Ok(ClientFrame::Input { id, data })
        }
    }
}

/// Parse a `spawn` frame with its agent launch extras.
pub(super) fn parse_spawn_frame(value: &Value, frame: &str) -> Result<ClientFrame, FrameError> {
    let req = req_field(value, frame)?;
    let kind = str_field(value, frame, "kind")?;
    let cli = opt_str_field(value, frame, "cli")?.unwrap_or_default();
    let model = opt_str_field(value, frame, "model")?;
    let workdir = str_field(value, frame, "workdir")?;
    let name = opt_str_field(value, frame, "name")?;
    let prompt = opt_str_field(value, frame, "prompt")?;
    let interactive_args = opt_str_field(value, frame, "interactive_args")?;
    let fallback_args = opt_str_field(value, frame, "fallback_args")?;
    let model_flag = opt_str_field(value, frame, "model_flag")?;
    let id = opt_str_field(value, frame, "id")?;
    let accent = opt_str_field(value, frame, "accent")?;
    let harness_conversation_id = opt_str_field(value, frame, "harness_conversation_id")?;
    let yolo = opt_bool_field(value, frame, "yolo")?;
    let preserve_args = opt_bool_field(value, frame, "preserve_args")?;
    Ok(ClientFrame::Spawn {
        req,
        kind,
        cli,
        model,
        workdir,
        name,
        prompt,
        ext: Box::new(SpawnExt {
            interactive_args,
            fallback_args,
            model_flag,
            id,
            accent,
            harness_conversation_id,
            yolo,
            preserve_args,
        }),
    })
}
