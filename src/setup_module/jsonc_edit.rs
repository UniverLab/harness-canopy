//! Zero-dependency byte-span JSONC editor.
//!
//! Preserves `//` and `/* */` comments, key order, and untouched keys by
//! splicing only the byte spans belonging to the target entry. Every edit is
//! verified to parse before returning; errors mean the caller must not write.

use anyhow::{bail, Context, Result};
use serde_json::Value;

#[derive(Debug, Clone)]
struct MemberSpan {
    key: String,
    key_start: usize,
    val_start: usize,
    val_end: usize,
    comma_after: Option<usize>,
}

struct ObjectInfo {
    open_brace: usize,
    close_brace: usize,
    members: Vec<MemberSpan>,
}

/// Returns `true` when `input` contains a `//` or `/*` comment outside strings.
pub fn has_jsonc_comments(input: &str) -> bool {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut in_string = false;

    while i < bytes.len() {
        if in_string {
            if bytes[i] == b'\\' {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        match bytes[i] {
            b'"' => {
                in_string = true;
                i += 1;
            }
            b'/' if i + 1 < bytes.len() && matches!(bytes[i + 1], b'/' | b'*') => return true,
            _ => i += 1,
        }
    }
    false
}

/// Strip `//` and `/* */` comments and trailing commas before `}` or `]`
/// outside strings so `serde_json` can validate the document.
fn strip_comments_and_trailing_commas(input: &str) -> Result<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_string = false;

    while i < bytes.len() {
        if in_string {
            out.push(bytes[i]);
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 1;
                out.push(bytes[i]);
            } else if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            in_string = true;
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                i = skip_block_comment(bytes, i)?;
                out.push(b' ');
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }

    let stripped = remove_trailing_commas(&out);
    String::from_utf8(stripped).context("JSONC content is not valid UTF-8")
}

fn remove_trailing_commas(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_string = false;

    while i < bytes.len() {
        if in_string {
            out.push(bytes[i]);
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 1;
                out.push(bytes[i]);
            } else if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            in_string = true;
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        if bytes[i] == b',' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && matches!(bytes[j], b'}' | b']') {
                i += 1;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn verify_jsonc_parse(input: &str) -> Result<Value> {
    let clean = strip_comments_and_trailing_commas(input)?;
    serde_json::from_str::<Value>(&clean).context("cannot parse JSONC document")
}

fn skip_block_comment(bytes: &[u8], start: usize) -> Result<usize> {
    let mut i = start + 2;
    while i + 1 < bytes.len() {
        if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            return Ok(i + 2);
        }
        i += 1;
    }
    bail!("unclosed block comment in JSONC")
}

fn skip_ws_and_comments(bytes: &[u8], mut i: usize) -> Result<usize> {
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                i = skip_block_comment(bytes, i)?;
                continue;
            }
        }
        break;
    }
    Ok(i)
}

fn scan_string(src: &str, start: usize) -> Result<(usize, String)> {
    let bytes = src.as_bytes();
    if bytes.get(start) != Some(&b'"') {
        bail!("expected '\"' in JSONC at byte {start}");
    }
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' {
            let end = i + 1;
            let decoded: String =
                serde_json::from_str(&src[start..end]).context("invalid JSON string escape")?;
            return Ok((end, decoded));
        }
        i += 1;
    }
    bail!("unclosed string in JSONC")
}

fn scan_value_end(src: &str, start: usize) -> Result<usize> {
    let bytes = src.as_bytes();
    let Some(&first) = bytes.get(start) else {
        bail!("unexpected end of JSONC input");
    };
    match first {
        b'"' => Ok(scan_string(src, start)?.0),
        b'{' => Ok(parse_object(src, start)?.close_brace + 1),
        b'[' => scan_array_end(src, start),
        _ => {
            let mut i = start;
            while i < bytes.len() {
                if bytes[i].is_ascii_whitespace()
                    || matches!(bytes[i], b',' | b'}' | b']')
                    || (bytes[i] == b'/'
                        && i + 1 < bytes.len()
                        && matches!(bytes[i + 1], b'/' | b'*'))
                {
                    break;
                }
                i += 1;
            }
            if i == start {
                bail!("invalid JSONC value at byte {start}");
            }
            Ok(i)
        }
    }
}

