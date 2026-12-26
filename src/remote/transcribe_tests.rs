//! `transcribe::run`: success, failure, timeout, cancel, and the audio file's
//! lifetime. Each test writes its own `/bin/sh` script in a temp dir.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use super::transcribe::{audio_extension, run, RunError};

const LONG: Duration = Duration::from_secs(20);

fn script(dir: &Path, body: &str) -> Vec<String> {
    let path = dir.join("transcriber.sh");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write script");
    vec!["/bin/sh".to_string(), path.display().to_string()]
}

async fn run_with(command: &[String], timeout: Duration) -> Result<String, RunError> {
    let (_stop, stopped) = oneshot::channel();
    run(command, b"audio-bytes", "webm", timeout, stopped).await
}

#[tokio::test]
async fn success_returns_the_trimmed_stdout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let command = script(dir.path(), "printf '  hello world \\n'");
    assert_eq!(
        run_with(&command, LONG).await,
        Ok("hello world".to_string())
    );
}

#[tokio::test]
async fn the_audio_path_is_the_last_argument_with_its_extension_and_is_deleted_after() {
    let dir = tempfile::tempdir().expect("tempdir");
    let seen = dir.path().join("seen.txt");
    let body = format!("printf '%s' \"$1\" > '{}'; printf ok", seen.display());
    let command = script(dir.path(), &body);
    assert_eq!(run_with(&command, LONG).await, Ok("ok".to_string()));
    let audio = PathBuf::from(std::fs::read_to_string(&seen).expect("script saw the path"));
    assert!(audio.to_string_lossy().ends_with(".webm"));
    assert!(
        !audio.exists(),
        "the audio temp file is deleted after the run"
    );
}

#[tokio::test]
async fn a_nonzero_exit_names_the_code_and_the_last_stderr_line() {
    let dir = tempfile::tempdir().expect("tempdir");
    let command = script(dir.path(), "echo first >&2; echo boom >&2; exit 3");
    assert_eq!(
        run_with(&command, LONG).await,
        Err(RunError::Failed(
            "transcribe_command exited with code 3: boom".to_string()
        ))
    );
}

#[tokio::test]
async fn empty_text_is_an_error_even_on_exit_zero() {
    let dir = tempfile::tempdir().expect("tempdir");
    let command = script(dir.path(), "printf '  \\n'; exit 0");
    assert_eq!(
        run_with(&command, LONG).await,
        Err(RunError::Failed(
            "transcribe_command produced no text".to_string()
        ))
    );
}

#[tokio::test]
async fn an_empty_command_is_refused_without_running_anything() {
    assert_eq!(
        run_with(&[], LONG).await,
        Err(RunError::Failed(
            "transcribe_command is not set".to_string()
        ))
    );
}

#[tokio::test]
async fn a_command_past_the_timeout_is_stopped_and_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let command = script(dir.path(), "sleep 30");
    let started = Instant::now();
    let result = run_with(&command, Duration::from_millis(200)).await;
    assert!(
        matches!(&result, Err(RunError::Failed(message)) if message.contains("timed out")),
        "got {result:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the timeout fired promptly"
    );
}

#[tokio::test]
async fn a_child_left_holding_the_output_does_not_hold_the_run_open() {
    let dir = tempfile::tempdir().expect("tempdir");
    let command = script(dir.path(), "sleep 30 &\nprintf done");
    let started = Instant::now();
    let result = run_with(&command, LONG).await;
    assert!(
        matches!(&result, Err(RunError::Failed(message)) if message.contains("holding its output")),
        "got {result:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the run ended without waiting for the stray child"
    );
}

#[tokio::test]
async fn a_cancel_stops_the_running_command_and_its_process() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pid_file = dir.path().join("pid");
    let command = script(
        dir.path(),
        &format!("echo $$ > '{}'; sleep 30", pid_file.display()),
    );
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn({
        let command = command.clone();
        async move { run(&command, b"audio", "m4a", LONG, stopped).await }
    });
    let pid = wait_for_pid(&pid_file).await;
    stop.send(()).expect("the run is still waiting");
    assert_eq!(task.await.expect("task joins"), Err(RunError::Cancelled));
    assert!(!process_alive(pid), "the transcriber process is gone");
}

#[tokio::test]
async fn dropping_the_stop_sender_cancels_too() {
    let dir = tempfile::tempdir().expect("tempdir");
    let command = script(dir.path(), "sleep 30");
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(async move { run(&command, b"audio", "webm", LONG, stopped).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(stop);
    assert_eq!(task.await.expect("task joins"), Err(RunError::Cancelled));
}

#[test]
fn only_the_dictation_audio_types_are_accepted() {
    assert_eq!(audio_extension("audio/webm"), Some("webm"));
    assert_eq!(audio_extension("audio/mp4"), Some("m4a"));
    assert_eq!(audio_extension("audio/x-m4a"), Some("m4a"));
    assert_eq!(audio_extension("text/plain"), None);
    assert_eq!(audio_extension(""), None);
}

#[test]
fn codec_parameters_after_the_semicolon_are_ignored() {
    assert_eq!(audio_extension("audio/webm;codecs=opus"), Some("webm"));
    assert_eq!(audio_extension("audio/webm; codecs=opus"), Some("webm"));
    assert_eq!(audio_extension("AUDIO/WEBM;codecs=opus"), Some("webm"));
    assert_eq!(audio_extension("audio/mp4;codecs=mp4a.40.2"), Some("m4a"));
}

#[test]
fn a_codec_parameter_does_not_accept_a_rejected_type() {
    assert_eq!(audio_extension("text/plain;codecs=opus"), None);
    assert_eq!(audio_extension(";codecs=opus"), None);
    assert_eq!(audio_extension("audio/ogg;codecs=opus"), None);
    assert_eq!(audio_extension(""), None);
}

async fn wait_for_pid(file: &Path) -> i32 {
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(file) {
            if let Ok(pid) = text.trim().parse() {
                return pid;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the script never wrote its pid");
}

fn process_alive(pid: i32) -> bool {
    // Signal 0 only checks that the pid exists; it sends nothing.
    std::process::Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .status()
        .is_ok_and(|status| status.success())
}
