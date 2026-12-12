use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek};
use std::path::Path;

use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::file_ops::{FileReadTracker, MAX_SINGLE_SNAPSHOT_BYTES, resolve_tool_path};
use super::registry::{
    ABORTED_MESSAGE, DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, READ_TOOL_NAME, ToolDisplay, ToolExecution,
    default_cap_summary, default_max_kb, error_result,
};

const MAX_LINE_COUNT_SCAN_BYTES: usize = 64 * 1024 * 1024;
const MIN_DEDUP_READ_BYTES: usize = 512;
const AUTO_OUTLINE_MIN_LINES: usize = 350;
const AUTO_OUTLINE_MIN_BYTES: u64 = 14 * 1024;
const AUTO_OUTLINE_HEAD_LINES: usize = 80;
const AUTO_PREVIEW_HEAD_LINES: usize = 120;
const AUTO_PREVIEW_MAX_BYTES: usize = 16 * 1024;
const AUTO_OUTLINE_MAP_MAX_BYTES: usize = 4 * 1024;
const AUTO_OUTLINE_MIN_DECLS: usize = 3;
const AUTO_OUTLINE_SCAN_MAX_BYTES: usize = 4 * 1024 * 1024;
const AUTO_OUTLINE_LINE_MAX_CHARS: usize = 120;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadArgs {
    pub(crate) path: String,
    pub(crate) offset: Option<u64>,
    pub(crate) limit: Option<u64>,
}

pub(crate) fn spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: READ_TOOL_NAME.to_string(),
        description: format!(
            "Read a text file (1-indexed `N| ` line prefixes are reference only), image (PNG/JPEG/WebP/GIF/BMP), or directory. Capped at {}; use offset/limit to paginate.",
            default_cap_summary(),
        ),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File or directory path (relative or absolute)" },
                "offset": { "type": "integer", "minimum": 1, "description": "1-indexed start line" },
                "limit": { "type": "integer", "minimum": 1, "description": format!("Max lines (default {DEFAULT_MAX_LINES})") },
            },
            "required": ["path"],
            "additionalProperties": false,
        }),
    }
}

pub(crate) fn execute(
    args: &ReadArgs,
    cwd: &Path,
    file_reads: &FileReadTracker,
    signal: &CancellationToken,
) -> ToolExecution {
    if signal.is_cancelled() {
        return error_result(ABORTED_MESSAGE);
    }
    let full_path = resolve_tool_path(cwd, &args.path);
    if full_path.is_dir() {
        return read_directory_listing(&full_path, &args.path);
    }
    let file = match File::open(&full_path) {
        Ok(file) => file,
        Err(error) => return error_result(format!("Could not read file: {}. {error}", args.path)),
    };
    let metadata = file.metadata().ok();
    let canonical_key = full_path.canonicalize().ok().map(|path| app_core::workspace_key(&path));
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    match reader.fill_buf() {
        Ok(bytes) if looks_like_image(bytes) => {
            drop(reader);
            return super::view_image::load_image(&full_path, &args.path, signal);
        }
        Ok(bytes) if bytes.contains(&0) => {
            return error_result(format!("{} is a binary file, not text.", args.path));
        }
        Ok(_) => {}
        Err(error) => return error_result(format!("Could not read file: {}. {error}", args.path)),
    }
    let (execution, read_span, full_text) = if args.offset.is_none()
        && args.limit.is_none()
        && let Some(file_bytes) = metadata.as_ref().map(std::fs::Metadata::len)
        && file_bytes > AUTO_OUTLINE_MIN_BYTES
    {
        match try_large_file_preview(&args.path, file_bytes, &mut reader, signal) {
            Some((exec, span)) => (exec, span, None),
            None => {
                if let Err(error) = reader.rewind() {
                    return error_result(format!("Could not read file: {}. {error}", args.path));
                }
                execute_reader(&args.path, args.offset, args.limit, &mut reader, signal)
            }
        }
    } else {
        execute_reader(&args.path, args.offset, args.limit, &mut reader, signal)
    };
    if !execution.is_error
        && let (Some(key), Some(metadata)) = (canonical_key, metadata.as_ref())
    {
        if let Some((start_line, end_line)) = read_span {
            if execution.content.len() >= MIN_DEDUP_READ_BYTES
                && file_reads.is_span_in_context(&key, metadata, start_line, end_line)
            {
                return ToolExecution::text(format!(
                    "[Already in context: {} lines {start_line}-{end_line} unchanged since earlier read.]",
                    args.path
                ));
            }
            if args.offset.is_none()
                && args.limit.is_none()
                && let Some(ref current_text) = full_text
                && file_reads.has_stale_snapshot(&key, metadata)
                && let Some(diff) = file_reads.try_reread_diff(&key, metadata, current_text)
            {
                file_reads.record_reread_diff_snapshot(key, metadata, full_text);
                let mut diff_exec = ToolExecution::text(format!(
                    "[Re-read diff vs previous read; pass offset=1 to read full file.]\n{diff}"
                ));
                diff_exec.display = execution.display;
                diff_exec.read_source = execution.read_source;
                return diff_exec;
            }
            file_reads.record_read_span_and_snapshot(key, metadata, start_line, end_line, full_text);
        } else {
            file_reads.record_metadata(key, metadata);
        }
    }
    execution
}

