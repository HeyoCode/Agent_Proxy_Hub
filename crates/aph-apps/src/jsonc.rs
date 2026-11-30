//! 词法感知 JSONC（支持 `//`、`/* */` 注释与尾随逗号）原位补丁器：
//! 仅改写目标属性对应的值或增删目标行，100% 保留原有注释、空行与缩进排版，每次修补后均执行结构校验。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupEntry {
    pub existed: bool,
    pub raw_json: Option<String>,
}

#[derive(Debug, Clone)]
struct PropSpan {
    key: String,
    property_start: usize,
    value_start: usize,
    value_end: usize,
    trailing_comma_idx: Option<usize>,
}

#[derive(Debug, Clone)]
struct ObjSpan {
    open_brace_idx: usize,
    close_brace_idx: usize,
    properties: Vec<PropSpan>,
}

/// 将带注释和尾随逗号的 JSONC 文本清洗为标准 JSON，以便用 `serde_json` 做严格结构校验或只读解析
pub fn strip_jsonc_to_valid_json(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut no_comments = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut in_string = false;

    while i < bytes.len() {
        if in_string {
            no_comments.push(bytes[i]);
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 1;
                no_comments.push(bytes[i]);
            } else if bytes[i] == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }

        if bytes[i] == b'"' {
            in_string = true;
            no_comments.push(bytes[i]);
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
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
        }

        no_comments.push(bytes[i]);
        i += 1;
    }

    // 去除对象/数组闭合前的尾随逗号
    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0usize;
    let mut in_str = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if in_str {
            out.push(b);
            if b == b'\\' && j + 1 < no_comments.len() {
                j += 1;
                out.push(no_comments[j]);
            } else if b == b'"' {
                in_str = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            out.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut look = j + 1;
            while look < no_comments.len() && no_comments[look].is_ascii_whitespace() {
                look += 1;
            }
            if look < no_comments.len() && (no_comments[look] == b'}' || no_comments[look] == b']') {
                j += 1;
                continue;
            }
        }
        out.push(b);
        j += 1;
    }

    String::from_utf8_lossy(&out).into_owned()
}

pub fn parse_jsonc(raw: &str) -> Option<Value> {
    let cleaned = strip_jsonc_to_valid_json(raw);
    serde_json::from_str::<Value>(&cleaned).ok()
}

pub fn is_empty_json_object(raw_text: &str) -> bool {
    if raw_text.trim().is_empty() {
        return true;
    }
    match parse_jsonc(raw_text) {
        Some(Value::Object(map)) => map.is_empty() && !contains_any_comment(raw_text),
        _ => false,
    }
}

pub fn try_patch_object_in_place(
    raw_text: &str,
    nested_object_path: &[&str],
    updates: &[(String, Value)],
) -> Option<String> {
    let mut current = if raw_text.trim().is_empty() {
        "{\n}".to_string()
    } else {
        raw_text.to_string()
    };

    if !matches!(parse_jsonc(&current), Some(Value::Object(_))) {
        return None;
    }

    for (key, val) in updates {
        let raw_val = serde_json::to_string(val).ok()?;
        if !try_set_property_at_path(&mut current, nested_object_path, key, &raw_val) {
            return None;
        }
    }

    if !matches!(parse_jsonc(&current), Some(Value::Object(_))) {
        return None;
    }
    Some(current)
}

pub fn try_restore_properties_in_place(
    raw_text: &str,
    nested_object_path: &[&str],
    entries: &HashMap<String, BackupEntry>,
) -> Option<String> {
    if !matches!(parse_jsonc(raw_text), Some(Value::Object(_))) {
        return None;
    }
    let mut current = raw_text.to_string();

    // 确定性顺序处理恢复，避免 HashMap 顺序抖动
    let mut keys: Vec<&String> = entries.keys().collect();
    keys.sort();

    for key in keys {
        let entry = &entries[key];
        if entry.existed {
            let raw_val = entry
                .raw_json
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("null");
            if !try_set_property_at_path(&mut current, nested_object_path, key, raw_val) {
                return None;
            }
        } else if !try_remove_property_at_path(&mut current, nested_object_path, key) {
            return None;
        }
    }

    if !matches!(parse_jsonc(&current), Some(Value::Object(_))) {
        return None;
    }
    Some(current)
}

