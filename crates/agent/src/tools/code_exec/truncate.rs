use std::io;
use std::path::Path;

use serde_json::{Map, Value};

use crate::tools::output::{BoundedOutput, format_head_tail_bounded, spill_to_disk};
use crate::tools::registry::{COMMAND_MAX_BYTES, COMMAND_MAX_LINES};

const PRESERVE_SHORT_STRING_CHARS: usize = 120;
const STRING_CAPS: [usize; 3] = [1024, 256, PRESERVE_SHORT_STRING_CHARS];
const ARRAY_KEEP_ENDS: [usize; 3] = [10, 3, 1];
const OBJECT_KEEP_ENDS: [usize; 3] = [16, 6, 2];
const MAX_DEPTHS: [usize; 2] = [4, 2];
const MIN_JSON_BUDGET_BYTES: usize = 512;

pub(super) enum JsReturn {
    Text(String),
    Json(String),
}

impl JsReturn {
    fn as_str(&self) -> &str {
        match self {
            Self::Text(text) | Self::Json(text) => text,
        }
    }

    pub(super) fn into_string(self) -> String {
        match self {
            Self::Text(text) | Self::Json(text) => text,
        }
    }
}

fn assemble_output(console: &str, returned: Option<&str>) -> String {
    match (console.is_empty(), returned) {
        (true, None) => "(no output)".to_string(),
        (false, None) => console.to_string(),
        (true, Some(ret)) => ret.to_string(),
        (false, Some(ret)) => format!("{console}\n\n{ret}"),
    }
}

fn count_lines(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    text.bytes().filter(|&b| b == b'\n').count() + usize::from(!text.ends_with('\n'))
}

pub(super) fn bound_code_exec_output(
    console: &str,
    returned: Option<JsReturn>,
    output_directory: &Path,
) -> BoundedOutput {
    let full = assemble_output(console, returned.as_ref().map(JsReturn::as_str));
    if full.len() <= COMMAND_MAX_BYTES && count_lines(&full) <= COMMAND_MAX_LINES {
        return BoundedOutput { content: full, spill_path: None };
    }
    let Some(JsReturn::Json(raw_json)) = returned else {
        return format_head_tail_bounded(&full, output_directory);
    };
    let console_overhead = if console.is_empty() { 0 } else { console.len() + 2 };
    let json_budget = COMMAND_MAX_BYTES.saturating_sub(console_overhead);
    let console_lines = count_lines(console);
    let extra_lines = if console.is_empty() {
        1
    } else {
        2 + usize::from(console.ends_with('\n'))
    };
    if json_budget < MIN_JSON_BUDGET_BYTES || console_lines + extra_lines > COMMAND_MAX_LINES {
        return format_head_tail_bounded(&full, output_directory);
    }
    let Ok(value) = serde_json::from_str::<Value>(&raw_json) else {
        return format_head_tail_bounded(&full, output_directory);
    };
    if let Some(compacted) = compact_json_value(&value, json_budget) {
        let body = assemble_output(console, Some(&compacted));
        if body.len() <= COMMAND_MAX_BYTES && count_lines(&body) <= COMMAND_MAX_LINES {
            let spill = spill_to_disk(&full, output_directory);
            return BoundedOutput {
                content: format!("{body}\n\n{}", spill.note),
                spill_path: spill.path,
            };
        }
    }
    format_head_tail_bounded(&full, output_directory)
}

struct BoundedJsonWriter {
    buf: Vec<u8>,
    limit: usize,
    overflowed: bool,
}