fn looks_like_image(bytes: &[u8]) -> bool {
    match image::guess_format(bytes) {
        Ok(
            image::ImageFormat::Png
            | image::ImageFormat::Jpeg
            | image::ImageFormat::WebP
            | image::ImageFormat::Gif,
        ) => true,
        Ok(image::ImageFormat::Bmp) => {
            bytes.len() >= 14
                && (bytes.contains(&0)
                    || std::str::from_utf8(bytes).is_err_and(|err| err.error_len().is_some()))
        }
        _ => false,
    }
}

fn execute_reader(
    path: &str,
    offset: Option<u64>,
    limit: Option<u64>,
    reader: &mut impl BufRead,
    signal: &CancellationToken,
) -> (ToolExecution, Option<(usize, usize)>, Option<String>) {
    if offset == Some(0) {
        return (error_result("offset must be at least 1"), None, None);
    }
    if limit == Some(0) {
        return (error_result("limit must be at least 1"), None, None);
    }
    let start_line =
        offset.map_or(0, |offset| usize::try_from(offset).unwrap_or(usize::MAX).saturating_sub(1));
    let start_line_display = start_line + 1;
    let user_line_limit = limit.map_or(DEFAULT_MAX_LINES, |limit| {
        usize::try_from(limit).unwrap_or(DEFAULT_MAX_LINES).min(DEFAULT_MAX_LINES)
    });
    let mut state = ReadState {
        selected: Vec::new(),
        selected_bytes: 0,
        selected_truncated: false,
        incomplete_line: false,
        total_lines: None,
    };
    let mut line_number = 0usize;
    let mut unfinished_line = false;
    loop {
        if signal.is_cancelled() {
            return (error_result(ABORTED_MESSAGE), None, None);
        }
        if line_number < start_line {
            match reader.skip_until(b'\n') {
                Ok(0) => break,
                Ok(_) => {
                    line_number += 1;
                    continue;
                }
                Err(error) => {
                    return (error_result(format!("Could not read file: {path}. {error}")), None, None);
                }
            }
        }
        let mut line_reader = std::io::Read::take(&mut *reader, (DEFAULT_MAX_BYTES + 4) as u64);
        let (line, hit_newline) = match read_line_bytes(&mut line_reader) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => {
                return (error_result(format!("Could not read file: {path}. {error}")), None, None);
            }
        };
        if signal.is_cancelled() {
            return (error_result(ABORTED_MESSAGE), None, None);
        }
        let line_slice = if line_number == 0 {
            app_core::strip_utf8_bom_bytes(&line)
        } else {
            &line
        };
        line_number += 1;
        let text = String::from_utf8_lossy(line_slice);
        let prefix_len = line_number.ilog10() as usize + 3;
        let next_bytes =
            state.selected_bytes + prefix_len + text.len() + usize::from(!state.selected.is_empty());
        if next_bytes > DEFAULT_MAX_BYTES {
            if state.selected.is_empty() {
                let text_budget = DEFAULT_MAX_BYTES.saturating_sub(prefix_len);
                let prefix = &text[..text.floor_char_boundary(text_budget)];
                state.selected.push(format!("{prefix}…[truncated]"));
                state.incomplete_line = true;
            }
            unfinished_line = !hit_newline;
            state.selected_truncated = true;
            break;
        }
        state.selected.push(text.into_owned());
        state.selected_bytes = next_bytes;
        if state.selected.len() >= user_line_limit {
            state.selected_truncated = match reader.fill_buf() {
                Ok(remaining) => !remaining.is_empty(),
                Err(error) => {
                    return (error_result(format!("Could not read file: {path}. {error}")), None, None);
                }
            };
            break;
        }
    }

    if line_number == 0 && start_line_display == 1 {
        return (
            ToolExecution::text(String::new()).with_read_source(read_source(start_line_display, &state)),
            None,
            None,
        );
    }

    if start_line >= line_number {
        return (
            error_result(format!(
                "Offset {start_line_display} is beyond end of file ({line_number} lines total)"
            )),
            None,
            None,
        );
    }

    if state.selected_truncated {
        if unfinished_line && let Err(error) = reader.skip_until(b'\n') {
            return (error_result(format!("Could not read file: {path}. {error}")), None, None);
        }
        match count_remaining_lines(reader, signal) {
            Ok((remaining_after, exact)) => {
                state.total_lines = Some((line_number.saturating_add(remaining_after), exact));
            }
            Err(error) => {
                if signal.is_cancelled() {
                    return (error_result(ABORTED_MESSAGE), None, None);
                }
                return (error_result(format!("Could not read file: {path}. {error}")), None, None);
            }
        }
    }

    let end_line_display = start_line_display + state.selected.len().saturating_sub(1);
    let read_span = (!state.selected.is_empty()).then_some((start_line_display, end_line_display));
    let full_text = (!state.selected_truncated
        && !state.incomplete_line
        && start_line_display == 1
        && state.selected_bytes <= MAX_SINGLE_SNAPSHOT_BYTES)
        .then(|| state.selected.join("\n"));
    let (llm_output, display_output) = render_read_output(start_line_display, &state);
    let mut execution =
        ToolExecution::text(llm_output).with_read_source(read_source(start_line_display, &state));
    execution.display = Some(Box::new(ToolDisplay {
        output: display_output,
        background_task_id: None,
    }));
    (execution, read_span, full_text)
}

