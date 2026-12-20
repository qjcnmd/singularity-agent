use std::collections::HashSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::file_ops::{
    FileReadTracker, FileTrackStatus, format_diff_result, normalize_crlf, read_opened_text_file,
    resolve_tool_path,
};
use super::registry::{ABORTED_MESSAGE, ToolExecution, error_result};
use protocol::BuiltinToolName;

const SNIPPET_RADIUS: usize = 3;
const SNIPPET_MAX_LINE_CHARS: usize = 200;
const MAX_ANCHOR_CANDIDATES: usize = 20;
const CONTENT_WITNESS_MIN_NONEMPTY_LINES: usize = 2;
const CONTENT_WITNESS_MIN_CHARS: usize = 40;

#[derive(Debug, Deserialize)]
#[serde(try_from = "RawEditArgs")]
pub(crate) struct EditArgs {
    pub(crate) path: String,
    pub(crate) edits: Vec<Replacement>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEditArgs {
    path: String,
    #[serde(default, deserialize_with = "deserialize_edits_opt")]
    edits: Option<Vec<Replacement>>,
    old_text: Option<String>,
    new_text: Option<String>,
    replace_all: Option<bool>,
}

fn deserialize_edits_opt<'de, D>(deserializer: D) -> Result<Option<Vec<Replacement>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    match Option::<serde_json::Value>::deserialize(deserializer)? {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(raw)) => {
            serde_json::from_str(&raw).map(Some).map_err(serde::de::Error::custom)
        }
        Some(other) => serde_json::from_value(other).map(Some).map_err(serde::de::Error::custom),
    }
}

impl TryFrom<RawEditArgs> for EditArgs {
    type Error = &'static str;