impl io::Write for BoundedJsonWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.buf.len().saturating_add(data.len()) > self.limit {
            self.overflowed = true;
            return Err(io::Error::other("budget exceeded"));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode_if_fits(value: &Value, budget: usize) -> Option<String> {
    let mut writer = BoundedJsonWriter {
        buf: Vec::with_capacity(budget.min(4096)),
        limit: budget,
        overflowed: false,
    };
    match serde_json::to_writer(&mut writer, value) {
        Ok(()) if !writer.overflowed => Some(String::from_utf8(writer.buf).expect("serde_json emits UTF-8")),
        _ => None,
    }
}

fn compact_json_value(original: &Value, budget: usize) -> Option<String> {
    // Pass 1: shorten long strings from original (keep head & tail; never grow strings).
    let mut stage = original.clone();
    for max_chars in STRING_CAPS {
        let mut candidate = original.clone();
        if shorten_long_strings(&mut candidate, max_chars) {
            if let Some(encoded) = encode_if_fits(&candidate, budget) {
                return Some(encoded);
            }
            stage = candidate;
        }
    }
    // Pass 2: trim long arrays from post-Pass-1 snapshot (exact omitted counts, no cascading loss).
    let pass2_base = stage.clone();
    for keep_ends in ARRAY_KEEP_ENDS {
        let mut candidate = pass2_base.clone();
        if trim_long_arrays(&mut candidate, keep_ends) {
            if let Some(encoded) = encode_if_fits(&candidate, budget) {
                return Some(encoded);
            }
            stage = candidate;
        }
    }
    // Pass 3: trim wide objects from post-Pass-2 snapshot (exact omitted counts, collision-free marker).
    let pass3_base = stage.clone();
    for keep_ends in OBJECT_KEEP_ENDS {
        let mut candidate = pass3_base.clone();
        if trim_wide_objects(&mut candidate, keep_ends) {
            if let Some(encoded) = encode_if_fits(&candidate, budget) {
                return Some(encoded);
            }
            stage = candidate;
        }
    }
    // Pass 4: collapse deeply nested containers from post-Pass-3 snapshot.
    for max_depth in MAX_DEPTHS {
        let mut candidate = stage.clone();
        if collapse_deep_nesting(&mut candidate, 0, max_depth)
            && let Some(encoded) = encode_if_fits(&candidate, budget)
        {
            return Some(encoded);
        }
    }
    None
}

fn shorten_long_strings(value: &mut Value, max_chars: usize) -> bool {
    match value {
        Value::String(s) => {
            let total_chars = s.chars().count();
            if total_chars > max_chars {
                let head_chars = max_chars / 2;
                let tail_chars = max_chars - head_chars;
                let omitted = total_chars - head_chars - tail_chars;
                let head: String = s.chars().take(head_chars).collect();
                let tail: String = s.chars().skip(total_chars - tail_chars).collect();
                let shortened = format!("{head}…[{omitted} chars]…{tail}");
                if shortened.len() < s.len() {
                    *s = shortened;
                    return true;
                }
            }
            false
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= shorten_long_strings(item, max_chars);
            }
            changed
        }
        Value::Object(map) => {
            let mut changed = false;
            for child in map.values_mut() {
                changed |= shorten_long_strings(child, max_chars);
            }
            changed
        }
        _ => false,
    }
}

fn trim_long_arrays(value: &mut Value, keep_ends: usize) -> bool {
    match value {
        Value::Array(items) => {
            let mut changed = false;
            for item in items.iter_mut() {
                changed |= trim_long_arrays(item, keep_ends);
            }
            let threshold = keep_ends.saturating_mul(2);
            if items.len() > threshold {
                let omitted = items.len() - threshold;
                let mut trimmed = Vec::with_capacity(threshold + 1);
                let tail = items.split_off(items.len() - keep_ends);
                items.truncate(keep_ends);
                trimmed.append(items);
                trimmed.push(Value::String(format!("…[{omitted} items omitted]…")));
                trimmed.extend(tail);
                *items = trimmed;
                changed = true;
            }
            changed
        }
        Value::Object(map) => {
            let mut changed = false;
            for child in map.values_mut() {
                changed |= trim_long_arrays(child, keep_ends);
            }
            changed
        }
        _ => false,
    }
}

fn unique_omitted_key(map: &Map<String, Value>) -> String {
    if !map.contains_key("__omitted__") {
        return "__omitted__".to_string();
    }
    let mut suffix = 1usize;
    loop {
        let candidate = format!("__omitted_{suffix}__");
        if !map.contains_key(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

fn trim_wide_objects(value: &mut Value, keep_ends: usize) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = false;
            for child in map.values_mut() {
                changed |= trim_wide_objects(child, keep_ends);
            }
            let threshold = keep_ends.saturating_mul(2);
            if map.len() > threshold {
                let marker_key = unique_omitted_key(map);
                let total = map.len();
                let omitted = total - threshold;
                let entries: Vec<(String, Value)> = std::mem::take(map).into_iter().collect();
                let mut next = Map::new();
                for (idx, (k, v)) in entries.into_iter().enumerate() {
                    if idx == keep_ends {
                        next.insert(marker_key.clone(), Value::String(format!("{omitted} keys omitted")));
                    }
                    if idx < keep_ends || idx >= total - keep_ends {
                        next.insert(k, v);
                    }
                }
                *map = next;
                changed = true;
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= trim_wide_objects(item, keep_ends);
            }
            changed
        }
        _ => false,
    }
}

fn collapse_deep_nesting(value: &mut Value, depth: usize, max_depth: usize) -> bool {
    match value {
        Value::Object(map) => {
            if depth >= max_depth {
                *value = Value::String(format!("[object: {} keys]", map.len()));
                return true;
            }
            let mut changed = false;
            for child in map.values_mut() {
                changed |= collapse_deep_nesting(child, depth + 1, max_depth);
            }
            changed
        }
        Value::Array(items) => {
            if depth >= max_depth {
                *value = Value::String(format!("[array: {} items]", items.len()));
                return true;
            }
            let mut changed = false;
            for item in items {
                changed |= collapse_deep_nesting(item, depth + 1, max_depth);
            }
            changed
        }
        _ => false,
    }
}