fn try_set_property_at_path(
    text: &mut String,
    nested_path: &[&str],
    key: &str,
    raw_value_json: &str,
) -> bool {
    for depth in 0..nested_path.len() {
        let Some(obj) = locate_object_at_path(text, &nested_path[..depth]) else {
            return false;
        };
        let seg = nested_path[depth];
        if !obj.properties.iter().any(|p| p.key == seg) {
            *text = insert_property_into_object(text, &obj, seg, "{}", true);
        }
    }

    let Some(target_obj) = locate_object_at_path(text, nested_path) else {
        return false;
    };

    if let Some(existing) = target_obj.properties.iter().find(|p| p.key == key) {
        let mut next = String::with_capacity(text.len() + raw_value_json.len());
        next.push_str(&text[..existing.value_start]);
        next.push_str(raw_value_json);
        next.push_str(&text[existing.value_end..]);
        *text = next;
        return true;
    }

    *text = insert_property_into_object(text, &target_obj, key, raw_value_json, false);
    true
}

fn try_remove_property_at_path(text: &mut String, nested_path: &[&str], key: &str) -> bool {
    let Some(target_obj) = locate_object_at_path(text, nested_path) else {
        return true;
    };
    let Some(idx) = target_obj.properties.iter().position(|p| p.key == key) else {
        return true;
    };

    let props = &target_obj.properties;
    let target = &props[idx];
    let is_last = idx + 1 == props.len();
    let del_start = target.property_start;
    let del_end = target
        .trailing_comma_idx
        .map(|c| c + 1)
        .unwrap_or(target.value_end);

    if is_last && target.trailing_comma_idx.is_none() && idx > 0 {
        if let Some(prev_comma) = props[idx - 1].trailing_comma_idx {
            let removed = remove_span_preserving_inline_comment(text, del_start, del_end);
            let mut final_str = String::with_capacity(removed.len());
            final_str.push_str(&removed[..prev_comma]);
            final_str.push_str(&removed[prev_comma + 1..]);
            *text = final_str;
            return true;
        }
    }

    *text = remove_span_preserving_inline_comment(text, del_start, del_end);
    true
}

fn remove_span_preserving_inline_comment(text: &str, del_start: usize, del_end: usize) -> String {
    let line_start = text[..del_start]
        .rfind('\n')
        .map(|idx| idx + 1)
        .unwrap_or(0);
    let only_spaces_before = text[line_start..del_start].trim().is_empty();

    let line_end_opt = text[del_end..].find('\n').map(|rel| del_end + rel);
    let content_after_end = line_end_opt.unwrap_or(text.len());
    let after_on_same_line = text[del_end..content_after_end].trim_end_matches('\r');
    let only_spaces_after = after_on_same_line.trim().is_empty();

    if only_spaces_before && only_spaces_after {
        let full_line_end = line_end_opt.map(|e| e + 1).unwrap_or(text.len());
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..line_start]);
        out.push_str(&text[full_line_end..]);
        return out;
    }

    let bytes = text.as_bytes();
    let mut trim_after = del_end;
    while trim_after < bytes.len() && bytes[trim_after] == b' ' {
        if trim_after + 1 < bytes.len() && bytes[trim_after + 1] == b'/' {
            break;
        }
        trim_after += 1;
    }
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..del_start]);
    out.push_str(&text[trim_after..]);
    out
}

