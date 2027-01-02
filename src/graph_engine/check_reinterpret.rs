//! Refusal of a check command that hands a marker to a second shell.
//!
//! A quoted marker expands to a single-quoted word, which is safe as long as
//! the shell that reads it treats the value as data. `sh -c`, `eval`, `ssh`
//! and a shell fed by a pipe read the value again as shell text, so the value
//! would run as code. [`reinterpreting_construct`] names the first such
//! construct in a command; [`quoted_marker_error`](super::quoted_marker_error)
//! refuses the command when a quoted marker sits in it. The check is
//! deliberately coarse: a doubtful command is refused rather than parsed
//! precisely.

use super::check_quote::{step, Frame};

/// Programs that consume a command word after them and run it, so they do
/// not change which word is the command.
const WRAPPERS: &[&str] = &[
    "env", "exec", "command", "nohup", "sudo", "time", "nice", "timeout", "xargs",
];

/// Shell keywords and grouping tokens that precede the command they wrap
/// (`if sh -c …`, `! eval …`, `{ eval …; }`).
const KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "do", "while", "until", "!", "{",
];

/// `find` actions that run the words after them as a command (`-exec sh -c …`).
const EXEC_FLAGS: &[&str] = &["-exec", "-execdir", "-ok", "-okdir"];

/// Shells whose `-c` flag reads its program text from the next word.
const SHELLS: &[&str] = &["sh", "bash", "dash", "zsh", "ksh"];

/// One command segment: the text between shell separators, and whether it
/// began right after a `|`.
struct Segment {
    text: String,
    after_pipe: bool,
}

/// The first construct in `command` that hands its text to another shell,
/// as a phrase for the refusal (`` `sh -c` ``, `` `eval` ``, `` `ssh` `` or
/// `a shell fed by a pipe`), or `None` when no segment does.
pub(crate) fn reinterpreting_construct(command: &str) -> Option<&'static str> {
    segments(command).iter().find_map(segment_construct)
}

/// Split `command` into segments at the boundaries of [`boundary_at`]; a
/// `\x` escape is skipped as [`step`] does.
fn segments(command: &str) -> Vec<Segment> {
    let bytes = command.as_bytes();
    let mut stack = vec![Frame::Normal];
    let mut done = Vec::new();
    let mut current = String::new();
    let mut pipe = false;
    let mut index = 0;
    while index < bytes.len() {
        let boundary = boundary_at(bytes, index, stack.last());
        if let Some(after_pipe) = boundary {
            done.push(Segment {
                text: std::mem::take(&mut current),
                after_pipe: pipe,
            });
            pipe = after_pipe;
        }
        let next = step(bytes, index, &mut stack).min(bytes.len());
        if boundary.is_none() {
            current.push_str(&String::from_utf8_lossy(&bytes[index..next]));
        }
        index = next;
    }
    done.push(Segment {
        text: current,
        after_pipe: pipe,
    });
    done
}

/// Whether a segment starts at `index`, and if so whether it follows a `|`.
/// `$(` and backticks are live everywhere but single quotes; the separators
/// only outside double quotes too. `None` when `index` is not a boundary.
fn boundary_at(bytes: &[u8], index: usize, top: Option<&Frame>) -> Option<bool> {
    if matches!(top, Some(Frame::Single)) {
        return None;
    }
    let substitution = match bytes[index] {
        b'`' => true,
        b'$' => bytes.get(index + 1) == Some(&b'('),
        _ => false,
    };
    if substitution {
        return Some(false);
    }
    if matches!(top, Some(Frame::Double)) {
        return None;
    }
    match bytes[index] {
        b'|' => Some(true),
        b';' | b'&' | b'\n' | b'(' | b')' => Some(false),
        _ => None,
    }
}

/// The construct a segment hands its text to, if any. Command positions are
/// the first word that is not a wrapper, option or keyword, and the word
/// after each `find` exec action.
fn segment_construct(segment: &Segment) -> Option<&'static str> {
    let tokens: Vec<&str> = segment.text.split_whitespace().collect();
    let first = tokens.iter().position(|token| !is_skipped(token));
    let after_exec = tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| EXEC_FLAGS.contains(token))
        .map(|(index, _)| index + 1);
    first
        .into_iter()
        .chain(after_exec)
        .filter(|&index| index < tokens.len())
        .find_map(|index| command_construct(&tokens[index..], segment.after_pipe))
}

/// The construct named by `words`, whose first word is the command.
fn command_construct(words: &[&str], after_pipe: bool) -> Option<&'static str> {
    let rest = &words[1..];
    match command_word(words[0]).as_str() {
        "eval" => Some("`eval`"),
        "ssh" => Some("`ssh`"),
        word if SHELLS.contains(&word) => {
            if rest.iter().any(|token| is_c_flag(token)) {
                Some("`sh -c`")
            } else if after_pipe {
                Some("a shell fed by a pipe")
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Tokens that precede the command word and do not name it: wrapper
/// programs, keywords, options, assignments and numbers (`timeout 5 sh`).
fn is_skipped(token: &str) -> bool {
    token.starts_with('-')
        || token.contains('=')
        || (!token.is_empty() && token.bytes().all(|byte| byte.is_ascii_digit()))
        || WRAPPERS.contains(&command_word(token).as_str())
        || KEYWORDS.contains(&token)
}

/// The program name of `token`: the part after the last `/`, without quotes.
fn command_word(token: &str) -> String {
    let base = token.rsplit('/').next().unwrap_or(token);
    base.trim_matches(|c| c == '"' || c == '\'').to_string()
}

/// A short option group ending in or containing `c`, such as `-c` or `-lc`,
/// but not a long option.
fn is_c_flag(token: &str) -> bool {
    token.strip_prefix('-').is_some_and(|flags| {
        !flags.starts_with('-')
            && !flags.is_empty()
            && flags.bytes().all(|byte| byte.is_ascii_alphabetic())
            && flags.contains('c')
    })
}

#[cfg(test)]
#[path = "check_reinterpret_tests.rs"]
mod check_reinterpret_tests;