    fn try_from(raw: RawEditArgs) -> Result<Self, Self::Error> {
        match (raw.edits, raw.old_text, raw.new_text) {
            (Some(edits), None, None) if raw.replace_all.is_none() => Ok(Self { path: raw.path, edits }),
            (Some(_), _, _) => {
                Err("cannot combine `edits` with top-level `old_text`/`new_text`/`replace_all`")
            }
            (None, Some(old_text), Some(new_text)) => Ok(Self {
                path: raw.path,
                edits: vec![Replacement {
                    old_text,
                    new_text,
                    replace_all: raw.replace_all.unwrap_or(false),
                }],
            }),
            (None, _, _) => Err("missing field `edits`"),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Replacement {
    pub(crate) old_text: String,
    pub(crate) new_text: String,
    #[serde(default, deserialize_with = "super::registry::deserialize_null_default")]
    pub(crate) replace_all: bool,
}

pub(crate) fn spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: BuiltinToolName::Edit.as_str().into(),
        description: "Apply targeted atomic replacements to an existing UTF-8 text file (preserves CRLF/LF and BOM). Read the file first unless old_text uniquely matches >=2 non-empty lines or >=40 chars; omit `1| ` line-number prefixes. Each old_text must match uniquely (or set replace_all=true); combine all non-overlapping edits to the same file in one call; issue edits to disjoint files in parallel.".into(),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path" },
                "edits": {
                    "type": "array",
                    "minItems": 1,
                    "description": "Non-overlapping replacements",
                    "items": {
                        "type": "object",
                        "properties": {
                            "old_text": { "type": "string", "minLength": 1, "description": "Exact text to replace (no line-number prefixes)" },
                            "new_text": { "type": "string", "description": "Replacement text (empty deletes)" },
                            "replace_all": { "type": "boolean", "default": false, "description": "Replace all occurrences (default false)" }
                        },
                        "required": ["old_text", "new_text"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["path", "edits"],
            "additionalProperties": false
        }),
    }
}

pub(crate) async fn execute(
    args: EditArgs,
    cwd: PathBuf,
    file_reads: Arc<FileReadTracker>,
    signal: CancellationToken,
) -> ToolExecution {
    if signal.is_cancelled() {
        return error_result(ABORTED_MESSAGE);
    }
    if args.edits.is_empty() {
        return error_result("edits must contain at least one replacement");
    }
    let target = resolve_tool_path(&cwd, &args.path);
    tokio::task::spawn_blocking(move || {
        execute_locked(&args, &target, &file_reads, &signal).unwrap_or_else(error_result)
    })
    .await
    .expect("tool worker completes while the runtime is running")
}

fn witness_metrics(old_normalized: &str) -> (usize, usize) {
    let trimmed = old_normalized.trim();
    if trimmed.is_empty() {
        return (0, 0);
    }
    let nonempty_lines = old_normalized.lines().filter(|line| !line.trim().is_empty()).count();
    (nonempty_lines, trimmed.chars().count())
}

fn meets_witness_bar(nonempty_lines: usize, trimmed_chars: usize) -> bool {
    nonempty_lines >= CONTENT_WITNESS_MIN_NONEMPTY_LINES || trimmed_chars >= CONTENT_WITNESS_MIN_CHARS
}

fn execute_locked(
    args: &EditArgs,
    raw_target: &Path,
    file_reads: &FileReadTracker,
    signal: &CancellationToken,
) -> Result<ToolExecution, String> {
    if signal.is_cancelled() {
        return Err(ABORTED_MESSAGE.into());
    }
    let target = raw_target
        .canonicalize()
        .map_err(|error| format!("Could not edit {}: {error}", args.path))?;
    let key = app_core::workspace_key(&target);
    let file = File::open(&target).map_err(|error| format!("Could not read {}: {error}", args.path))?;
    let metadata = file.metadata().map_err(|error| format!("Could not inspect {}: {error}", args.path))?;
    let status = file_reads.check_status(&key, &metadata);
    let content = read_opened_text_file(file, &args.path)?;
    let require_witness = status != FileTrackStatus::Unchanged;
    let (view, updated, used_fuzzy, exact_unique_witness) =
        match apply_edits(&content, &args.path, &args.edits) {
            Ok(res) => res,
            Err(_) if status == FileTrackStatus::ChangedOnDisk => {
                return Err(format!(
                    "Cannot edit {}: file changed on disk since last read; read it again.",
                    args.path
                ));
            }
            Err(_) if status == FileTrackStatus::Untracked => {
                return Err(format!("Cannot edit {}: read the file first.", args.path));
            }
            Err(error) => return Err(error),
        };
    if require_witness && !exact_unique_witness {
        return Err(match status {
            FileTrackStatus::ChangedOnDisk => format!(
                "Cannot edit {}: file changed on disk since last read; read it again (or provide exact unique old_text of at least {CONTENT_WITNESS_MIN_NONEMPTY_LINES} non-empty lines or {CONTENT_WITNESS_MIN_CHARS} chars).",
                args.path
            ),
            FileTrackStatus::Untracked => format!(
                "Cannot edit {}: read the file first (untracked edits require exact unique old_text of at least {CONTENT_WITNESS_MIN_NONEMPTY_LINES} non-empty lines or {CONTENT_WITNESS_MIN_CHARS} chars).",
                args.path
            ),
            FileTrackStatus::Unchanged => unreachable!("require_witness is false for Unchanged"),
        });
    }
    if signal.is_cancelled() {
        return Err(ABORTED_MESSAGE.into());
    }
    app_core::write_bytes_atomic(&target, updated.as_bytes())
        .map_err(|error| format!("Could not write {}: {error}", args.path))?;
    if let Ok(updated_meta) = std::fs::metadata(&target) {
        file_reads.record_edit(key, &updated_meta);
    }
    Ok(format_diff_result("Edited", &args.path, &view, &updated, used_fuzzy))
}

fn normalize_crlf_with_offsets(source: &str) -> (std::borrow::Cow<'_, str>, Vec<usize>) {
    let Some(first) = source.find("\r\n") else {
        return (std::borrow::Cow::Borrowed(source), Vec::new());
    };
    let mut view = String::with_capacity(source.len());
    let mut removed = Vec::new();
    let mut cursor = 0usize;
    let mut rel = first;
    loop {
        let pos = cursor + rel;
        view.push_str(&source[cursor..pos]);
        removed.push(view.len());
        view.push('\n');
        cursor = pos + 2;
        match source[cursor..].find("\r\n") {
            Some(next) => rel = next,
            None => break,
        }
    }
    view.push_str(&source[cursor..]);
    (std::borrow::Cow::Owned(view), removed)
}

fn push_replacement(
    out: &mut String,
    replacement: &str,
    reindent: Option<&(String, String)>,
    use_crlf: bool,
) {
    let can_reindent = reindent.is_some_and(|(old_indent, file_indent)| {
        !replacement.is_empty()
            && old_indent != file_indent
            && replacement
                .split('\n')
                .filter(|line| !line.trim().is_empty())
                .all(|line| line.starts_with(old_indent))
    });
    if !(can_reindent || use_crlf && replacement.contains('\n')) {
        out.push_str(replacement);
        return;
    }
    for (idx, line) in replacement.split('\n').enumerate() {
        if idx > 0 {
            out.push_str(if use_crlf { "\r\n" } else { "\n" });
        }
        if can_reindent
            && let Some((old_indent, file_indent)) = reindent
            && !line.trim().is_empty()
        {
            out.push_str(file_indent);
            out.push_str(line.strip_prefix(old_indent).unwrap_or(line));
        } else {
            out.push_str(line);
        }
    }
}

fn apply_edits<'a>(
    content: &'a str,
    display_path: &str,
    edits: &[Replacement],
) -> Result<(std::borrow::Cow<'a, str>, String, bool, bool), String> {
    let source = app_core::strip_utf8_bom(content);
    let (view, removed) = normalize_crlf_with_offsets(source);
    let source_offset = |offset| {
        if removed.is_empty() {
            offset
        } else {
            offset + removed.partition_point(|removed| *removed < offset)
        }
    };
    let mut matches = Vec::with_capacity(edits.len());
    let mut used_fuzzy = false;
    let mut all_exact_unique = true;
    let mut any_hunk_witness = false;
    let mut total_witness_lines = 0usize;
    let mut total_witness_chars = 0usize;
    let mut errors = Vec::new();
    let mut cache = MatchCache::default();
    for (index, edit) in edits.iter().enumerate() {
        if edit.new_text.contains('\0') {
            errors.push(format!("edits[{index}].new_text must not contain NUL bytes"));
        }
        let old = normalize_crlf(&edit.old_text);
        if old.is_empty() {
            errors.push(format!("edits[{index}].old_text must not be empty"));
            continue;
        }
        match find_matches(&view, &old, edit.replace_all, index, display_path, &mut cache) {
            Ok(plans) => {
                if edit.replace_all || plans.len() != 1 || plans[0].fuzzy {
                    all_exact_unique = false;
                } else {
                    let (lines, chars) = witness_metrics(&old);
                    if meets_witness_bar(lines, chars) {
                        any_hunk_witness = true;
                    }
                    total_witness_lines = total_witness_lines.saturating_add(lines);
                    total_witness_chars = total_witness_chars.saturating_add(chars);
                }
                for plan in plans {
                    used_fuzzy |= plan.fuzzy;
                    matches.push((source_offset(plan.start), source_offset(plan.end), index, plan.reindent));
                }
            }
            Err(error) => errors.push(error),
        }
    }
    matches.sort_unstable_by_key(|(start, end, index, _)| (*start, *end, *index));
    let mut reported_overlaps = HashSet::new();
    let mut active: Vec<(usize, usize)> = Vec::new();
    for &(start, end, index, _) in &matches {
        active.retain(|(active_end, _)| *active_end > start);
        for &(_, prev_index) in &active {
            let key = (prev_index.min(index), prev_index.max(index));
            if reported_overlaps.insert(key) {
                errors.push(format!(
                    "edits[{prev_index}] and edits[{index}] overlap. Merge them into one replacement."
                ));
            }
        }
        active.push((end, index));
    }
    if !errors.is_empty() {
        return Err(errors.join("\n\n"));
    }
    let mut updated = String::with_capacity(content.len());
    if content.starts_with('\u{feff}') {
        updated.push('\u{feff}');
    }
    let mut cursor = 0;
    for (start, end, index, reindent) in matches {
        updated.push_str(&source[cursor..start]);
        let region = &source[start..end];
        let raw_replacement = normalize_crlf(&edits[index].new_text);
        let use_crlf = region.contains("\r\n") || (!region.contains('\n') && !removed.is_empty());
        push_replacement(&mut updated, &raw_replacement, reindent.as_ref(), use_crlf);
        cursor = end;
    }
    updated.push_str(&source[cursor..]);
    if updated == content {
        return Err("No changes: replacements leave file unchanged.".into());
    }
    let exact_unique_witness =
        all_exact_unique && (any_hunk_witness || meets_witness_bar(total_witness_lines, total_witness_chars));
    Ok((view, updated, used_fuzzy, exact_unique_witness))
}

struct MatchPlan {
    start: usize,
    end: usize,
    reindent: Option<(String, String)>,
    fuzzy: bool,
}

struct LineSpan<'a> {
    text: &'a str,
    start: usize,
    end: usize,
    has_nl: bool,
}

