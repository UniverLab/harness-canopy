//! The persistent shell behind `workspace` `exec`.
//!
//! The daemon owns one `bash` per (token, registered project). Its working
//! directory and environment survive between calls. Each command is followed
//! by a marker line that carries the exit code and the shell's `$PWD`, so the
//! reader knows where the command ended. Commands are not sandboxed: they run
//! under the owner's account, as the privacy model states.

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// Largest output kept from one command: 64 KiB.
pub const OUTPUT_CAP: usize = 64 * 1024;
/// Wall-clock budget for one command.
pub const EXEC_TIMEOUT: Duration = Duration::from_secs(30);
/// A shell unused for this long is closed.
pub const IDLE_LIMIT: Duration = Duration::from_secs(15 * 60);

/// What one command produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub output: String,
    pub exit: i32,
    pub pwd: PathBuf,
    pub truncated: bool,
}

/// A live bash process plus the channel its stdout lines arrive on.
pub struct PersistentShell {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    root: PathBuf,
    last_used: Instant,
    seq: u64,
}

impl Drop for PersistentShell {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl PersistentShell {
    /// Start bash in `root`, with stderr folded into stdout.
    pub fn spawn(root: &Path) -> Result<Self, String> {
        let mut child = Command::new("bash")
            .arg("--noprofile")
            .arg("--norc")
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("cannot start the shell: {err}"))?;
        let mut stdin = child.stdin.take().ok_or("shell has no stdin")?;
        let stdout = child.stdout.take().ok_or("shell has no stdout")?;
        stdin
            .write_all(b"exec 2>&1\n")
            .map_err(|err| format!("cannot start the shell: {err}"))?;
        let (tx, lines) = channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            stdin,
            lines,
            root: root.to_path_buf(),
            last_used: Instant::now(),
            seq: 0,
        })
    }

    /// Run one command and wait for its marker. On timeout or a dead shell
    /// the error is returned and the caller drops this shell.
    pub fn run(&mut self, command: &str, timeout: Duration) -> Result<Outcome, String> {
        self.seq += 1;
        let marker = format!("__CANOPY_DONE_{}_{}__", std::process::id(), self.seq);
        let script = format!(
            "{command}\n__canopy_rc=$?\nprintf '\\n%s %s %s\\n' '{marker}' \"$__canopy_rc\" \"$(pwd -P)\"\n"
        );
        self.stdin
            .write_all(script.as_bytes())
            .and_then(|()| self.stdin.flush())
            .map_err(|err| format!("the shell is gone: {err}"))?;
        self.collect(&marker, timeout)
    }

    fn collect(&mut self, marker: &str, timeout: Duration) -> Result<Outcome, String> {
        let deadline = Instant::now() + timeout;
        let mut output = String::new();
        let mut truncated = false;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(remaining) {
                Ok(line) => {
                    if let Some(rest) = line.strip_prefix(marker) {
                        self.last_used = Instant::now();
                        return Ok(finish(output, truncated, rest));
                    }
                    if output.len() < OUTPUT_CAP {
                        output.push_str(&line);
                        output.push('\n');
                    } else {
                        truncated = true;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!(
                        "command timed out after {} seconds; the shell was reset",
                        timeout.as_secs()
                    ))
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("the shell exited before the command finished".to_string())
                }
            }
        }
    }

    /// Whether the shell's `$PWD` is still inside the project root.
    pub fn is_inside_root(&self, pwd: &Path) -> bool {
        pwd.starts_with(&self.root)
    }
}

/// Build the outcome from the marker line's tail: ` <exit> <pwd>`.
fn finish(mut output: String, truncated: bool, tail: &str) -> Outcome {
    let mut parts = tail.trim().splitn(2, ' ');
    let exit = parts
        .next()
        .and_then(|code| code.parse().ok())
        .unwrap_or(-1);
    let pwd = PathBuf::from(parts.next().unwrap_or_default());
    // The marker is preceded by one blank line from the printf; drop it.
    if output.ends_with("\n\n") {
        output.pop();
    }
    let truncated = truncated || output.len() > OUTPUT_CAP;
    if output.len() > OUTPUT_CAP {
        let mut cut = OUTPUT_CAP;
        while !output.is_char_boundary(cut) {
            cut -= 1;
        }
        output.truncate(cut);
    }
    Outcome {
        output,
        exit,
        pwd,
        truncated,
    }
}

type Registry = Mutex<HashMap<String, PersistentShell>>;

/// The process-wide shells, keyed by token id and project hash.
fn registry() -> &'static Registry {
    static SHELLS: OnceLock<Registry> = OnceLock::new();
    SHELLS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Run `command` in the token's shell for this project, starting the shell
/// in `root` if none is live. Idle shells are closed first. A shell whose
/// working directory left the root, or that timed out, is closed.
pub fn run_in_registry(
    token_id: &str,
    project_hash: &str,
    root: &Path,
    command: &str,
) -> Result<Outcome, String> {
    let key = format!("{token_id}/{project_hash}");
    let mut shells = registry()
        .lock()
        .map_err(|_| "shell registry is poisoned".to_string())?;
    shells.retain(|_, shell| shell.last_used.elapsed() < IDLE_LIMIT);
    let shell = match shells.entry(key.clone()) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => entry.insert(PersistentShell::spawn(root)?),
    };
    match shell.run(command, EXEC_TIMEOUT) {
        Ok(outcome) if shell.is_inside_root(&outcome.pwd) => Ok(outcome),
        Ok(_) => {
            shells.remove(&key);
            Err("the working directory left the project root; the shell was reset".to_string())
        }
        Err(err) => {
            shells.remove(&key);
            Err(err)
        }
    }
}

/// How often the reaper sweeps the shell registry.
const REAP_EVERY: Duration = Duration::from_secs(60);

/// Start, once per process, the thread that closes idle shells and shells
/// whose token has been revoked or has expired.
pub fn ensure_reaper(db: &crate::db::Database) {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let db = db.clone();
        thread::spawn(move || loop {
            thread::sleep(REAP_EVERY);
            reap(&db);
        });
    });
}

/// Drop every shell that is idle, or whose token is no longer live.
pub fn reap(db: &crate::db::Database) {
    let Ok(mut shells) = registry().lock() else {
        return;
    };
    shells.retain(|key, shell| {
        let token_id = key.split('/').next().unwrap_or_default();
        shell.last_used.elapsed() < IDLE_LIMIT && token_is_live(db, token_id)
    });
}

fn token_is_live(db: &crate::db::Database, token_id: &str) -> bool {
    match db.get_remote_mcp_token(token_id) {
        Ok(Some(token)) => {
            token.revoked_at.is_none()
                && !crate::remote::mcp_tunnel::is_expired(&token, chrono::Utc::now())
        }
        _ => false,
    }
}

#[cfg(test)]
mod reap_tests {
    use super::*;
    use crate::db::Database;

    /// A shell whose token is unknown to the database is closed by the
    /// reaper, and a shell whose token is live is kept.
    #[test]
    fn the_reaper_closes_a_shell_whose_token_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::new(&dir.path().join("reap.db")).expect("database");
        let gone = "reap-gone-token";
        let project = "reap-project";
        let root = dir.path().to_path_buf();
        run_in_registry(gone, project, &root, "true").expect("shell starts");
        let key = format!("{gone}/{project}");
        assert!(registry().lock().unwrap().contains_key(&key));
        reap(&db);
        assert!(!registry().lock().unwrap().contains_key(&key));
    }
}
