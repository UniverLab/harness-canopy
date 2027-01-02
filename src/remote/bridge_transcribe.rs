//! The remote bridge's dictation arms: `transcribe` collects a recording's
//! base64 parts and, once all have arrived, runs the owner's
//! `transcribe_command` and answers `transcribed` or an error. A
//! `transcribe_cancel` (or the device going away) stops it silently.
//!
//! Owner-only. One transcription per device at a time. Parts may arrive in
//! any order; a request with missing parts simply never starts.

use std::collections::BTreeMap;

use tokio::sync::oneshot;

use crate::remote::transcribe::{audio_extension, run, RunError, TRANSCRIBE_TIMEOUT};
use crate::sessions::protocol::{
    error_frame, transcribed_frame, ClientFrame, ERR_BAD_REQUEST, ERR_BUSY, ERR_FORBIDDEN,
    ERR_INTERNAL,
};
use crate::sessions::ws::OutTx;

use super::{RemoteBridge, CHUNK_BYTES};

/// Largest recording a device may send, in raw bytes.
pub const MAX_AUDIO_BYTES: usize = 2 * 1024 * 1024;

/// One device's transcription: parts still collecting, or running.
pub(crate) struct Transcription {
    req: String,
    ext: &'static str,
    total: u32,
    parts: BTreeMap<u32, Vec<u8>>,
    bytes: usize,
    /// Set once the command runs. Dropping it (cancel, abort, or the run
    /// finishing) tells the run to stop; a closed sender means it is done.
    running: Option<oneshot::Sender<()>>,
}

impl Transcription {
    fn collecting(req: String, ext: &'static str, total: u32) -> Self {
        Self {
            req,
            ext,
            total,
            parts: BTreeMap::new(),
            bytes: 0,
            running: None,
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        self.running.as_ref().is_some_and(|stop| !stop.is_closed())
    }
}

impl RemoteBridge {
    /// Route one dictation frame to its handler.
    pub(crate) fn handle_dictation(&mut self, frame: ClientFrame, out: &OutTx) {
        match frame {
            ClientFrame::TranscribeCancel { req } => self.handle_transcribe_cancel(&req),
            frame => self.handle_transcribe(frame, out),
        }
    }

    /// `transcribe{req,mime,part,parts,data}`: collect one part and start the
    /// command when the last one is in.
    pub(crate) fn handle_transcribe(&mut self, frame: ClientFrame, out: &OutTx) {
        let ClientFrame::Transcribe {
            req,
            mime,
            part,
            parts,
            data,
        } = frame
        else {
            return;
        };
        if !self.scope.is_owner() {
            let _ = out.send(error_frame(
                Some(&req),
                ERR_FORBIDDEN,
                "transcribe is only available to the host owner's devices",
            ));
            return;
        }
        self.forget_finished_transcription();
        if self
            .transcription
            .as_ref()
            .is_some_and(|active| active.req != req)
        {
            send_error(out, &req, ERR_BUSY, "another transcription is in progress");
            return;
        }
        if let Err(message) = check_part(&mime, part, parts, data.len()) {
            send_error(out, &req, ERR_BAD_REQUEST, message);
            return;
        }
        let Some(ext) = audio_extension(&mime) else {
            return;
        };
        let active = self
            .transcription
            .get_or_insert_with(|| Transcription::collecting(req.clone(), ext, parts));
        if active.is_running() {
            send_error(
                out,
                &req,
                ERR_BAD_REQUEST,
                "this transcription already started",
            );
            return;
        }
        if let Err(message) = add_part(active, part, parts, data) {
            send_error(out, &req, ERR_BAD_REQUEST, message);
            return;
        }
        if active.parts.len() == active.total as usize {
            self.start_transcription(out);
        }
    }

    /// `transcribe_cancel{req}`: drop the parts and stop the command if it
    /// runs. Silent, like the upload abort.
    pub(crate) fn handle_transcribe_cancel(&mut self, req: &str) {
        if self
            .transcription
            .as_ref()
            .is_some_and(|active| active.req == req)
        {
            self.transcription = None;
        }
    }

    /// Clear a transcription whose command already finished.
    fn forget_finished_transcription(&mut self) {
        if self
            .transcription
            .as_ref()
            .is_some_and(|active| active.running.is_some() && !active.is_running())
        {
            self.transcription = None;
        }
    }

    /// Concatenate the parts in order and run the command on a task. The
    /// bridge keeps the stop sender; the task answers unless cancelled.
    fn start_transcription(&mut self, out: &OutTx) {
        let Some(active) = self.transcription.as_mut() else {
            return;
        };
        let req = active.req.clone();
        let ext = active.ext;
        let audio: Vec<u8> = std::mem::take(&mut active.parts)
            .into_values()
            .flatten()
            .collect();
        let (stop, stopped) = oneshot::channel();
        active.running = Some(stop);
        let out = out.clone();
        tokio::spawn(async move {
            let command = configured_command().await;
            match run(&command, &audio, ext, TRANSCRIBE_TIMEOUT, stopped).await {
                Ok(text) => {
                    let _ = out.send(transcribed_frame(&req, &text));
                }
                Err(RunError::Cancelled) => {}
                Err(RunError::Failed(message)) => {
                    let _ = out.send(error_frame(Some(&req), ERR_INTERNAL, &message));
                }
            }
        });
    }
}

/// Validate one part's envelope before it is stored.
fn check_part(mime: &str, part: u32, parts: u32, len: usize) -> Result<(), &'static str> {
    if audio_extension(mime).is_none() {
        return Err("mime must be audio/webm or audio/mp4");
    }
    if parts == 0 || part >= parts {
        return Err("part must be below parts, and parts must be at least 1");
    }
    if len > CHUNK_BYTES {
        return Err("part is larger than the frame size allows");
    }
    Ok(())
}

/// Store one part, enforcing the part count and the audio size cap. An
/// over-size or inconsistent request is refused with its reason.
fn add_part(
    active: &mut Transcription,
    part: u32,
    parts: u32,
    data: Vec<u8>,
) -> Result<(), &'static str> {
    if active.total != parts {
        return Err("parts does not match the earlier parts of this request");
    }
    if active.parts.contains_key(&part) {
        return Err("this part was already received");
    }
    if active.bytes + data.len() > MAX_AUDIO_BYTES {
        return Err("the recording is larger than 2 MiB");
    }
    active.bytes += data.len();
    active.parts.insert(part, data);
    Ok(())
}

/// The owner's `transcribe_command`, read at each request so a change needs
/// no restart. An unreadable config yields no command.
async fn configured_command() -> Vec<String> {
    tokio::task::spawn_blocking(|| {
        crate::domain::canopy_config::CanopyConfig::load(&crate::domain::prompts::canopy_dir())
            .remote
            .transcribe_command
    })
    .await
    .unwrap_or_default()
}

fn send_error(out: &OutTx, req: &str, code: &str, message: &str) {
    let _ = out.send(error_frame(Some(req), code, message));
}