fn ambiguous_error(index: usize, path: &str, mode_label: Option<&str>) -> String {
    let mode = mode_label.map_or(String::new(), |label| format!(" ({label})"));
    format!("edits[{index}].old_text matches more than once in {path}{mode}; add surrounding lines.")
}

struct NormalizedView {
    norm: String,
    byte_start: Vec<usize>,
    byte_end: Vec<usize>,
}

#[derive(Default)]
struct MatchCache<'a> {
    lines: Option<Vec<LineSpan<'a>>>,
    norm_ws: Option<NormalizedView>,
    norm_unicode: Option<NormalizedView>,
}

impl MatchCache<'_> {
    fn normalized(&mut self, view: &str, unicode: bool) -> &NormalizedView {
        let slot = if unicode {
            &mut self.norm_unicode
        } else {
            &mut self.norm_ws
        };
        slot.get_or_insert_with(|| {
            let (norm, byte_start, byte_end) = normalize_with_map(view, unicode);
            NormalizedView { norm, byte_start, byte_end }
        })
    }
}

struct EditTarget<'a> {
    old: &'a str,
    replace_all: bool,
    index: usize,
    path: &'a str,
}

fn find_matches<'a>(
    view: &'a str,
    old: &str,
    replace_all: bool,
    index: usize,
    path: &str,
    cache: &mut MatchCache<'a>,
) -> Result<Vec<MatchPlan>, String> {
    if replace_all {
        let plans: Vec<MatchPlan> = view
            .match_indices(old)
            .map(|(start, _)| MatchPlan {
                start,
                end: start + old.len(),
                reindent: None,
                fuzzy: false,
            })
            .collect();
        if !plans.is_empty() {
            return Ok(plans);
        }
    } else if let Some(start) = view.find(old) {
        let next = start + old.chars().next().expect("old text is nonempty").len_utf8();
        if view[next..].contains(old) {
            return Err(ambiguous_error(index, path, None));
        }
        return Ok(vec![MatchPlan {
            start,
            end: start + old.len(),
            reindent: None,
            fuzzy: false,
        }]);
    }
    if !old.chars().any(|ch| !ch.is_whitespace()) {
        return Err(not_found_error(view, old, index, path, &mut cache.lines));
    }
    let target = EditTarget { old, replace_all, index, path };
    for (unicode, label) in [
        (false, "ignoring trailing whitespace"),
        (true, "normalizing Unicode punctuation/spaces"),
    ] {
        let normalized = cache.normalized(view, unicode);
        let plans = find_normalized_matches(view, normalized, &target, unicode, label)?;
        if !plans.is_empty() {
            return Ok(plans);
        }
    }
    let lines = cache.lines.get_or_insert_with(|| split_line_spans(view));
    let plans = find_line_block_matches(lines, old, replace_all, "ignoring outer indentation", index, path)?;
    if !plans.is_empty() {
        return Ok(plans);
    }
    Err(not_found_error(view, old, index, path, &mut cache.lines))
}