fn read_line_bytes(reader: &mut impl BufRead) -> std::io::Result<Option<(Vec<u8>, bool)>> {
    let mut bytes = Vec::new();
    if reader.read_until(b'\n', &mut bytes)? == 0 {
        return Ok(None);
    }
    let hit_newline = bytes.ends_with(b"\n");
    if hit_newline {
        bytes.pop();
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    }
    Ok(Some((bytes, hit_newline)))
}

fn count_remaining_lines(
    reader: &mut impl BufRead,
    signal: &CancellationToken,
) -> std::io::Result<(usize, bool)> {
    let mut lines = 0usize;
    let mut scanned = 0usize;
    let mut saw_any_after_nl = false;
    loop {
        if signal.is_cancelled() {
            return Err(std::io::Error::other(ABORTED_MESSAGE));
        }
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        let len = buf.len();
        lines = lines.saturating_add(buf.iter().filter(|&&b| b == b'\n').count());
        saw_any_after_nl = buf[len - 1] != b'\n';
        reader.consume(len);
        scanned = scanned.saturating_add(len);
        if scanned >= MAX_LINE_COUNT_SCAN_BYTES {
            return Ok((lines.saturating_add(usize::from(saw_any_after_nl)), false));
        }
    }
    if saw_any_after_nl {
        lines = lines.saturating_add(1);
    }
    Ok((lines, true))
}

fn read_source(start_line_display: usize, state: &ReadState) -> protocol::ReadSource {
    protocol::ReadSource {
        start_line: start_line_display as u64,
        line_count: state.selected.len() as u64,
    }
}

struct ReadState {
    selected: Vec<String>,
    selected_bytes: usize,
    selected_truncated: bool,
    incomplete_line: bool,
    total_lines: Option<(usize, bool)>,
}

