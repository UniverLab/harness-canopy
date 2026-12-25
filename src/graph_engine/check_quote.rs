//! Refusal of unsafely placed markers in check commands (audit finding F-10).
//!
//! [`render_check_command`](super::check_render::render_check_command) expands
//! the quoted markers as single-quoted shell words. Written inside double
//! quotes (`"{{spec_name}}"`) the value renders as `"'...'"`, and the shell
//! still expands `$(...)` and backticks coming from the spec name; single-
//! quoted text (`echo 'spec: {{spec_name}}'`, `sh -c 'echo {{spec_name}}'`)
//! breaks out the same way when the value carries its own quotes; and a
//! heredoc body expands `$(...)` with quotes inert. Such a command is
//! refused here, when the node is saved and again before it runs, instead of
//! running.

use super::check_reinterpret::reinterpreting_construct;
use super::check_render::CHECK_COMMAND_QUOTED_MARKERS;

/// Quoted marker to the `CANOPY_*` environment variable carrying the same
/// value, or `None` when there is none (`workdir`: the command already runs
/// in the workdir). One table so the refusal hint and its test share it.
pub(crate) const ENV_HINT: &[(&str, Option<&str>)] = &[
    ("graph_name", Some("CANOPY_GRAPH_NAME")),
    ("workdir", None),
    ("spec_id", Some("CANOPY_SPEC_ID")),
    ("spec_name", Some("CANOPY_SPEC_NAME")),
    ("spec_code", Some("CANOPY_SPEC_CODE")),
    ("spec_type", Some("CANOPY_SPEC_TYPE")),
    ("spec_scope", Some("CANOPY_SPEC_SCOPE")),
    ("spec_commit_message", Some("CANOPY_SPEC_COMMIT_MESSAGE")),
];

/// One shell-quoting context of the scanner stack.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Frame {
    Normal,
    Single,
    Double,
    Backtick,
    /// Inside `$(...)`: behaves as [`Frame::Normal`], counting nested
    /// parens so the frame pops at its own matching `)`.
    Subst(u32),
}

/// The refusal for the first unsafely placed marker in `command`, or `None`
/// when every quoted marker sits bare as its own word, as exactly the
/// `'{{x}}'` wrapper the renderer strips, or directly in a `$(...)` inside
/// double quotes. A marker anywhere else in single quotes (a value's own
/// quotes terminate the quote early, so `echo 'spec: {{x}}'` and
/// `sh -c 'echo {{x}}'` refuse the same way) is refused, as is any quoted
/// marker when the template holds a `<<` heredoc anywhere — refuse over
/// parse, since heredoc bodies expand `$(...)` with quotes inert. Raw
/// markers are never reported, and neither is `$CANOPY_*`
/// environment-variable use.
pub(crate) fn quoted_marker_error(command: &str) -> Option<String> {
    if let Some(name) = first_unescaped_marker(command) {
        if let Some(construct) = reinterpreting_construct(command) {
            return Some(reinterpreted_message(name, construct));
        }
    }
    if command.contains("<<") {
        if let Some(name) = first_unescaped_marker(command) {
            return Some(quoted_message(name, "heredoc"));
        }
    }
    let bytes = command.as_bytes();
    let mut stack = vec![Frame::Normal];
    let mut index = 0;
    while index < bytes.len() {
        if stack.last() == Some(&Frame::Single) {
            if let Some(name) = marker_at(command, index) {
                if is_exact_wrapper(bytes, index, name.len()) {
                    index += name.len() + 4;
                    continue;
                }
                return Some(quoted_message(name, "single quotes"));
            }
            if bytes[index] == b'\'' {
                stack.pop();
            }
            index += 1;
            continue;
        }
        if let Some(name) = marker_at(command, index) {
            if stack.last() == Some(&Frame::Double) {
                return Some(quoted_message(name, "double quotes"));
            }
            if stack.last() == Some(&Frame::Backtick) {
                return Some(quoted_message(name, "backticks"));
            }
            index += name.len() + 4;
            continue;
        }
        index = step(bytes, index, &mut stack);
    }
    None
}

/// First quoted-vocabulary `{{name}}` in `command`, skipping `\`-escaped
/// ones — the refuse-over-parse probe for heredoc bodies, where quoting
/// context is not worth modelling.
pub(super) fn first_unescaped_marker(command: &str) -> Option<&str> {
    let bytes = command.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index += 2;
            continue;
        }
        if let Some(name) = marker_at(command, index) {
            return Some(name);
        }
        index += 1;
    }
    None
}