fn find_normalized_matches(
    view: &str,
    normalized: &NormalizedView,
    target: &EditTarget<'_>,
    unicode: bool,
    mode_label: &str,
) -> Result<Vec<MatchPlan>, String> {
    let EditTarget { old, replace_all, index, path } = *target;
    let norm_old = normalize_text(old, unicode);
    if !norm_old.chars().any(|ch| !ch.is_whitespace()) {
        return Ok(Vec::new());
    }
    let last_line_trimmed = !old.ends_with('\n')
        && old
            .rsplit('\n')
            .next()
            .and_then(|segment| segment.chars().next_back())
            .is_some_and(|ch| matches!(normalize_char(ch, unicode), ' ' | '\t'));
    let (norm_view, byte_start, byte_end) =
        (normalized.norm.as_str(), &normalized.byte_start, &normalized.byte_end);
    let mut matched = Vec::new();
    let mut offset = 0usize;
    while let Some(rel) = norm_view[offset..].find(&norm_old) {
        let ns = offset + rel;
        let ne = ns + norm_old.len();
        let at_eol = ne == norm_view.len() || norm_view.as_bytes()[ne] == b'\n';
        if last_line_trimmed && !at_eol {
            offset = ns + norm_view[ns..].chars().next().expect("nonempty match").len_utf8();
            continue;
        }
        if !replace_all && !matched.is_empty() {
            return Err(ambiguous_error(index, path, Some(mode_label)));
        }
        let orig_end = if ne == norm_view.len() {
            view.len()
        } else if norm_view.as_bytes()[ne] == b'\n' {
            byte_start[ne]
        } else {
            byte_end[ne]
        };
        matched.push(MatchPlan {
            start: byte_start[ns],
            end: orig_end,
            reindent: None,
            fuzzy: true,
        });
        offset = if replace_all {
            ne
        } else {
            ns + norm_view[ns..].chars().next().expect("nonempty match").len_utf8()
        };
    }
    Ok(matched)
}