fn render_read_output(start_line_display: usize, state: &ReadState) -> (String, String) {
    let display_body = state.selected.join("\n");
    let mut numbered_body = String::with_capacity(display_body.len() + state.selected.len() * 6);
    for (index, line) in state.selected.iter().enumerate() {
        if index > 0 {
            numbered_body.push('\n');
        }
        let line_no = start_line_display + index;
        let _ = write!(numbered_body, "{line_no}| {line}");
    }
    if state.selected_truncated && !state.selected.is_empty() {
        let end_line_display = start_line_display + (state.selected.len() - 1);
        let next_offset = end_line_display + 1;
        let footer = if state.incomplete_line {
            let total_hint = match state.total_lines {
                Some((total, true)) => format!(" (of {total} lines)"),
                Some((total, false)) => format!(" (of >{total} lines)"),
                None => String::new(),
            };
            format!(
                "[Line {start_line_display} exceeds {}KB{total_hint}; only its prefix is shown. Use bash to read this line in byte ranges. For following lines use offset={next_offset}.]",
                default_max_kb()
            )
        } else {
            match state.total_lines {
                Some((total, true)) => {
                    let remaining = total.saturating_sub(end_line_display);
                    format!(
                        "[Showing lines {start_line_display}-{end_line_display} of {total} ({remaining} remaining). Pass offset={next_offset} (and optional limit), or use grep to jump to symbols.]"
                    )
                }
                Some((total, false)) => format!(
                    "[Showing lines {start_line_display}-{end_line_display} of >{total} lines. Pass offset={next_offset} (and optional limit), or use grep to jump to symbols.]"
                ),
                None => format!(
                    "[Showing lines {start_line_display}-{end_line_display}. Pass offset={next_offset} (and optional limit), or use grep to jump to symbols.]"
                ),
            }
        };
        return (format!("{numbered_body}\n\n{footer}"), format!("{display_body}\n\n{footer}"));
    }
    (numbered_body, display_body)
}

const MAX_DIR_LIST_ENTRIES: usize = 200;

fn format_dir_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn read_directory_listing(dir: &Path, display_path: &str) -> ToolExecution {
    let entries_iter = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(error) => return error_result(format!("Could not read directory: {display_path}. {error}")),
    };
    let mut items: Vec<(bool, String, u64)> = Vec::new();
    for ent in entries_iter.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        let meta = ent.metadata().ok();
        let is_dir = meta.as_ref().is_some_and(std::fs::Metadata::is_dir);
        let len = meta.as_ref().map_or(0, std::fs::Metadata::len);
        items.push((is_dir, name, len));
    }
    items.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
            .then_with(|| a.1.cmp(&b.1))
    });
    let total = items.len();
    let shown = total.min(MAX_DIR_LIST_ENTRIES);
    let mut out = format!("Directory listing for {display_path} ({total} entries):\n");
    for (is_dir, name, len) in items.into_iter().take(MAX_DIR_LIST_ENTRIES) {
        if is_dir {
            let _ = writeln!(out, "{name}/");
        } else {
            let _ = writeln!(out, "{name}  ({})", format_dir_file_size(len));
        }
    }
    if total > shown {
        let _ = write!(out, "\n[Showing {shown}/{total} entries; use glob to filter.]");
    }
    let trimmed = out.trim_end().to_owned();
    let mut exec = ToolExecution::text(trimmed.clone());
    exec.display = Some(Box::new(ToolDisplay {
        output: trimmed,
        background_task_id: None,
    }));
    exec
}

