//! Guard: no default-suite test may start a harness CLI from the real `PATH`.
//!
//! A static scan of `src/` and `tests/`, over every fn body. A fn is an
//! offender when it (a) starts a real muse by one of the real-muse helpers,
//! or (b) spawns through the hub or reconcile (a spawn call) while naming a
//! harness CLI and without a PATH double in place. An offending `#[test]`
//! fails the gate, naming the test. The opt-in real-CLI tests carry
//! `#[ignore]` and run only through
//! `cargo nextest run --run-ignored only real_muse`.
//!
//! Limits (static, not runtime): it recognises the spawn and double
//! entry points listed below by name. A helper that spawns and is reached
//! from a default test through a differently named call is not seen. The
//! runtime resolution of `PATH` is not checked.
//! The needles are built with `concat!` so this file never matches itself.

use std::path::{Path, PathBuf};

const TEST_ATTR: &str = concat!("#[", "test]");
const IGNORE_ATTR: &str = concat!("#[", "ignore");

/// Real-muse entry points: a default-suite fn naming one starts a real muse.
const REAL_STARTERS: &[&str] = &[
    concat!("find_real_", "muse("),
    concat!("real_", "muse("),
    concat!("ScratchMuse::", "setup("),
    concat!("Command::new(\"", "muse\")"),
    concat!("which(\"", "muse\")"),
];

/// Calls that spawn a harness through the hub or the startup reconcile.
const SPAWN_CALLS: &[&str] = &[
    concat!("hub.", "spawn("),
    concat!("KillGuard::", "spawn("),
    concat!("reconcile_", "at_startup("),
    concat!("spawn_resumed_or_", "fresh("),
];

/// Harness CLI names a spawn may carry. A spawn names its harness as a call
/// argument (`agent_spawn("muse"`) or a struct field (`cli: "muse"`), so
/// DB-row fixtures that merely mention a name do not count.
const HARNESS_NAMES: &[&str] = &["muse", "claude", "opencode"];

/// Markers that a PATH double, or a hub override to a stub binary, is in
/// place for the fn's spawns.
const PATH_DOUBLE_MARKERS: &[&str] = &[
    concat!("PathGuard::", "prepend("),
    concat!(".path_", "guard()"),
    concat!("ScratchMuse::", "setup("),
    concat!("muse_double::", "install("),
    concat!(".set_command_", "override("),
];

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.is_dir() {
            rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// The `{` opening the body of the fn whose signature starts at `from`, and
/// the byte just past its matching `}`. `None` for a bodiless declaration.
fn body_range(src: &str, from: usize) -> Option<(usize, usize)> {
    let rest = &src[from..];
    let open = from + rest.find('{')?;
    if rest.find(';').is_some_and(|semi| semi < open - from) {
        return None;
    }
    let mut depth = 0usize;
    for (offset, ch) in src[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((open, open + offset + 1));
                }
            }
            _ => {}
        }
    }
    None
}

/// The fn name for a `fn ` keyword at `at`.
fn fn_name(src: &str, at: usize) -> String {
    src[at + 3..]
        .chars()
        .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
        .collect()
}

/// Whether a fn body spawns a harness it names with no PATH double in place.
fn spawns_unguarded_harness(body: &str) -> bool {
    let spawns = SPAWN_CALLS.iter().any(|call| body.contains(call));
    let names = HARNESS_NAMES.iter().any(|name| {
        body.contains(&format!("(\"{name}\"")) || body.contains(&format!("cli: \"{name}\""))
    });
    let doubled = PATH_DOUBLE_MARKERS.iter().any(|mark| body.contains(mark));
    spawns && names && !doubled
}

/// The attributes and signature in front of a fn at `at` (back to the
/// previous item), up to its body at `open`.
fn header(src: &str, at: usize, open: usize) -> &str {
    let item_start = src[..at].rfind("}\n").map_or(0, |pos| pos + 2);
    &src[item_start..open]
}

/// Scan one file. Counts every `#[test]` seen and records the offenders.
/// A real-muse starter is an offence only in a `#[test]` (a helper such as
/// `ScratchMuse::setup` is reached only from ignored tests); a spawn that
/// names a harness is an offence in any fn.
fn scan(file: &Path, src: &str, tests: &mut usize, offenders: &mut Vec<String>) {
    *tests += src.match_indices(TEST_ATTR).count();
    for (at, _) in src.match_indices("fn ") {
        let word_start = src[..at]
            .chars()
            .next_back()
            .is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
        if !word_start {
            continue;
        }
        let Some((open, end)) = body_range(src, at) else {
            continue;
        };
        let head = header(src, at, open);
        if head.contains(IGNORE_ATTR) {
            continue;
        }
        let body = &src[open..end];
        let real_in_test =
            head.contains(TEST_ATTR) && REAL_STARTERS.iter().any(|needle| body.contains(needle));
        if real_in_test || spawns_unguarded_harness(body) {
            offenders.push(format!("{}::{}", file.display(), fn_name(src, at)));
        }
    }
}

#[test]
fn default_suite_tests_never_start_a_real_harness_cli() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    for dir in ["src", "tests"] {
        rs_files(&root.join(dir), &mut files);
    }
    files.sort();

    let mut tests = 0;
    let mut offenders = Vec::new();
    for file in &files {
        let Ok(src) = std::fs::read_to_string(file) else {
            continue;
        };
        scan(file, &src, &mut tests, &mut offenders);
    }
    assert!(tests > 0, "the guard must see the suite's tests");
    assert!(
        offenders.is_empty(),
        "these default-suite fns start a real harness CLI from PATH; make the \
         test #[ignore] (opt-in) or put a PATH double in place: {}",
        offenders.join(", ")
    );
}
