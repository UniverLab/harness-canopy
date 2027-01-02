//! `prompt` and `quick_prompt` frame parsers. Split from `protocol.rs` for
//! the file-size gate.

use serde_json::Value;

use super::{
    bad_request, draft_field, id_field, present_field, req_field, str_field, ClientFrame,
    FrameError,
};

/// Parse a `prompt` frame: `text` xor `draft`.
pub(super) fn parse_prompt_frame(value: &Value, frame: &str) -> Result<ClientFrame, FrameError> {
    let req = req_field(value, frame)?;
    let id = id_field(value, frame)?;
    match (present_field(value, "text"), present_field(value, "draft")) {
        (true, false) => {
            let text = str_field(value, frame, "text")?;
            Ok(ClientFrame::Prompt { req, id, text })
        }
        (false, true) => {
            let draft = draft_field(value, frame)?;
            Ok(ClientFrame::PromptDraft { req, id, draft })
        }
        (true, true) => Err(bad_request(
            None,
            format!("{frame}: fields 'text' and 'draft' are mutually exclusive"),
        )),
        (false, false) => Err(bad_request(
            None,
            format!("{frame}: missing field 'text' or 'draft'"),
        )),
    }
}

/// Parse `quick_prompts{req}`, or `quick_prompt` as the named form (with
/// `name`) or the text form.
pub(super) fn parse_quick_prompt_frame(
    value: &Value,
    frame: &str,
) -> Result<ClientFrame, FrameError> {
    let req = req_field(value, frame)?;
    if frame == "quick_prompts" {
        return Ok(ClientFrame::QuickPrompts { req });
    }
    let id = id_field(value, frame)?;
    if value.get("name").is_some() {
        let name = str_field(value, frame, "name")?;
        return Ok(ClientFrame::QuickPromptNamed { req, id, name });
    }
    let text = str_field(value, frame, "text")?;
    Ok(ClientFrame::QuickPrompt { req, id, text })
}