fn normalize_char(ch: char, unicode: bool) -> char {
    if !unicode {
        return ch;
    }
    match ch {
        '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' | '\u{2032}' => '\'',
        '\u{201C}' | '\u{201D}' | '\u{201E}' | '\u{201F}' | '\u{2033}' => '"',
        '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2015}' | '\u{2212}' => '-',
        '\u{00A0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' => ' ',
        _ => ch,
    }
}

fn trimmed_norm_end(segment: &str, unicode: bool) -> usize {
    if !unicode {
        let bytes = segment.as_bytes();
        let mut end = bytes.len();
        while end > 0 && matches!(bytes[end - 1], b' ' | b'\t') {
            end -= 1;
        }
        return end;
    }
    let mut trimmed_end = segment.len();
    for (rel, ch) in segment.char_indices().rev() {
        if matches!(normalize_char(ch, true), ' ' | '\t') {
            trimmed_end = rel;
        } else {
            break;
        }
    }
    trimmed_end
}

fn normalize_text(text: &str, unicode: bool) -> String {
    let mut norm = String::with_capacity(text.len());
    for (idx, segment) in text.split('\n').enumerate() {
        if idx > 0 {
            norm.push('\n');
        }
        let end = trimmed_norm_end(segment, unicode);
        if unicode {
            for ch in segment[..end].chars() {
                norm.push(normalize_char(ch, true));
            }
        } else {
            norm.push_str(&segment[..end]);
        }
    }
    norm
}

