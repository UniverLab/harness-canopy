//! Format double for the `muse` CLI, one per known format version.
//!
//! The double is a POSIX shell script that reproduces what canopy reads
//! from a real muse: the `--version` line, the `--help` text (no
//! `--session-id` flag), the saved `session.jsonl` with its workspace root,
//! the `resume <ref>` failure text, and the live session entry an
//! interactive spawn leaves behind. The live entry differs per version:
//!
//! * 1.4: `<store>/YYYY/MM/DD/<uuid>/.session.lock` holding `pid=<pid>`;
//! * 1.5: `<data>/muse/runtime/muse/sessions/<uuid>.json` holding
//!   `process_generation_hint` `pid=<pid>` and the `session_id`.
//!
//! Every spawn and resume is appended to `<root>/argv.log` (exec is not:
//! canopy never spawns it). The store lives under
//! the `data_root` the double is installed with (`<data_root>/muse/sessions`),
//! never under the real `HOME` or `XDG_DATA_HOME`.

use std::path::{Path, PathBuf};

/// A known muse format version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuseVersion {
    V1_4,
    V1_5,
}

impl MuseVersion {
    /// Short label for test names and messages.
    pub fn label(self) -> &'static str {
        match self {
            MuseVersion::V1_4 => "1.4",
            MuseVersion::V1_5 => "1.5",
        }
    }

    /// The `--version` line prefix this version prints.
    pub fn version_prefix(self) -> &'static str {
        match self {
            MuseVersion::V1_4 => "muse 1.4.",
            MuseVersion::V1_5 => "muse 1.5.",
        }
    }

    fn version_line(self) -> &'static str {
        match self {
            MuseVersion::V1_4 => "muse 1.4.14",
            MuseVersion::V1_5 => "muse 1.5.4",
        }
    }

    fn live_marker(self) -> &'static str {
        match self {
            MuseVersion::V1_4 => "14",
            MuseVersion::V1_5 => "15",
        }
    }
}

/// The argv log the double appends to, under the install `root`.
pub fn argv_log(root: &Path) -> PathBuf {
    root.join("argv.log")
}

/// Install a double of `version` under `root` (created if missing), storing
/// sessions under `data_root`. Returns the path of the `muse` binary, which
/// lives in `root/shim/` so it can be prepended to `PATH` alone.
pub fn install(root: &Path, data_root: &Path, version: MuseVersion) -> PathBuf {
    let shim = root.join("shim");
    std::fs::create_dir_all(&shim).expect("muse double shim dir");
    let bin = shim.join("muse");
    std::fs::write(&bin, script(version, root, data_root)).expect("write muse double");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755))
            .expect("chmod muse double");
    }
    bin
}

fn quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

fn script(version: MuseVersion, root: &Path, data_root: &Path) -> String {
    format!(
        r#"#!/bin/sh
# muse {label} format double. Generated; see tests/support/muse_double.rs.
LOG={log}
DATA={data}
VER={marker}
STORE="$DATA/muse/sessions"
RUNTIME="$DATA/muse/runtime/muse/sessions"

new_id() {{
  cat /proc/sys/kernel/random/uuid 2>/dev/null || echo "uuid-$(date +%s%N)-$$"
}}

log_call() {{
  printf '%s\n' "$*" >> "$LOG"
}}

go_live() {{
  if [ "$VER" = 14 ]; then
    mkdir -p "$2"
    printf 'pid=%s\nhost=TEST\n' "$$" > "$2/.session.lock"
  else
    mkdir -p "$RUNTIME"
    printf '{{"session_id":"%s","process_generation_hint":"pid=%s"}}\n' "$1" "$$" > "$RUNTIME/$1.json"
  fi
  exec sleep 30
}}

fail_no_log() {{
  echo "muse: $1 has no saved log" >&2
  exit 1
}}

ARGS="$*"
cmd=
while [ $# -gt 0 ]; do
  case "$1" in
    --version) echo "{version_line}"; exit 0 ;;
    --help|-h) echo "usage: muse [--provider <name>] [--trust-workspace] <command>"; exit 0 ;;
    --provider) shift ;;
    --trust-workspace) ;;
    exec|resume) cmd=$1; shift; break ;;
  esac
  shift
done

case "$cmd" in
  exec)
    dir="$STORE/$(date +%Y/%m/%d)/$(new_id)"
    mkdir -p "$dir"
    printf '{{"payload":{{"workspace_root":"%s"}}}}\n' "$PWD" > "$dir/session.jsonl"
    exit 0
    ;;
  resume)
    if [ "$1" = "--help" ]; then
      echo "usage: muse resume <session-ref> (root options may appear on either side of resume)"
      exit 0
    fi
    log_call "resume $*"
    ref=$1
    if [ "$ref" = "--last" ]; then
      log=$(find "$STORE" -name session.jsonl 2>/dev/null | head -n 1)
      [ -n "$log" ] || fail_no_log "the most recent session"
      id=$(basename "$(dirname "$log")")
    else
      log=$(find "$STORE" -path "*/$ref/session.jsonl" 2>/dev/null | head -n 1)
      [ -n "$log" ] || fail_no_log "$ref"
      id=$ref
    fi
    go_live "$id" "$(dirname "$log")"
    ;;
  *)
    log_call "$ARGS"
    id=$(new_id)
    dir="$STORE/$(date +%Y/%m/%d)/$id"
    go_live "$id" "$dir"
    ;;
esac
"#,
        label = version.label(),
        log = quote(&argv_log(root)),
        data = quote(data_root),
        marker = version.live_marker(),
        version_line = version.version_line(),
    )
}