fn insert_property_into_object(
    text: &str,
    obj: &ObjSpan,
    key: &str,
    raw_value_json: &str,
    is_empty_nested_obj: bool,
) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let escaped_key = serde_json::to_string(key).unwrap_or_else(|_| format!("\"{key}\""));
    let actual_val = if is_empty_nested_obj {
        "{}"
    } else {
        raw_value_json
    };
    let member_indent = get_child_indent(text, obj);

    let close_line_start = get_line_start(text, obj.close_brace_idx);
    let close_on_own_line = close_line_start > obj.open_brace_idx
        && text[close_line_start..obj.close_brace_idx].trim().is_empty();
    let close_indent = if close_on_own_line {
        text[close_line_start..obj.close_brace_idx].to_string()
    } else {
        infer_object_close_indent(text, obj.open_brace_idx)
    };

    if obj.properties.is_empty() {
        let entry_text = format!("{member_indent}{escaped_key}: {actual_val}");
        if close_on_own_line {
            return format!(
                "{}{entry_text}{nl}{}",
                &text[..close_line_start],
                &text[close_line_start..]
            );
        }
        let between = &text[obj.open_brace_idx + 1..obj.close_brace_idx];
        let block = format!("{nl}{entry_text}{nl}{close_indent}");
        if between.trim().is_empty() {
            return format!(
                "{}{block}{}",
                &text[..obj.open_brace_idx + 1],
                &text[obj.close_brace_idx..]
            );
        }
        return format!(
            "{}{block}{}",
            &text[..obj.close_brace_idx],
            &text[obj.close_brace_idx..]
        );
    }

    let last = obj.properties.last().unwrap();
    let (prefix_updated, offset) = if last.trailing_comma_idx.is_none() {
        (
            format!("{},{}", &text[..last.value_end], &text[last.value_end..]),
            1usize,
        )
    } else {
        (text.to_string(), 0usize)
    };

    let prop_line = format!("{member_indent}{escaped_key}: {actual_val}");
    if close_on_own_line {
        let adj = close_line_start + offset;
        return format!(
            "{}{prop_line}{nl}{}",
            &prefix_updated[..adj],
            &prefix_updated[adj..]
        );
    }

    let adj_close = obj.close_brace_idx + offset;
    let open_same_line = get_line_start(text, obj.open_brace_idx) == close_line_start;
    if open_same_line {
        return format!(
            "{} {escaped_key}: {actual_val}{}",
            &prefix_updated[..adj_close],
            &prefix_updated[adj_close..]
        );
    }

    format!(
        "{}{nl}{prop_line}{nl}{close_indent}{}",
        &prefix_updated[..adj_close],
        &prefix_updated[adj_close..]
    )
}

fn get_child_indent(text: &str, obj: &ObjSpan) -> String {
    if let Some(last) = obj.properties.last() {
        let ls = get_line_start(text, last.property_start);
        let leading = &text[ls..last.property_start];
        if leading.bytes().all(|b| b == b' ' || b == b'\t') {
            return leading.to_string();
        }
    }
    format!("{}  ", infer_object_close_indent(text, obj.open_brace_idx))
}

fn infer_object_close_indent(text: &str, open_brace_idx: usize) -> String {
    let ls = get_line_start(text, open_brace_idx);
    text[ls..]
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .map(|b| b as char)
        .collect()
}

fn get_line_start(text: &str, pos: usize) -> usize {
    if pos == 0 {
        return 0;
    }
    let clamped = pos.min(text.len());
    text[..clamped].rfind('\n').map(|i| i + 1).unwrap_or(0)
}

fn locate_object_at_path(text: &str, path: &[&str]) -> Option<ObjSpan> {
    let pos = skip_trivia(text, 0);
    if text.as_bytes().get(pos) != Some(&b'{') {
        return None;
    }
    let mut current = parse_object_span(text, pos)?;
    for &seg in path {
        let prop = current.properties.iter().find(|p| p.key == seg)?;
        if text.as_bytes().get(prop.value_start) != Some(&b'{') {
            return None;
        }
        current = parse_object_span(text, prop.value_start)?;
    }
    Some(current)
}

