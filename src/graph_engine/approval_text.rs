//! Readable plain-text rendering of JSON values for the approval review.
//! `render_approval_templates` (see `super::approval`) interpolates
//! `{{output:<Name>}}`, `{{previous_output}}` and `{{previous_feedback}}`
//! through [`readable_text`] instead of pretty-printed JSON, so the
//! Approval Review modal shows indented `key: value` lines rather than
//! raw JSON. Only approval rendering uses this; router and agent
//! prompts are untouched.
use serde_json::Value;

/// Render `value` as indented plain text with no braces, quotes or
/// commas (except the `{}` / `[]` markers for empty containers):
/// an object prints one `key: value` line per key, a nested object or
/// array prints `key:` followed by its content indented two spaces, an
/// array item prints as `- ` followed by its content with continuation
/// lines indented, a string prints without quotes (a multi-line string
/// prints on the lines below its key indented two spaces), numbers and
/// booleans print as written, `null` prints `(none)`, an empty object
/// prints `{}` and an empty array `[]` on the key's line, and a
/// top-level string prints as is.
pub(crate) fn readable_text(value: &Value) -> String {
    match value {
        Value::Null => "(none)".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        Value::Array(items) => {
            if items.is_empty() {
                return "[]".to_string();
            }
            array_item_lines(items, 0).join("\n")
        }
        Value::Object(map) => {
            if map.is_empty() {
                return "{}".to_string();
            }
            object_lines(map, 0).join("\n")
        }
    }
}

/// Two spaces per nesting depth.
fn pad(depth: usize) -> String {
    "  ".repeat(depth)
}

/// Lines for the entries of `map`, each prefixed with `pad(depth)`.
fn object_lines(map: &serde_json::Map<String, Value>, depth: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for (key, value) in map {
        lines.extend(entry_lines(key, value, depth));
    }
    lines
}

/// Lines for one `key`/`value` entry at `depth`.
fn entry_lines(key: &str, value: &Value, depth: usize) -> Vec<String> {
    let prefix = pad(depth);
    match value {
        Value::Null => vec![format!("{prefix}{key}: (none)")],
        Value::Bool(flag) => vec![format!("{prefix}{key}: {flag}")],
        Value::Number(number) => vec![format!("{prefix}{key}: {number}")],
        Value::String(text) => {
            if text.contains('\n') {
                let mut lines = vec![format!("{prefix}{key}:")];
                let child = pad(depth + 1);
                for line in text.split('\n') {
                    lines.push(format!("{child}{line}"));
                }
                lines
            } else {
                vec![format!("{prefix}{key}: {text}")]
            }
        }
        Value::Array(items) => {
            if items.is_empty() {
                vec![format!("{prefix}{key}: []")]
            } else {
                let mut lines = vec![format!("{prefix}{key}:")];
                lines.extend(array_item_lines(items, depth + 1));
                lines
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                vec![format!("{prefix}{key}: {{}}")]
            } else {
                let mut lines = vec![format!("{prefix}{key}:")];
                lines.extend(object_lines(map, depth + 1));
                lines
            }
        }
    }
}

/// Lines for array `items`, each item starting with `- ` at `depth`
/// and continuation lines indented one level deeper.
fn array_item_lines(items: &[Value], depth: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for item in items {
        lines.extend(array_item(item, depth));
    }
    lines
}

/// Lines for one array item: `- ` followed by its content, with
/// continuation lines indented.
fn array_item(item: &Value, depth: usize) -> Vec<String> {
    let prefix = pad(depth);
    match item {
        Value::Null => vec![format!("{prefix}- (none)")],
        Value::Bool(flag) => vec![format!("{prefix}- {flag}")],
        Value::Number(number) => vec![format!("{prefix}- {number}")],
        Value::String(text) => {
            let mut parts = text.split('\n');
            let first = parts.next().unwrap_or("");
            let mut lines = vec![format!("{prefix}- {first}")];
            let child = pad(depth + 1);
            for rest in parts {
                lines.push(format!("{child}{rest}"));
            }
            lines
        }
        Value::Array(items) => {
            if items.is_empty() {
                return vec![format!("{prefix}- []")];
            }
            hang_first(&array_item_lines(items, depth + 1), depth)
        }
        Value::Object(map) => {
            if map.is_empty() {
                return vec![format!("{prefix}- {{}}")];
            }
            hang_first(&object_lines(map, depth + 1), depth)
        }
    }
}

/// Rehang already-indented `nested` lines (indented one level deeper
/// than `depth`) under a `- ` marker: the first content line follows
/// `- ` and the rest stay indented.
fn hang_first(nested: &[String], depth: usize) -> Vec<String> {
    let Some((first, rest)) = nested.split_first() else {
        return vec![format!("{}- ", pad(depth))];
    };
    let child = pad(depth + 1);
    let content = first.strip_prefix(&child).unwrap_or(first);
    let mut lines = vec![format!("{}- {content}", pad(depth))];
    lines.extend(rest.iter().cloned());
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape of the smoke-run join output (run 654678f4): branches
    /// `a` and `b`, each with `output` and `status`, plus `kind`,
    /// `passed`, `policy` and `total`.
    fn smoke_join_output() -> Value {
        serde_json::json!({
            "branches": {
                "a": {
                    "output": {"command": "cargo test", "graph_id": "g1"},
                    "status": "passed"
                },
                "b": {
                    "output": {"command": "cargo lint", "graph_id": "g1"},
                    "status": "passed"
                }
            },
            "kind": "join",
            "passed": true,
            "policy": "all",
            "total": 2
        })
    }

    #[test]
    fn smoke_join_output_renders_without_json_punctuation() {
        let text = readable_text(&smoke_join_output());
        for banned in ['{', '}', '"', ','] {
            assert!(
                !text.contains(banned),
                "readable text carries no {banned:?}: {text}"
            );
        }
        for expected in [
            "branches:",
            "  a:",
            "    output:",
            "      command: cargo test",
            "      graph_id: g1",
            "    status: passed",
            "  b:",
            "    output:",
            "      command: cargo lint",
            "    status: passed",
            "kind: join",
            "passed: true",
            "policy: all",
            "total: 2",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
    }

    #[test]
    fn multiline_string_array_of_objects_null_and_empty_containers() {
        let value = serde_json::json!({
            "empty_list": [],
            "empty_map": {},
            "items": [
                {"name": "alpha", "ok": true},
                {"name": "beta", "ok": false}
            ],
            "missing": null,
            "notes": "first line\nsecond line"
        });
        let text = readable_text(&value);
        // Braces survive only inside the `{}` / `[]` empty markers.
        let stripped = text.replace("{}", "").replace("[]", "");
        for banned in ['{', '}', '"', ','] {
            assert!(
                !stripped.contains(banned),
                "readable text carries no {banned:?}: {text}"
            );
        }
        for expected in [
            "empty_list: []",
            "empty_map: {}",
            "items:",
            "  - name: alpha",
            "    ok: true",
            "  - name: beta",
            "    ok: false",
            "missing: (none)",
            "notes:",
            "  first line",
            "  second line",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
    }

    #[test]
    fn top_level_string_prints_as_is_and_scalars_print_bare() {
        assert_eq!(readable_text(&serde_json::json!("just text")), "just text");
        assert_eq!(readable_text(&serde_json::json!(42)), "42");
        assert_eq!(readable_text(&serde_json::json!(false)), "false");
        assert_eq!(readable_text(&Value::Null), "(none)");
        assert_eq!(readable_text(&serde_json::json!([])), "[]");
        assert_eq!(readable_text(&serde_json::json!({})), "{}");
    }
}