fn scan_array_end(src: &str, start: usize) -> Result<usize> {
    let bytes = src.as_bytes();
    let mut i = skip_ws_and_comments(bytes, start + 1)?;
    while i < bytes.len() && bytes[i] != b']' {
        i = scan_value_end(src, i)?;
        i = skip_ws_and_comments(bytes, i)?;
        if bytes.get(i) == Some(&b',') {
            i = skip_ws_and_comments(bytes, i + 1)?;
        }
    }
    if bytes.get(i) != Some(&b']') {
        bail!("unclosed array in JSONC");
    }
    Ok(i + 1)
}

fn parse_object(src: &str, start: usize) -> Result<ObjectInfo> {
    let bytes = src.as_bytes();
    if bytes.get(start) != Some(&b'{') {
        bail!("expected '{{' in JSONC at byte {start}");
    }
    let mut members = Vec::new();
    let mut i = skip_ws_and_comments(bytes, start + 1)?;

    while i < bytes.len() && bytes[i] != b'}' {
        let key_start = i;
        let (key_end, key) = scan_string(src, key_start)?;
        i = skip_ws_and_comments(bytes, key_end)?;
        if bytes.get(i) != Some(&b':') {
            bail!("expected ':' after key '{key}' in JSONC");
        }
        let val_start = skip_ws_and_comments(bytes, i + 1)?;
        let val_end = scan_value_end(src, val_start)?;
        i = skip_ws_and_comments(bytes, val_end)?;
        let comma_after = if bytes.get(i) == Some(&b',') {
            let pos = i;
            i = skip_ws_and_comments(bytes, i + 1)?;
            Some(pos)
        } else {
            None
        };
        members.push(MemberSpan {
            key,
            key_start,
            val_start,
            val_end,
            comma_after,
        });
    }

    if bytes.get(i) != Some(&b'}') {
        bail!("unclosed object in JSONC");
    }
    Ok(ObjectInfo {
        open_brace: start,
        close_brace: i,
        members,
    })
}

fn line_indent(src: &str, pos: usize) -> &str {
    let line_start = src[..pos].rfind('\n').map(|idx| idx + 1).unwrap_or(0);
    let prefix = &src[line_start..pos];
    let len = prefix
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    &prefix[..len]
}

fn format_value_indented(value: &Value, indent: &str, compact: bool) -> Result<String> {
    if compact {
        return serde_json::to_string(value).context("cannot serialize JSON value");
    }
    let pretty = serde_json::to_string_pretty(value).context("cannot serialize JSON value")?;
    let mut lines = pretty.lines();
    let Some(first) = lines.next() else {
        return Ok(String::new());
    };
    let mut out = first.to_string();
    for line in lines {
        out.push('\n');
        out.push_str(indent);
        out.push_str(line);
    }
    Ok(out)
}

fn build_nested_value(keys: &[&str], value: &Value) -> Value {
    let mut current = value.clone();
    for &key in keys.iter().rev() {
        let mut obj = serde_json::Map::new();
        obj.insert(key.to_string(), current);
        current = Value::Object(obj);
    }
    current
}

fn is_multiline(src: &str, obj: &ObjectInfo) -> bool {
    src[obj.open_brace..=obj.close_brace].contains('\n')
}

fn insert_member_into_object(
    src: &str,
    obj: &ObjectInfo,
    key: &str,
    value: &Value,
) -> Result<String> {
    let key_json = serde_json::to_string(key).context("cannot serialize JSON key")?;
    let multiline = is_multiline(src, obj);
    let mut result = src.to_string();

    if !multiline {
        let val_str = format_value_indented(value, "", true)?;
        let insert_at = obj
            .members
            .last()
            .map(|m| m.comma_after.map(|c| c + 1).unwrap_or(m.val_end))
            .unwrap_or(obj.open_brace + 1);
        let snippet = match obj.members.last() {
            None => format!("{key_json}: {val_str}"),
            Some(last) if last.comma_after.is_some() => format!(" {key_json}: {val_str}"),
            Some(_) => format!(", {key_json}: {val_str}"),
        };
        result.insert_str(insert_at, &snippet);
        return Ok(result);
    }

    let close_indent = line_indent(src, obj.close_brace);
    let member_indent = obj
        .members
        .last()
        .map(|m| line_indent(src, m.key_start).to_string())
        .unwrap_or_else(|| format!("{close_indent}  "));
    let val_str = format_value_indented(value, &member_indent, false)?;

    // Place the new entry right before the closing brace's own line indent.
    let close_line_start = src[..obj.close_brace]
        .rfind('\n')
        .map(|idx| idx + 1)
        .unwrap_or(obj.close_brace);
    let has_only_ws_before_close = src[close_line_start..obj.close_brace]
        .bytes()
        .all(|b| matches!(b, b' ' | b'\t'));
    let (insert_at, snippet) = if has_only_ws_before_close {
        (
            close_line_start,
            format!("{member_indent}{key_json}: {val_str}\n"),
        )
    } else {
        (
            obj.close_brace,
            format!("\n{member_indent}{key_json}: {val_str}\n{close_indent}"),
        )
    };

    // Apply later splice first so earlier byte offsets stay valid.
    result.insert_str(insert_at, &snippet);
    if let Some(last) = obj.members.last() {
        if last.comma_after.is_none() {
            result.insert(last.val_end, ',');
        }
    }
    Ok(result)
}