pub(super) fn normalize_with_map(text: &str, unicode: bool) -> (String, Vec<usize>, Vec<usize>) {
    let mut norm = String::with_capacity(text.len());
    let mut byte_start = Vec::with_capacity(text.len() + 1);
    let mut byte_end = Vec::with_capacity(text.len() + 1);
    byte_end.push(0);
    let mut line_start = 0usize;
    for segment in text.split('\n') {
        let trimmed_end = trimmed_norm_end(segment, unicode);
        for (rel, ch) in segment[..trimmed_end].char_indices() {
            let (orig_s, orig_e, prev) = (line_start + rel, line_start + rel + ch.len_utf8(), norm.len());
            norm.push(normalize_char(ch, unicode));
            for _ in prev..norm.len() {
                byte_start.push(orig_s);
                byte_end.push(orig_e);
            }
        }
        let nl_pos = line_start + segment.len();
        if nl_pos < text.len() {
            norm.push('\n');
            byte_start.push(nl_pos);
            byte_end.push(nl_pos + 1);
            line_start = nl_pos + 1;
        }
    }
    byte_start.push(text.len());
    (norm, byte_start, byte_end)
}

fn split_line_spans(view: &str) -> Vec<LineSpan<'_>> {
    let (mut spans, mut start) = (Vec::new(), 0usize);
    for (idx, _) in view.match_indices('\n') {
        spans.push(LineSpan {
            text: &view[start..idx],
            start,
            end: idx,
            has_nl: true,
        });
        start = idx + 1;
    }
    if start < view.len() || spans.is_empty() {
        spans.push(LineSpan {
            text: &view[start..],
            start,
            end: view.len(),
            has_nl: false,
        });
    }
    spans
}

fn normalize_line(line: &str, base_indent: &str) -> String {
    if line.trim().is_empty() {
        return String::new();
    }
    let slice = line.strip_prefix(base_indent).unwrap_or(line);
    let mapped: String = slice.chars().map(|ch| normalize_char(ch, true)).collect();
    mapped.trim_end_matches([' ', '\t']).to_string()
}

fn leading_indent(line: &str) -> &str {
    &line[..line.bytes().take_while(|b| matches!(b, b' ' | b'\t')).count()]
}

fn common_indent<'a>(lines: impl Iterator<Item = &'a str>) -> &'a str {
    let mut common: Option<&str> = None;
    for line in lines.filter(|line| !line.trim().is_empty()) {
        let indent = leading_indent(line);
        common = Some(match common {
            None => indent,
            Some(prev) => &prev[..prev.bytes().zip(indent.bytes()).take_while(|(a, b)| a == b).count()],
        });
    }
    common.unwrap_or("")
}

fn line_matches_norm(raw: &str, expected: &str, base_indent: &str) -> bool {
    if raw.trim().is_empty() {
        return expected.is_empty();
    }
    if expected.is_empty() {
        return false;
    }
    let slice = raw.strip_prefix(base_indent).unwrap_or(raw);
    let end = trimmed_norm_end(slice, true);
    slice[..end].chars().map(|ch| normalize_char(ch, true)).eq(expected.chars())
}

fn line_matches_anchor(raw: &str, expected: &str) -> bool {
    if raw.trim().is_empty() {
        return false;
    }
    let trimmed = raw.trim_start_matches([' ', '\t']);
    let end = trimmed_norm_end(trimmed, true);
    trimmed[..end].chars().map(|ch| normalize_char(ch, true)).eq(expected.chars())
}

