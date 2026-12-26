//! Runs the owner's `[remote] transcribe_command` on one dictation
//! recording. The owner supplies the program; canopy only runs it. The audio
//! goes into a private temp file (owner-only, `.webm` or `.m4a`) that is
//! deleted when the run ends in any way. Neither the audio nor the text is
//! ever logged.

use std::io::Write;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::oneshot;

/// How long one transcription may run before its process group is killed.
pub const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(60);

/// Grace between SIGTERM and SIGKILL for a process group being stopped.
const KILL_GRACE: Duration = Duration::from_secs(1);

/// Why a transcription produced no text.
#[derive(Debug, PartialEq, Eq)]
pub enum RunError {
    /// The request was cancelled, or its device went away: no answer is due.
    Cancelled,
    /// The command failed; the message says what happened.
    Failed(String),
}

/// The temp-file extension for an accepted audio MIME type, or `None` when
/// the type is not one dictation records. Parameters after the first `;`
/// (`codecs=...`) are ignored.
pub fn audio_extension(mime: &str) -> Option<&'static str> {
    let base = mime.split(';').next().unwrap_or_default();
    match base.trim().to_ascii_lowercase().as_str() {
        "audio/webm" => Some("webm"),
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => Some("m4a"),
        _ => None,
    }
}

/// Run `command` on `audio` and return the trimmed text it printed.
///
/// The audio path is appended as the last argument and the program runs
/// without a shell. `cancel` resolving, or its sender being dropped, stops
/// the process group and returns [`RunError::Cancelled`].
pub async fn run(
    command: &[String],
    audio: &[u8],
    ext: &str,
    timeout: Duration,
    cancel: oneshot::Receiver<()>,
) -> Result<String, RunError> {
    let Some((program, args)) = command.split_first() else {
        return Err(RunError::Failed(
            "transcribe_command is not set".to_string(),
        ));
    };
    let mut temp = tempfile::Builder::new()
        .prefix("canopy-dictation-")
        .suffix(&format!(".{ext}"))
        .tempfile()
        .map_err(|_| RunError::Failed("could not create the audio temp file".to_string()))?;
    temp.write_all(audio)
        .and_then(|()| temp.flush())
        .map_err(|_| RunError::Failed("could not write the audio temp file".to_string()))?;
    let path = temp.path().to_path_buf();
    let child = spawn(program, args, &path)?;
    let outcome = wait_or_stop(child, timeout, cancel).await;
    // `temp` drops here, deleting the audio file on every path.
    drop(temp);
    outcome
}

fn spawn(program: &str, args: &[String], audio: &std::path::Path) -> Result<Child, RunError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .arg(audio)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    command
        .spawn()
        .map_err(|error| RunError::Failed(format!("transcribe_command could not start: {error}")))
}

/// What the wait loop saw first.
enum Ended {
    Exited(std::io::Result<ExitStatus>),
    TimedOut,
    Cancelled,
}

async fn wait_or_stop(
    mut child: Child,
    timeout: Duration,
    cancel: oneshot::Receiver<()>,
) -> Result<String, RunError> {
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let out_task = tokio::spawn(read_all(stdout));
    let err_task = tokio::spawn(read_all(stderr));
    let ended = {
        let mut cancel = cancel;
        tokio::select! {
            status = child.wait() => Ended::Exited(status),
            () = tokio::time::sleep(timeout) => Ended::TimedOut,
            _ = &mut cancel => Ended::Cancelled,
        }
    };
    let status = match ended {
        Ended::Exited(status) => status,
        Ended::TimedOut => {
            stop_group(&mut child, pid).await;
            out_task.abort();
            err_task.abort();
            return Err(RunError::Failed(format!(
                "transcribe_command timed out after {} seconds",
                timeout.as_secs()
            )));
        }
        Ended::Cancelled => {
            stop_group(&mut child, pid).await;
            return Err(RunError::Cancelled);
        }
    };
    // A child of the command can keep the pipes open after it exits; the
    // reads are bounded too, so the command cannot outlive its limits.
    let streams = async { (out_task.await, err_task.await) };
    match tokio::time::timeout(KILL_GRACE, streams).await {
        Ok((stdout, stderr)) => finish(
            status,
            &stdout.unwrap_or_default(),
            &stderr.unwrap_or_default(),
        ),
        Err(_) => {
            stop_group(&mut child, pid).await;
            Err(RunError::Failed(
                "transcribe_command left a process holding its output open".to_string(),
            ))
        }
    }
}

/// Stop the command's whole process group, then reap the direct child.
async fn stop_group(child: &mut Child, pid: Option<u32>) {
    if let Some(pid) = pid {
        crate::daemon::process::terminate_process_group_async(i64::from(pid), KILL_GRACE);
    }
    let _ = child.kill().await;
}

/// Turn the exit status and captured streams into the text or an error.
fn finish(
    status: std::io::Result<ExitStatus>,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<String, RunError> {
    let status = status.map_err(|error| {
        RunError::Failed(format!(
            "transcribe_command could not be waited on: {error}"
        ))
    })?;
    if !status.success() {
        return Err(RunError::Failed(exit_message(status, stderr)));
    }
    let text = String::from_utf8_lossy(stdout).trim().to_string();
    if text.is_empty() {
        return Err(RunError::Failed(
            "transcribe_command produced no text".to_string(),
        ));
    }
    Ok(text)
}

/// `transcribe_command exited with code N: <last stderr line>`.
fn exit_message(status: ExitStatus, stderr: &[u8]) -> String {
    let Some(code) = status.code() else {
        return "transcribe_command was stopped by a signal".to_string();
    };
    let text = String::from_utf8_lossy(stderr);
    let last = text.lines().rev().find(|line| !line.trim().is_empty());
    match last {
        Some(line) => format!(
            "transcribe_command exited with code {code}: {}",
            line.trim()
        ),
        None => format!("transcribe_command exited with code {code}"),
    }
}

async fn read_all<R: tokio::io::AsyncRead + Unpin>(reader: Option<R>) -> Vec<u8> {
    let Some(mut reader) = reader else {
        return Vec::new();
    };
    let mut buffer = Vec::new();
    let _ = reader.read_to_end(&mut buffer).await;
    buffer
}