fn try_large_file_preview(
    path: &str,
    file_bytes: u64,
    reader: &mut impl BufRead,
    signal: &CancellationToken,
) -> Option<(ToolExecution, Option<(usize, usize)>)> {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("");
    let is_md = matches!(ext.to_ascii_lowercase().as_str(), "md" | "mdx" | "markdown");
    let is_c_like = matches!(
        ext.to_ascii_lowercase().as_str(),
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "java" | "cs"
    );
    let (mut head_lines, mut head_bytes, mut head_capped) = (Vec::new(), 0usize, false);
    let (mut decl_entries, mut decl_bytes, mut total_decls, mut decl_capped) =
        (Vec::new(), 0usize, 0usize, false);
    let (mut in_fence, mut line_number, mut scanned_bytes, mut exact_lines) = (false, 0usize, 0usize, true);
    loop {
        if signal.is_cancelled() {
            return Some((error_result(ABORTED_MESSAGE), None));
        }
        let mut line_reader = std::io::Read::take(&mut *reader, (DEFAULT_MAX_BYTES + 4) as u64);
        let (line, hit_newline) = match read_line_bytes(&mut line_reader) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => return Some((error_result(format!("Could not read file: {path}. {error}")), None)),
        };
        if !hit_newline {
            match reader.skip_until(b'\n') {
                Ok(skipped) => scanned_bytes = scanned_bytes.saturating_add(skipped),
                Err(error) => {
                    return Some((error_result(format!("Could not read file: {path}. {error}")), None));
                }
            }
        }
        let slice = if line_number == 0 {
            app_core::strip_utf8_bom_bytes(&line)
        } else {
            &line
        };
        line_number += 1;
        scanned_bytes = scanned_bytes.saturating_add(line.len() + 1);
        let text = String::from_utf8_lossy(slice);
        if !head_capped && head_lines.len() < AUTO_PREVIEW_HEAD_LINES {
            let prefix_len = line_number.ilog10() as usize + 3;
            let next_bytes = head_bytes + prefix_len + text.len() + usize::from(!head_lines.is_empty());
            if next_bytes > AUTO_PREVIEW_MAX_BYTES {
                if head_lines.is_empty() {
                    let prefix =
                        &text[..text.floor_char_boundary(AUTO_PREVIEW_MAX_BYTES.saturating_sub(prefix_len))];
                    head_lines.push(format!("{prefix}…[truncated]"));
                }
                head_capped = true;
            } else {
                head_lines.push(text.as_ref().to_owned());
                head_bytes = next_bytes;
            }
        }
        if is_outline_decl(&text, is_md, is_c_like, &mut in_fence) {
            total_decls += 1;
            if !decl_capped {
                let trimmed = text.trim();
                let indent = if text.starts_with([' ', '\t']) { "  " } else { "" };
                let snippet = match trimmed.char_indices().nth(AUTO_OUTLINE_LINE_MAX_CHARS) {
                    Some((idx, _)) => &trimmed[..idx],
                    None => trimmed,
                };
                let entry = format!("{indent}L{line_number}: {snippet}");
                if decl_bytes + entry.len() < AUTO_OUTLINE_MAP_MAX_BYTES.saturating_sub(64) {
                    decl_bytes += entry.len() + 1;
                    decl_entries.push(entry);
                } else {
                    decl_capped = true;
                }
            }
        }
        if scanned_bytes >= AUTO_OUTLINE_SCAN_MAX_BYTES {
            match count_remaining_lines(reader, signal) {
                Ok((remaining, exact)) => {
                    line_number = line_number.saturating_add(remaining);
                    exact_lines = exact;
                    break;
                }
                Err(_) if signal.is_cancelled() => return Some((error_result(ABORTED_MESSAGE), None)),
                Err(error) => {
                    return Some((error_result(format!("Could not read file: {path}. {error}")), None));
                }
            }
        }
    }
    if line_number <= AUTO_OUTLINE_MIN_LINES {
        return None;
    }
    let is_outline = total_decls >= AUTO_OUTLINE_MIN_DECLS;
    let head_shown = head_lines.len().min(if is_outline {
        AUTO_OUTLINE_HEAD_LINES
    } else {
        AUTO_PREVIEW_HEAD_LINES
    });
    let shown = &head_lines[..head_shown];
    let display_head = shown.join("\n");
    let mut numbered_head = String::with_capacity(display_head.len() + head_shown * 6);
    for (idx, line) in shown.iter().enumerate() {
        if idx > 0 {
            numbered_head.push('\n');
        }
        let _ = write!(numbered_head, "{}| {line}", idx + 1);
    }
    let size_str = format_dir_file_size(file_bytes);
    let total_str = if exact_lines {
        line_number.to_string()
    } else {
        format!(">{line_number}")
    };
    let footer = if is_outline {
        let mut map =
            format!("[Structure outline ({total_decls} declarations, {total_str} lines, {size_str}):]\n");
        map.push_str(&decl_entries.join("\n"));
        if decl_entries.len() < total_decls {
            let _ = write!(map, "\n... ({} more declarations omitted)", total_decls - decl_entries.len());
        }
        let _ = write!(
            map,
            "\n\n[Showing lines 1-{head_shown} of {total_str} ({size_str}). Use read(path, offset, limit) to inspect specific ranges, or offset=1 for raw start.]"
        );
        map
    } else {
        format!(
            "[Large file ({total_str} lines, {size_str}): showing lines 1-{head_shown}. Use read(path, offset, limit) to slice or bash to query/filter.]"
        )
    };
    let mut execution =
        ToolExecution::text(format!("{numbered_head}\n\n{footer}")).with_read_source(protocol::ReadSource {
            start_line: 1,
            line_count: head_shown as u64,
        });
    execution.display = Some(Box::new(ToolDisplay {
        output: format!("{display_head}\n\n{footer}"),
        background_task_id: None,
    }));
    Some((execution, (head_shown > 0).then_some((1, head_shown))))
}

