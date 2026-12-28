use std::ops::Range;
use std::path::Path;

use serde::Serialize;
use serde::ser::{SerializeMap, SerializeSeq};
use serde_json::{Map, Value};

use crate::tools::output::{BoundedJsonWriter, BoundedOutput, bound_with_preview, count_lines};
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

pub(super) fn bound_code_exec_output(
    console: String,
    returned: Option<JsReturn>,
    output_directory: &Path,
) -> BoundedOutput {
    let json_len = match &returned {
        Some(JsReturn::Json(json)) => Some(json.len()),
        _ => None,
    };
    let full = match returned {
        None if console.is_empty() => "(no output)".to_owned(),
        None => console,
        Some(JsReturn::Json(text) | JsReturn::Text(text)) if console.is_empty() => text,
        Some(JsReturn::Json(text) | JsReturn::Text(text)) => format!("{console}\n\n{text}"),
    };
    bound_with_preview(full.into(), output_directory, |full| {
        let (prefix, json) = full.split_at(full.len() - json_len?);
        let budget = COMMAND_MAX_BYTES.saturating_sub(prefix.len());
        // The console prefix ends at a line boundary and compact JSON occupies one line.
        if budget < MIN_JSON_BUDGET_BYTES || count_lines(prefix) >= COMMAND_MAX_LINES {
            return None;
        }
        let value = serde_json::from_str(json).ok()?;
        let compacted = compact_json_value(&value, budget)?;
        Some(format!("{prefix}{compacted}"))
    })
}

#[derive(Clone, Copy, Default)]
struct CompactConfig {
    max_string_chars: Option<usize>,
    array_keep_ends: Option<usize>,
    object_keep_ends: Option<usize>,
    max_depth: Option<usize>,
}

struct CompactView<'a> {
    value: &'a Value,
    depth: usize,
    cfg: CompactConfig,
}

fn shorten_string_if_smaller(s: &str, max_chars: usize) -> Option<String> {
    if s.len() <= max_chars {
        return None;
    }
    let head_chars = max_chars / 2;
    let tail_chars = max_chars - head_chars;
    let (total_chars, head_end, tail_start) = if s.is_ascii() {
        (s.len(), head_chars, s.len() - tail_chars)
    } else {
        let total = s.chars().count();
        if total <= max_chars {
            return None;
        }
        let head_end = s.char_indices().nth(head_chars).map_or(s.len(), |(idx, _)| idx);
        let tail_start = if tail_chars == 0 {
            s.len()
        } else {
            s.char_indices().rev().nth(tail_chars - 1).map_or(0, |(idx, _)| idx)
        };
        (total, head_end, tail_start)
    };
    let omitted = total_chars - head_chars - tail_chars;
    let shortened = format!("{}…[{omitted} chars]…{}", &s[..head_end], &s[tail_start..]);
    (shortened.len() < s.len()).then_some(shortened)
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

// The omission marker occupies one visible slot, including in depth summaries.
fn compact_shape(len: usize, keep_ends: Option<usize>) -> (usize, Range<usize>) {
    match keep_ends {
        Some(keep) if len > 2 * keep => (2 * keep + 1, keep..len - keep),
        _ => (len, len..len),
    }
}

impl Serialize for CompactView<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let child = |value| CompactView {
            value,
            depth: self.depth + 1,
            cfg: self.cfg,
        };
        let at_limit = self.cfg.max_depth.is_some_and(|max| self.depth >= max);
        match self.value {
            Value::String(s) => {
                let shortened = self.cfg.max_string_chars.and_then(|cap| shorten_string_if_smaller(s, cap));
                serializer.serialize_str(shortened.as_deref().unwrap_or(s))
            }
            Value::Array(items) => {
                let (shown, gap) = compact_shape(items.len(), self.cfg.array_keep_ends);
                if at_limit {
                    return serializer.serialize_str(&format!("[array: {shown} items]"));
                }
                let mut seq = serializer.serialize_seq(Some(shown))?;
                for item in &items[..gap.start] {
                    seq.serialize_element(&child(item))?;
                }
                if !gap.is_empty() {
                    seq.serialize_element(&format!("…[{} items omitted]…", gap.len()))?;
                    for item in &items[gap.end..] {
                        seq.serialize_element(&child(item))?;
                    }
                }
                seq.end()
            }
            Value::Object(map) => {
                let (shown, gap) = compact_shape(map.len(), self.cfg.object_keep_ends);
                if at_limit {
                    return serializer.serialize_str(&format!("[object: {shown} keys]"));
                }
                let mut out = serializer.serialize_map(Some(shown))?;
                let mut entries = map.iter();
                for (key, value) in entries.by_ref().take(gap.start) {
                    out.serialize_entry(key, &child(value))?;
                }
                if !gap.is_empty() {
                    out.serialize_entry(&unique_omitted_key(map), &format!("{} keys omitted", gap.len()))?;
                    for (key, value) in entries.skip(gap.len()) {
                        out.serialize_entry(key, &child(value))?;
                    }
                }
                out.end()
            }
            other => other.serialize(serializer),
        }
    }
}

fn compact_json_value(original: &Value, budget: usize) -> Option<String> {
    let mut writer = BoundedJsonWriter::new(budget);
    let mut encode = |cfg| writer.encode_if_fits(&CompactView { value: original, depth: 0, cfg });
    let mut cfg = CompactConfig::default();
    for max_chars in STRING_CAPS {
        cfg.max_string_chars = Some(max_chars);
        if let Some(encoded) = encode(cfg) {
            return Some(encoded);
        }
    }
    for keep_ends in ARRAY_KEEP_ENDS {
        cfg.array_keep_ends = Some(keep_ends);
        if let Some(encoded) = encode(cfg) {
            return Some(encoded);
        }
    }
    for keep_ends in OBJECT_KEEP_ENDS {
        cfg.object_keep_ends = Some(keep_ends);
        if let Some(encoded) = encode(cfg) {
            return Some(encoded);
        }
    }
    for max_depth in MAX_DEPTHS {
        cfg.max_depth = Some(max_depth);
        if let Some(encoded) = encode(cfg) {
            return Some(encoded);
        }
    }
    None
}
