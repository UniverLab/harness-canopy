//! PIL protocol gate: the protocol lives only in harness global files.
//! The repo carries no protocol copy, `scripts/check-pil-protocol.sh`
//! fails on live markers, and `docs/global-harness-pil.md` ships the
//! canonical snippet with every install location.

use std::path::PathBuf;
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn gate_output(root: &std::path::Path) -> std::process::Output {
    Command::new("bash")
        .arg(repo_root().join("scripts/check-pil-protocol.sh"))
        .env("PIL_GATE_ROOT", root)
        .output()
        .expect("the PIL gate script must run under bash")
}

#[test]
fn gate_passes_on_clean_tree() {
    let out = gate_output(&repo_root());
    assert!(
        out.status.success(),
        "PIL gate must pass on the clean tree:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn gate_fails_on_planted_marker() {
    let fixture = std::env::temp_dir().join(format!("pil-gate-{}", std::process::id()));
    let docs = fixture.join("docs");
    std::fs::create_dir_all(&docs).expect("fixture docs/ must be creatable");
    std::fs::write(
        docs.join("planted.md"),
        "Start every task by calling sync_broadcast(kind=\"info\").\n",
    )
    .expect("planted marker must be writable");
    let out = gate_output(&fixture);
    std::fs::remove_dir_all(&fixture).ok();
    assert!(
        !out.status.success(),
        "PIL gate must fail on a planted sync_broadcast marker"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("sync_broadcast"),
        "the failure must name the marker, got:\n{stderr}"
    );
}

#[test]
fn shipped_snippet_is_complete() {
    let text = std::fs::read_to_string(repo_root().join("docs/global-harness-pil.md"))
        .expect("docs/global-harness-pil.md must exist");
    for needle in [
        "intelligence_get_context",
        "intelligence_search",
        "intelligence_upsert",
        "~/.claude/CLAUDE.md",
        "~/.config/opencode/AGENTS.md",
        "~/.codex/AGENTS.md",
        "~/.gemini/GEMINI.md",
    ] {
        assert!(text.contains(needle), "snippet must contain `{needle}`");
    }
}
