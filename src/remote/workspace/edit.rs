//! `read` and `edit` on files inside the jail.
//!
//! `edit` replaces one exact occurrence of a text. It refuses zero matches
//! and several matches, so the change is always unambiguous, and it writes
//! through a temporary file that is renamed over the target.

use std::fs;
use std::io::Write as _;
use std::path::Path;

/// Replace the single occurrence of `find` in `content` with `replace`.
/// Zero or several occurrences are errors that say how many were found.
pub fn apply_edit(content: &str, find: &str, replace: &str) -> Result<String, String> {
    if find.is_empty() {
        return Err("'find' must not be empty".to_string());
    }
    match content.matches(find).count() {
        0 => Err("no match: the text to find does not occur in the file".to_string()),
        1 => Ok(content.replacen(find, replace, 1)),
        count => Err(format!(
            "{count} matches: the text to find must occur exactly once"
        )),
    }
}

/// Write `content` to `path` atomically: a temporary file next to the target
/// is written, synced, then renamed over it.
pub fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "target has no parent directory".to_string())?;
    let tmp = parent.join(format!(
        ".{}.canopy-edit-tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file")
    ));
    let mut file = fs::File::create(&tmp).map_err(|err| format!("cannot write: {err}"))?;
    file.write_all(content.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|err| format!("cannot write: {err}"))?;
    fs::rename(&tmp, path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("cannot replace the file: {err}")
    })
}

/// The 1-based inclusive line range `[from, to]` of `content`. A missing
/// `from` is 1; a missing `to` is the last line. Out-of-range bounds are
/// clamped, so an over-long request returns what exists.
pub fn read_range(content: &str, from: Option<usize>, to: Option<usize>) -> String {
    let start = from.unwrap_or(1).max(1);
    let end = to.unwrap_or(usize::MAX);
    content
        .lines()
        .enumerate()
        .filter(|(index, _)| {
            let line = index + 1;
            line >= start && line <= end
        })
        .map(|(_, text)| text)
        .collect::<Vec<_>>()
        .join("\n")
}