/// Upsert a nested key path inside a JSONC object string while preserving
/// comments, key order, and untouched keys.
pub fn upsert_jsonc_key(input: &str, keys: &[&str], value: &Value) -> Result<String> {
    if keys.is_empty() {
        bail!("cannot upsert empty key path in JSONC");
    }
    let parsed = verify_jsonc_parse(input)?;
    if !parsed.is_object() {
        bail!("JSONC root is not an object; leaving file untouched");
    }

    let root_start = skip_ws_and_comments(input.as_bytes(), 0)?;
    let mut current_obj = parse_object(input, root_start)?;
    let mut depth = 0;

    while depth + 1 < keys.len() {
        let key = keys[depth];
        match current_obj.members.iter().find(|m| m.key == key) {
            Some(member) => {
                if input.as_bytes().get(member.val_start) != Some(&b'{') {
                    bail!("key '{key}' in JSONC is not an object; leaving file untouched");
                }
                current_obj = parse_object(input, member.val_start)?;
                depth += 1;
            }
            None => {
                let nested_val = build_nested_value(&keys[depth + 1..], value);
                let updated = insert_member_into_object(input, &current_obj, key, &nested_val)?;
                verify_jsonc_parse(&updated)?;
                return Ok(updated);
            }
        }
    }

    let leaf = keys[keys.len() - 1];
    let updated = match current_obj.members.iter().find(|m| m.key == leaf) {
        Some(member) => {
            let compact = !is_multiline(input, &current_obj);
            let indent = if compact {
                ""
            } else {
                line_indent(input, member.key_start)
            };
            let formatted = format_value_indented(value, indent, compact)?;
            let mut out = String::with_capacity(input.len() + formatted.len());
            out.push_str(&input[..member.val_start]);
            out.push_str(&formatted);
            out.push_str(&input[member.val_end..]);
            out
        }
        None => insert_member_into_object(input, &current_obj, leaf, value)?,
    };

    verify_jsonc_parse(&updated)?;
    Ok(updated)
}

fn removal_span(src: &str, member: &MemberSpan) -> (usize, usize) {
    let end = member.comma_after.map(|c| c + 1).unwrap_or(member.val_end);
    let line_start = src[..member.key_start]
        .rfind('\n')
        .map(|idx| idx + 1)
        .unwrap_or(0);
    let only_ws_before = src[line_start..member.key_start]
        .bytes()
        .all(|b| matches!(b, b' ' | b'\t'));

    let line_end = src[end..]
        .find('\n')
        .map(|rel| end + rel + 1)
        .unwrap_or(src.len());
    let trailing_slice = &src[end..line_end];
    let only_ws_after = trailing_slice
        .bytes()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'));

    if only_ws_before && only_ws_after && line_end > end {
        return (line_start, line_end);
    }
    if only_ws_before && only_ws_after && line_start > 0 {
        return (line_start - 1, line_end);
    }
    (member.key_start, end)
}

