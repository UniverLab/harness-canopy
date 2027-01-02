//! `transcribe` / `transcribe_cancel` frames dictation sends to the host,
//! plus the `transcribed` answer. Split from `protocol.rs` for the file-size
//! gate; the parts travel the same way uploads do, in chunks under the
//! data channel's frame size.

use base64::Engine as _;
use serde_json::Value;

use super::{bad_request, req_field, str_field, u64_field, ClientFrame, FrameError};

/// Parse one `transcribe*` client frame; the caller has already matched `t`.
pub(super) fn parse(value: &Value, frame: &str) -> Result<ClientFrame, FrameError> {
    match frame {
        "transcribe" => {
            let req = req_field(value, frame)?;
            let mime = str_field(value, frame, "mime")?;
            let part = u32_field(value, frame, "part")?;
            let parts = u32_field(value, frame, "parts")?;
            let data = base64_field(value, frame, "data_b64")?;
            Ok(ClientFrame::Transcribe {
                req,
                mime,
                part,
                parts,
                data,
            })
        }
        "transcribe_cancel" => Ok(ClientFrame::TranscribeCancel {
            req: req_field(value, frame)?,
        }),
        other => Err(bad_request(None, format!("unknown frame '{other}'"))),
    }
}

/// `transcribed{req,text}`: the transcript of a completed recording.
pub fn transcribed_frame(req: &str, text: &str) -> String {
    serde_json::json!({"t": "transcribed", "req": req, "text": text}).to_string()
}

fn u32_field(value: &Value, frame: &str, field: &str) -> Result<u32, FrameError> {
    let raw = u64_field(value, frame, field)?;
    u32::try_from(raw)
        .map_err(|_| bad_request(None, format!("{frame}: field '{field}' is too large")))
}

fn base64_field(value: &Value, frame: &str, field: &str) -> Result<Vec<u8>, FrameError> {
    let encoded = str_field(value, frame, field)?;
    base64::engine::general_purpose::STANDARD
        .decode(encoded.as_bytes())
        .map_err(|_| {
            bad_request(
                None,
                format!("{frame}: field '{field}' is not valid base64"),
            )
        })
}

#[cfg(test)]
pub fn transcribe_frame(req: &str, mime: &str, part: u32, parts: u32, data: &[u8]) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(data);
    serde_json::json!({
        "t": "transcribe", "req": req, "mime": mime, "part": part,
        "parts": parts, "data_b64": encoded,
    })
    .to_string()
}

#[cfg(test)]
pub fn transcribe_cancel_frame(req: &str) -> String {
    serde_json::json!({"t": "transcribe_cancel", "req": req}).to_string()
}