fn parse_object_span(text: &str, open_brace_idx: usize) -> Option<ObjSpan> {
    let bytes = text.as_bytes();
    if bytes.get(open_brace_idx) != Some(&b'{') {
        return None;
    }
    let mut props = Vec::new();
    let mut i = skip_trivia(text, open_brace_idx + 1);

    while i < bytes.len() {
        if bytes[i] == b'}' {
            return Some(ObjSpan {
                open_brace_idx,
                close_brace_idx: i,
                properties: props,
            });
        }
        if bytes[i] == b',' {
            i = skip_trivia(text, i + 1);
            continue;
        }
        if bytes[i] != b'"' {
            return None;
        }
        let key_start = i;
        let key = read_json_string(text, &mut i)?;
        i = skip_trivia(text, i);
        if bytes.get(i) != Some(&b':') {
            return None;
        }
        i = skip_trivia(text, i + 1);
        if i >= bytes.len() {
            return None;
        }

        let val_start = i;
        if !skip_json_value(text, &mut i) {
            return None;
        }
        let val_end = i;

        let after_val = skip_trivia(text, i);
        let (comma_idx, next_i) = if bytes.get(after_val) == Some(&b',') {
            (Some(after_val), skip_trivia(text, after_val + 1))
        } else {
            (None, after_val)
        };
        i = next_i;

        props.push(PropSpan {
            key,
            property_start: key_start,
            value_start: val_start,
            value_end: val_end,
            trailing_comma_idx: comma_idx,
        });
    }

    None
}

fn skip_json_value(text: &str, pos: &mut usize) -> bool {
    let bytes = text.as_bytes();
    if *pos >= bytes.len() {
        return false;
    }
    let b = bytes[*pos];
    if b == b'"' {
        return read_json_string(text, pos).is_some();
    }
    if b == b'{' || b == b'[' {
        let mut depth = 1usize;
        *pos += 1;
        while *pos < bytes.len() && depth > 0 {
            *pos = skip_trivia(text, *pos);
            if *pos >= bytes.len() {
                return false;
            }
            let ch = bytes[*pos];
            if ch == b'"' {
                if read_json_string(text, pos).is_none() {
                    return false;
                }
                continue;
            }
            if ch == b'{' || ch == b'[' {
                depth += 1;
            } else if ch == b'}' || ch == b']' {
                depth -= 1;
            }
            *pos += 1;
        }
        return depth == 0;
    }

    let start = *pos;
    while *pos < bytes.len() {
        let ch = bytes[*pos];
        if ch.is_ascii_whitespace() || matches!(ch, b',' | b'}' | b']' | b'/') {
            break;
        }
        *pos += 1;
    }
    *pos > start
}

fn read_json_string(text: &str, pos: &mut usize) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.get(*pos) != Some(&b'"') {
        return None;
    }
    let start = *pos;
    *pos += 1;
    while *pos < bytes.len() {
        let b = bytes[*pos];
        *pos += 1;
        if b == b'\\' {
            if *pos >= bytes.len() {
                return None;
            }
            *pos += 1;
            continue;
        }
        if b == b'"' {
            let slice = &text[start..*pos];
            return serde_json::from_str::<String>(slice)
                .ok()
                .or_else(|| Some(text[start + 1..*pos - 1].to_string()));
        }
    }
    None
}

fn skip_trivia(text: &str, mut pos: usize) -> usize {
    let bytes = text.as_bytes();
    while pos < bytes.len() {
        let b = bytes[pos];
        if b.is_ascii_whitespace() {
            pos += 1;
            continue;
        }
        if b == b'/' && pos + 1 < bytes.len() {
            if bytes[pos + 1] == b'/' {
                pos += 2;
                while pos < bytes.len() && bytes[pos] != b'\n' {
                    pos += 1;
                }
                continue;
            }
            if bytes[pos + 1] == b'*' {
                pos += 2;
                while pos + 1 < bytes.len() && !(bytes[pos] == b'*' && bytes[pos + 1] == b'/') {
                    pos += 1;
                }
                pos = (pos + 2).min(bytes.len());
                continue;
            }
        }
        break;
    }
    pos
}

fn contains_any_comment(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            if read_json_string(text, &mut i).is_none() {
                break;
            }
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && (bytes[i + 1] == b'/' || bytes[i + 1] == b'*') {
            return true;
        }
        i += 1;
    }
    false
}
