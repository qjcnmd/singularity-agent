use std::io;
use std::path::Path;

use serde::Serialize;
use serde::ser::{SerializeMap, SerializeSeq};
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
    memchr::memchr_iter(b'\n', text.as_bytes()).count() + usize::from(!text.ends_with('\n'))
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

#[derive(Clone, Copy)]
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

impl Serialize for CompactView<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.value {
            Value::String(s) => {
                if let Some(max_chars) = self.cfg.max_string_chars
                    && let Some(shortened) = shorten_string_if_smaller(s, max_chars)
                {
                    return serializer.serialize_str(&shortened);
                }
                serializer.serialize_str(s)
            }
            Value::Array(items) => {
                if let Some(max_depth) = self.cfg.max_depth
                    && self.depth >= max_depth
                {
                    let shown_len = self.cfg.array_keep_ends.map_or(items.len(), |keep| {
                        let threshold = keep.saturating_mul(2);
                        if items.len() > threshold {
                            threshold + 1
                        } else {
                            items.len()
                        }
                    });
                    return serializer.serialize_str(&format!("[array: {shown_len} items]"));
                }
                if let Some(keep) = self.cfg.array_keep_ends {
                    let threshold = keep.saturating_mul(2);
                    if items.len() > threshold {
                        let omitted = items.len() - threshold;
                        let mut seq = serializer.serialize_seq(Some(threshold + 1))?;
                        for item in &items[..keep] {
                            seq.serialize_element(&CompactView {
                                value: item,
                                depth: self.depth + 1,
                                cfg: self.cfg,
                            })?;
                        }
                        seq.serialize_element(&format!("…[{omitted} items omitted]…"))?;
                        for item in &items[items.len() - keep..] {
                            seq.serialize_element(&CompactView {
                                value: item,
                                depth: self.depth + 1,
                                cfg: self.cfg,
                            })?;
                        }
                        return seq.end();
                    }
                }
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(&CompactView {
                        value: item,
                        depth: self.depth + 1,
                        cfg: self.cfg,
                    })?;
                }
                seq.end()
            }
            Value::Object(map) => {
                if let Some(max_depth) = self.cfg.max_depth
                    && self.depth >= max_depth
                {
                    let shown_len = self.cfg.object_keep_ends.map_or(map.len(), |keep| {
                        let threshold = keep.saturating_mul(2);
                        if map.len() > threshold {
                            threshold + 1
                        } else {
                            map.len()
                        }
                    });
                    return serializer.serialize_str(&format!("[object: {shown_len} keys]"));
                }
                if let Some(keep) = self.cfg.object_keep_ends {
                    let threshold = keep.saturating_mul(2);
                    if map.len() > threshold {
                        let total = map.len();
                        let omitted = total - threshold;
                        let marker_key = unique_omitted_key(map);
                        let mut out = serializer.serialize_map(Some(threshold + 1))?;
                        for (idx, (k, v)) in map.iter().enumerate() {
                            if idx == keep {
                                out.serialize_entry(&marker_key, &format!("{omitted} keys omitted"))?;
                            }
                            if idx < keep || idx >= total - keep {
                                out.serialize_entry(
                                    k,
                                    &CompactView {
                                        value: v,
                                        depth: self.depth + 1,
                                        cfg: self.cfg,
                                    },
                                )?;
                            }
                        }
                        return out.end();
                    }
                }
                let mut out = serializer.serialize_map(Some(map.len()))?;
                for (k, v) in map {
                    out.serialize_entry(
                        k,
                        &CompactView {
                            value: v,
                            depth: self.depth + 1,
                            cfg: self.cfg,
                        },
                    )?;
                }
                out.end()
            }
            other => other.serialize(serializer),
        }
    }
}

fn encode_compact_if_fits(value: &Value, cfg: CompactConfig, budget: usize) -> Option<String> {
    let mut writer = BoundedJsonWriter {
        buf: Vec::with_capacity(budget.min(4096)),
        limit: budget,
        overflowed: false,
    };
    let view = CompactView { value, depth: 0, cfg };
    match serde_json::to_writer(&mut writer, &view) {
        Ok(()) if !writer.overflowed => Some(String::from_utf8(writer.buf).expect("serde_json emits UTF-8")),
        _ => None,
    }
}

fn compact_json_value(original: &Value, budget: usize) -> Option<String> {
    let mut cfg = CompactConfig {
        max_string_chars: None,
        array_keep_ends: None,
        object_keep_ends: None,
        max_depth: None,
    };
    for max_chars in STRING_CAPS {
        cfg.max_string_chars = Some(max_chars);
        if let Some(encoded) = encode_compact_if_fits(original, cfg, budget) {
            return Some(encoded);
        }
    }
    for keep_ends in ARRAY_KEEP_ENDS {
        cfg.array_keep_ends = Some(keep_ends);
        if let Some(encoded) = encode_compact_if_fits(original, cfg, budget) {
            return Some(encoded);
        }
    }
    for keep_ends in OBJECT_KEEP_ENDS {
        cfg.object_keep_ends = Some(keep_ends);
        if let Some(encoded) = encode_compact_if_fits(original, cfg, budget) {
            return Some(encoded);
        }
    }
    for max_depth in MAX_DEPTHS {
        cfg.max_depth = Some(max_depth);
        if let Some(encoded) = encode_compact_if_fits(original, cfg, budget) {
            return Some(encoded);
        }
    }
    None
}
