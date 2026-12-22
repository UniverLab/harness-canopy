//! Loopback tunnel frame parsing (`tunnel_ports`, `tunnel_open`,
//! `tunnel_close`, `http_req`, `http_cancel`). Split from `protocol.rs` for
//! the file-size gate.

use serde_json::Value;

use super::{bad_request, id_field, req_field, str_field, ClientFrame, FrameError};

/// One loopback tunnel request: the fields of an `http_req` frame after
/// parsing. Travels boxed in [`ClientFrame::HttpReq`] so the variant stays
/// small.
#[derive(Debug, Default)]
pub struct HttpReqArgs {
    pub id: String,
    pub port: u16,
    pub method: String,
    pub path: String,
    pub headers: std::collections::HashMap<String, String>,
    pub body: Vec<u8>,
    pub last: bool,
}

/// Parse the loopback tunnel frames (`tunnel_ports`, `tunnel_open`,
/// `tunnel_close`, `http_req`, `http_cancel`).
pub(crate) fn parse_tunnel_frame(value: &Value, frame: &str) -> Result<ClientFrame, FrameError> {
    if frame == "tunnel_ports" {
        let req = req_field(value, frame)?;
        return Ok(ClientFrame::TunnelPorts { req });
    }
    if frame == "tunnel_open" {
        let req = req_field(value, frame)?;
        let port = port_field(value, frame)?;
        return Ok(ClientFrame::TunnelOpen { req, port });
    }
    if frame == "tunnel_close" {
        let req = req_field(value, frame)?;
        let port = port_field(value, frame)?;
        return Ok(ClientFrame::TunnelClose { req, port });
    }
    if frame == "http_cancel" {
        let id = id_field(value, frame)?;
        return Ok(ClientFrame::HttpCancel { id });
    }
    let id = id_field(value, frame)?;
    let port = port_field(value, frame)?;
    let method = str_field(value, frame, "method")?;
    let path = str_field(value, frame, "path")?;
    let headers = headers_field(value, frame)?;
    check_request_line_safe(&path, &headers, frame)?;
    let body = match value.get("body_chunk") {
        Some(Value::String(encoded)) => {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD
                .decode(encoded.as_bytes())
                .map_err(|_| {
                    bad_request(
                        None,
                        format!("{frame}: field 'body_chunk' is not valid base64"),
                    )
                })?
        }
        Some(Value::Null) | None => Vec::new(),
        Some(_) => {
            return Err(bad_request(
                None,
                format!("{frame}: field 'body_chunk' must be base64"),
            ));
        }
    };
    let last = match value.get("last") {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Null) | None => true,
        Some(_) => {
            return Err(bad_request(
                None,
                format!("{frame}: field 'last' must be a boolean"),
            ));
        }
    };
    Ok(ClientFrame::HttpReq(Box::new(HttpReqArgs {
        id,
        port,
        method,
        path,
        headers,
        body,
        last,
    })))
}

/// The `headers` field as a string map; anything else is a bad request.
fn headers_field(
    value: &Value,
    frame: &str,
) -> Result<std::collections::HashMap<String, String>, FrameError> {
    match value.get("headers") {
        Some(Value::Object(map)) => {
            let mut out = std::collections::HashMap::new();
            for (name, header) in map {
                match header {
                    Value::String(text) => {
                        out.insert(name.clone(), text.clone());
                    }
                    _ => {
                        return Err(bad_request(
                            None,
                            format!("{frame}: field 'headers' values must be strings"),
                        ));
                    }
                }
            }
            Ok(out)
        }
        Some(Value::Null) | None => Ok(std::collections::HashMap::new()),
        Some(_) => Err(bad_request(
            None,
            format!("{frame}: field 'headers' must be an object"),
        )),
    }
}

/// The path and headers land on the upstream request line verbatim, so
/// anything that could split it (whitespace, controls, CR/LF, a colon in
/// a name) is refused here instead of travelling to the loopback server.
fn check_request_line_safe(
    path: &str,
    headers: &std::collections::HashMap<String, String>,
    frame: &str,
) -> Result<(), FrameError> {
    if path.is_empty() || !path.starts_with('/') {
        return Err(bad_request(
            None,
            format!("{frame}: field 'path' must start with '/'"),
        ));
    }
    if path.bytes().any(|byte| byte <= 0x20 || byte == 0x7f) {
        return Err(bad_request(
            None,
            format!("{frame}: field 'path' must not carry whitespace or controls"),
        ));
    }
    for (name, header) in headers {
        if !is_clean_header_name(name) || !is_clean_header_value(header) {
            return Err(bad_request(
                None,
                format!("{frame}: field 'headers' must not carry CR, LF or controls"),
            ));
        }
    }
    Ok(())
}

/// Header names travel onto the upstream request line, so they stay a
/// bare token: no whitespace, controls or colons.
fn is_clean_header_name(name: &str) -> bool {
    !name.is_empty()
        && !name
            .bytes()
            .any(|byte| byte <= 0x20 || byte == 0x7f || byte == b':')
}

/// Header values travel as one line each: no CR or LF that could split
/// the upstream request head.
fn is_clean_header_value(value: &str) -> bool {
    !value.bytes().any(|byte| byte == b'\r' || byte == b'\n')
}

fn port_field(value: &Value, frame: &str) -> Result<u16, FrameError> {
    match value.get("port") {
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .ok_or_else(|| {
                bad_request(
                    None,
                    format!("{frame}: field 'port' must be an integer 0..=65535"),
                )
            }),
        Some(Value::Null) | None => {
            Err(bad_request(None, format!("{frame}: missing field 'port'")))
        }
        Some(_) => Err(bad_request(
            None,
            format!("{frame}: field 'port' must be an integer 0..=65535"),
        )),
    }
}