fn find_line_block_matches(
    lines: &[LineSpan<'_>],
    old: &str,
    replace_all: bool,
    mode_label: &str,
    index: usize,
    path: &str,
) -> Result<Vec<MatchPlan>, String> {
    let (old_body, old_has_nl) = old.strip_suffix('\n').map_or((old, false), |body| (body, true));
    let old_lines: Vec<&str> = old_body.split('\n').collect();
    if old_lines.is_empty() || old_lines.len() > lines.len() {
        return Ok(Vec::new());
    }
    let old_indent = common_indent(old_lines.iter().copied());
    let old_norm: Vec<String> = old_lines.iter().map(|line| normalize_line(line, old_indent)).collect();
    let anchor = old_norm
        .iter()
        .enumerate()
        .find(|(_, line)| !line.is_empty())
        .map(|(offset, line)| (offset, line.trim_start_matches([' ', '\t'])));
    let mut matched = Vec::new();
    let mut idx = 0usize;
    while idx + old_lines.len() <= lines.len() {
        let window = &lines[idx..idx + old_lines.len()];
        let last = window.last().expect("nonempty window");
        if old_has_nl && !last.has_nl {
            idx += 1;
            continue;
        }
        if let Some((offset, expected)) = anchor
            && !line_matches_anchor(window[offset].text, expected)
        {
            idx += 1;
            continue;
        }
        let file_indent = common_indent(window.iter().map(|span| span.text));
        if !window
            .iter()
            .zip(&old_norm)
            .all(|(span, expected)| line_matches_norm(span.text, expected, file_indent))
        {
            idx += 1;
            continue;
        }
        if !replace_all && !matched.is_empty() {
            return Err(ambiguous_error(index, path, Some(mode_label)));
        }
        let start = window.first().expect("nonempty window").start;
        let end = last.end + usize::from(old_has_nl);
        let reindent = (file_indent != old_indent).then(|| (old_indent.to_string(), file_indent.to_string()));
        matched.push(MatchPlan { start, end, reindent, fuzzy: true });
        idx += if replace_all { old_lines.len() } else { 1 };
    }
    Ok(matched)
}

fn truncate_snippet_line(text: &str) -> String {
    match text.char_indices().nth(SNIPPET_MAX_LINE_CHARS) {
        Some((byte_idx, _)) => format!("{}…[truncated]", &text[..byte_idx]),
        None => text.to_owned(),
    }
}

fn not_found_error<'a>(
    view: &'a str,
    old: &str,
    index: usize,
    path: &str,
    cached_lines: &mut Option<Vec<LineSpan<'a>>>,
) -> String {
    let lines = cached_lines.get_or_insert_with(|| split_line_spans(view));
    let mut best_hits: Vec<usize> = Vec::new();
    for anchor in old.split('\n').map(str::trim).filter(|line| !line.is_empty()).take(MAX_ANCHOR_CANDIDATES) {
        let hits: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, span)| span.text.trim() == anchor)
            .take(4)
            .map(|(idx, _)| idx)
            .collect();
        if hits.is_empty() {
            continue;
        }
        if hits.len() == 1 {
            best_hits = hits;
            break;
        }
        if best_hits.is_empty() || hits.len() < best_hits.len() {
            best_hits = hits;
        }
    }
    if let Some(&first_idx) = best_hits.first() {
        let hit_list =
            best_hits.iter().take(3).map(|idx| (idx + 1).to_string()).collect::<Vec<_>>().join(", ");
        let start = first_idx.saturating_sub(SNIPPET_RADIUS);
        let end = (first_idx + SNIPPET_RADIUS + 1).min(lines.len());
        let snippet = (start..end)
            .map(|idx| format!("{}| {}", idx + 1, truncate_snippet_line(lines[idx].text)))
            .collect::<Vec<_>>()
            .join("\n");
        return format!("edits[{index}].old_text was not found in {path} (near L{hit_list}):\n{snippet}",);
    }
    format!("edits[{index}].old_text was not found in {path}.")
}