/// Whether the marker at `index` is exactly `'{{name}}'` — the one wrapper
/// the renderer strips before quoting, so the only safe single-quoted
/// placement.
fn is_exact_wrapper(bytes: &[u8], index: usize, name_len: usize) -> bool {
    index.checked_sub(1).and_then(|prev| bytes.get(prev)) == Some(&b'\'')
        && bytes.get(index + name_len + 4) == Some(&b'\'')
}

/// `{{name}}` at `index` with `name` in the quoted vocabulary, else `None`.
/// A `\{{name}}` escape never reaches here: the backslash step skips the
/// second `{`, so the remainder cannot match the `{{` prefix.
fn marker_at(command: &str, index: usize) -> Option<&str> {
    let inner = command
        .get(index..)?
        .strip_prefix("{{")?
        .split("}}")
        .next()?;
    if inner.is_empty() || !CHECK_COMMAND_QUOTED_MARKERS.contains(&inner) {
        return None;
    }
    Some(inner)
}

/// Consume `bytes[index]` outside single quotes; return the next index.
pub(super) fn step(bytes: &[u8], index: usize, stack: &mut Vec<Frame>) -> usize {
    match bytes[index] {
        b'\\' => index + 2,
        // Inside double quotes a single quote is literal text (POSIX), so
        // `echo "it's {{spec_name}}"` keeps the marker inside `Double` and
        // is refused instead of hiding in a phantom `Single` frame.
        b'\'' if !matches!(stack.last(), Some(Frame::Double)) => {
            stack.push(Frame::Single);
            index + 1
        }
        b'"' => {
            if stack.last() == Some(&Frame::Double) {
                stack.pop();
            } else {
                stack.push(Frame::Double);
            }
            index + 1
        }
        b'`' => {
            if stack.last() == Some(&Frame::Backtick) {
                stack.pop();
            } else {
                stack.push(Frame::Backtick);
            }
            index + 1
        }
        // `$'...'` is literal inside double quotes, same as a bare `'`.
        b'$' if bytes.get(index + 1) == Some(&b'\'')
            && !matches!(stack.last(), Some(Frame::Double)) =>
        {
            stack.push(Frame::Single);
            index + 2
        }
        b'$' if bytes.get(index + 1) == Some(&b'(') => {
            stack.push(Frame::Subst(1));
            index + 2
        }
        b'(' if matches!(stack.last(), Some(Frame::Subst(_))) => {
            if let Some(Frame::Subst(depth)) = stack.pop() {
                stack.push(Frame::Subst(depth + 1));
            }
            index + 1
        }
        b')' if matches!(stack.last(), Some(Frame::Subst(_))) => {
            if let Some(Frame::Subst(depth)) = stack.pop() {
                if depth > 1 {
                    stack.push(Frame::Subst(depth - 1));
                }
            }
            index + 1
        }
        _ => index + 1,
    }
}

/// Build the refusal for `{{name}}` found inside `inside` (`double quotes`,
/// `backticks`, `single quotes`, or `heredoc`). The only builder of this
/// text, so every call site shares one contract: the safe placements are a
/// bare word or the `$CANOPY_*` variable, never single quotes.
fn quoted_message(name: &str, inside: &str) -> String {
    let mut message = format!(
        "marker {{{{{name}}}}} sits inside {inside}; markers expand to \
         single-quoted words, so write it bare as its own word"
    );
    if let Some(var) = env_hint(name) {
        message.push_str(&format!(" or read ${var} instead"));
    }
    message
}

/// Build the refusal for a quoted marker handed to a construct that runs its
/// text as shell (`construct` as named by [`reinterpreting_construct`]).
fn reinterpreted_message(name: &str, construct: &str) -> String {
    let advice = match env_hint(name) {
        Some(var) => format!("read ${var} as data instead"),
        None => "the command already runs in the workdir".to_string(),
    };
    format!(
        "marker {{{{{name}}}}} is handed to {construct}, which runs the value as \
         shell text; {advice}"
    )
}

/// The `CANOPY_*` variable carrying the value of marker `name`, if any.
fn env_hint(name: &str) -> Option<&'static str> {
    ENV_HINT
        .iter()
        .find(|(marker, _)| *marker == name)
        .and_then(|(_, var)| *var)
}

#[cfg(test)]
#[path = "check_quote_tests.rs"]
mod check_quote_tests;