fn starts_with_ident(s: &str) -> bool {
    s.bytes().next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
}

fn is_outline_decl(line: &str, is_md: bool, is_c_like: bool, in_fence: &mut bool) -> bool {
    let trimmed = line.trim();
    if is_md {
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            *in_fence = !*in_fence;
            return false;
        }
        return !*in_fence
            && !line.starts_with([' ', '\t'])
            && trimmed
                .strip_prefix("### ")
                .or_else(|| trimmed.strip_prefix("## "))
                .or_else(|| trimmed.strip_prefix("# "))
                .is_some_and(|h| !h.trim().is_empty());
    }
    if trimmed.is_empty() || ["//", "/*", "*", "#", "--", "<!--", ";"].iter().any(|p| trimmed.starts_with(p))
    {
        return false;
    }
    let indent: usize = line
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .map(|b| if b == b'\t' { 4 } else { 1 })
        .sum();
    if indent > 8 {
        return false;
    }
    if let Some(rest) = trimmed.strip_prefix("async def ").or_else(|| trimmed.strip_prefix("def ")) {
        return starts_with_ident(rest) && trimmed.contains('(');
    }
    if indent == 0
        && let Some(rest) = trimmed.strip_prefix("func ")
    {
        return (starts_with_ident(rest) || rest.starts_with('(')) && trimmed.contains('(');
    }
    let (mut s, mut exported) = (trimmed, false);
    if let Some(rest) = s.strip_prefix("export ") {
        exported = true;
        s = rest.trim_start();
        for kw in ["default ", "declare "] {
            if let Some(r) = s.strip_prefix(kw) {
                s = r.trim_start();
            }
        }
    }
    if let Some(rest) = s.strip_prefix("pub") {
        if let Some(a) = rest.strip_prefix('(').and_then(|r| r.split_once(')')).map(|(_, a)| a)
            && a.starts_with(' ')
        {
            s = a.trim_start();
        } else if let Some(a) = rest.strip_prefix(' ') {
            s = a.trim_start();
        }
    }
    const MODS: &[&str] = &[
        "public ",
        "private ",
        "protected ",
        "internal ",
        "static ",
        "final ",
        "abstract ",
        "sealed ",
        "virtual ",
        "override ",
        "readonly ",
        "synchronized ",
        "partial ",
        "default ",
        "const ",
        "async ",
        "unsafe ",
        "inline ",
        "constexpr ",
    ];
    while let Some(rest) = MODS
        .iter()
        .find_map(|kw| (!exported || *kw != "const ").then(|| s.strip_prefix(kw)).flatten())
    {
        s = rest.trim_start();
    }
    if let Some(rest) = s.strip_prefix("fn ").or_else(|| s.strip_prefix("function ")) {
        return (starts_with_ident(rest) || rest.starts_with('(')) && trimmed.contains('(');
    }
    if s.starts_with("impl<") || s.strip_prefix("impl ").is_some_and(starts_with_ident) {
        return true;
    }
    if [
        "class ",
        "struct ",
        "enum ",
        "trait ",
        "interface ",
        "mod ",
        "namespace ",
        "record ",
    ]
    .iter()
    .any(|kw| s.strip_prefix(kw).is_some_and(starts_with_ident))
        && !trimmed.ends_with(',')
    {
        return true;
    }
    if let Some(rest) = s.strip_prefix("type ") {
        return (exported || indent == 0)
            && starts_with_ident(rest)
            && (rest.contains(['=', '<'])
                || rest.contains("struct")
                || rest.contains("interface")
                || rest.contains("func"));
    }
    if exported && let Some(rest) = s.strip_prefix("const ").or_else(|| s.strip_prefix("let ")) {
        return starts_with_ident(rest);
    }
    if is_c_like && indent <= 4 {
        if trimmed.starts_with("template<") || trimmed.starts_with("template ") {
            return true;
        }
        if trimmed.contains('(')
            && (trimmed.ends_with('{') || trimmed.ends_with(')'))
            && starts_with_ident(trimmed)
        {
            let word = trimmed.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or("");
            return !matches!(
                word,
                "if" | "else"
                    | "for"
                    | "while"
                    | "switch"
                    | "catch"
                    | "return"
                    | "sizeof"
                    | "alignof"
                    | "typedef"
                    | "using"
                    | "new"
                    | "delete"
                    | "throw"
                    | "try"
                    | "do"
                    | "case"
            );
        }
    }
    false
}