/// Remove `key` from `parent_key` inside a JSONC object string while
/// preserving comments, key order, and untouched keys.
/// Returns `Ok(None)` when the parent or key does not exist.
pub fn remove_jsonc_key(input: &str, parent_key: &str, key: &str) -> Result<Option<String>> {
    let parsed = verify_jsonc_parse(input)?;
    if !parsed.is_object() {
        bail!("JSONC root is not an object; leaving file untouched");
    }

    let root_start = skip_ws_and_comments(input.as_bytes(), 0)?;
    let root_obj = parse_object(input, root_start)?;
    let Some(parent_member) = root_obj.members.iter().find(|m| m.key == parent_key) else {
        return Ok(None);
    };
    if input.as_bytes().get(parent_member.val_start) != Some(&b'{') {
        return Ok(None);
    }

    let parent_obj = parse_object(input, parent_member.val_start)?;
    let Some(idx) = parent_obj.members.iter().position(|m| m.key == key) else {
        return Ok(None);
    };
    let member = &parent_obj.members[idx];
    let (mut rm_start, rm_end) = removal_span(input, member);

    let is_last_without_comma = idx + 1 == parent_obj.members.len() && member.comma_after.is_none();
    let prev_comma_to_drop = if is_last_without_comma && idx > 0 {
        parent_obj.members[idx - 1].comma_after
    } else {
        None
    };

    // For single-line objects, also drop leading space immediately before a removed member.
    if !is_multiline(input, &parent_obj) && rm_start == member.key_start {
        while rm_start > parent_obj.open_brace + 1
            && matches!(input.as_bytes()[rm_start - 1], b' ' | b'\t')
        {
            rm_start -= 1;
        }
    }

    let mut out = input.to_string();
    out.replace_range(rm_start..rm_end, "");
    if let Some(comma_pos) = prev_comma_to_drop {
        out.remove(comma_pos);
    }

    verify_jsonc_parse(&out)?;
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_comments_only_outside_strings() {
        assert!(!has_jsonc_comments(r#"{"url": "https://example.com"}"#));
        assert!(!has_jsonc_comments(r#"{"a": "/* not a comment */"}"#));
        assert!(has_jsonc_comments(r#"{"a": 1} // comment"#));
        assert!(has_jsonc_comments("/* top */\n{\"a\": 1}"));
    }

    #[test]
    fn upsert_preserves_line_and_block_comments_order_and_keys() {
        let input = r#"{
  // top comment
  "theme": "dark", /* block comment */
  "mcp": {
    // existing server comment
    "alpha": { "command": "alpha" } // inline alpha
  }
}
"#;
        let added = upsert_jsonc_key(
            input,
            &["mcp", "beta"],
            &serde_json::json!({"command": "beta"}),
        )
        .unwrap();
        assert!(added.contains("// top comment"));
        assert!(added.contains("/* block comment */"));
        assert!(added.contains("// existing server comment"));
        assert!(added.contains("// inline alpha"));
        assert!(added.find("\"theme\"").unwrap() < added.find("\"mcp\"").unwrap());
        assert!(added.find("\"alpha\"").unwrap() < added.find("\"beta\"").unwrap());

        let updated = upsert_jsonc_key(
            &added,
            &["mcp", "alpha"],
            &serde_json::json!({"command": "alpha-v2"}),
        )
        .unwrap();
        assert!(updated.contains("// inline alpha"));
        assert!(updated.contains("alpha-v2"));
        assert!(updated.find("\"alpha\"").unwrap() < updated.find("\"beta\"").unwrap());

        let removed = remove_jsonc_key(&updated, "mcp", "beta").unwrap().unwrap();
        assert!(removed.contains("// top comment"));
        assert!(removed.contains("/* block comment */"));
        assert!(removed.contains("// inline alpha"));
        assert!(!removed.contains("\"beta\""));
    }

    #[test]
    fn upsert_single_line_jsonc_keeps_trailing_comment() {
        let input = r#"{"a": 1} // existing"#;
        let out = upsert_jsonc_key(input, &["b"], &serde_json::json!(2)).unwrap();
        assert!(out.contains("// existing"));
        let val = verify_jsonc_parse(&out).unwrap();
        assert_eq!(val["a"], serde_json::json!(1));
        assert_eq!(val["b"], serde_json::json!(2));
    }

    #[test]
    fn unparsable_jsonc_returns_err() {
        let broken = "{\n  // broken\n  \"mcp\": { \"a\": }\n}";
        assert!(upsert_jsonc_key(broken, &["mcp", "b"], &serde_json::json!(1)).is_err());
        assert!(remove_jsonc_key(broken, "mcp", "a").is_err());

        let unclosed_block = "/* never closed\n{\"mcp\": {}}";
        assert!(upsert_jsonc_key(unclosed_block, &["mcp", "b"], &serde_json::json!(1)).is_err());
    }
}
