mod outline;

use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader, Seek};
use std::path::Path;

use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::file_ops::{FileReadTracker, MAX_SINGLE_SNAPSHOT_BYTES, resolve_tool_path};
use super::registry::{
    ABORTED_MESSAGE, DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, ToolDisplay, ToolExecution, default_cap_summary,
    default_max_kb, error_result,
};
pub(super) use outline::strip_decl_modifiers;
use outline::{AUTO_OUTLINE_MIN_BYTES, try_large_file_preview};
use protocol::BuiltinToolName;

const MAX_LINE_COUNT_SCAN_BYTES: usize = 64 * 1024 * 1024;
const MIN_DEDUP_READ_BYTES: usize = 512;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadArgs {
    pub(crate) path: String,
    pub(crate) offset: Option<u64>,
    pub(crate) limit: Option<u64>,
}

pub(crate) fn spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: BuiltinToolName::Read.as_str().to_string(),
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
    let (mut execution, read_span, full_text) = if args.offset.is_none()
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
    if !execution.is_error()
        && let (Some(key), Some(metadata)) = (canonical_key, metadata.as_ref())
    {
        if let Some((start_line, end_line)) = read_span {
            if execution.content().len() >= MIN_DEDUP_READ_BYTES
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
                && let Some(diff) = file_reads.try_reread_diff(&key, metadata, current_text)
            {
                file_reads.record_reread_diff_snapshot(key, metadata, full_text);
                let mut diff_exec = ToolExecution::text(format!(
                    "[Re-read diff vs previous read; pass offset=1 to read full file.]\n{diff}"
                ))
                .with_display_box(execution.take_display());
                if let Some(source) = execution.read_source() {
                    diff_exec = diff_exec.with_read_source(source);
                }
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
        display_body: String::new(),
        line_count: 0,
        selected_bytes: 0,
        selected_truncated: false,
        incomplete_line: false,
        total_lines: None,
    };
    let mut line_buf = Vec::new();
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
        let hit_newline = match read_line_bytes(&mut line_reader, &mut line_buf) {
            Ok(Some(hit_newline)) => hit_newline,
            Ok(None) => break,
            Err(error) => {
                return (error_result(format!("Could not read file: {path}. {error}")), None, None);
            }
        };
        if signal.is_cancelled() {
            return (error_result(ABORTED_MESSAGE), None, None);
        }
        let line_slice = if line_number == 0 {
            app_core::strip_utf8_bom_bytes(&line_buf)
        } else {
            &line_buf
        };
        line_number += 1;
        let text = String::from_utf8_lossy(line_slice);
        let prefix_len = line_number.ilog10() as usize + 3;
        let sep = usize::from(state.line_count > 0);
        let next_bytes = state.selected_bytes + prefix_len + text.len() + sep;
        if next_bytes > DEFAULT_MAX_BYTES {
            if state.line_count == 0 {
                let text_budget = DEFAULT_MAX_BYTES.saturating_sub(prefix_len);
                let prefix = &text[..text.floor_char_boundary(text_budget)];
                state.display_body.push_str(prefix);
                state.display_body.push_str("…[truncated]");
                state.line_count = 1;
                state.incomplete_line = true;
            }
            unfinished_line = !hit_newline;
            state.selected_truncated = true;
            break;
        }
        if sep > 0 {
            state.display_body.push('\n');
        }
        state.display_body.push_str(&text);
        state.line_count += 1;
        state.selected_bytes = next_bytes;
        if state.line_count >= user_line_limit {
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

    let end_line_display = start_line_display + state.line_count.saturating_sub(1);
    let read_span = (state.line_count > 0).then_some((start_line_display, end_line_display));
    let full_text = (!state.selected_truncated
        && !state.incomplete_line
        && start_line_display == 1
        && state.selected_bytes <= MAX_SINGLE_SNAPSHOT_BYTES)
        .then(|| state.display_body.clone());
    let source = read_source(start_line_display, &state);
    let (llm_output, display_output) = render_read_output(start_line_display, state);
    let execution = ToolExecution::text(llm_output).with_read_source(source).with_display(ToolDisplay {
        output: display_output,
        background_task_id: None,
    });
    (execution, read_span, full_text)
}

fn read_line_bytes(reader: &mut impl BufRead, bytes: &mut Vec<u8>) -> std::io::Result<Option<bool>> {
    bytes.clear();
    if reader.read_until(b'\n', bytes)? == 0 {
        return Ok(None);
    }
    let hit_newline = bytes.ends_with(b"\n");
    if hit_newline {
        bytes.pop();
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    }
    Ok(Some(hit_newline))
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
        line_count: state.line_count as u64,
    }
}

struct ReadState {
    display_body: String,
    line_count: usize,
    selected_bytes: usize,
    selected_truncated: bool,
    incomplete_line: bool,
    total_lines: Option<(usize, bool)>,
}

fn format_numbered_lines<'a>(
    lines: impl Iterator<Item = &'a str>,
    line_count: usize,
    start_line: usize,
    body_len: usize,
) -> String {
    if line_count == 0 {
        return String::new();
    }
    let mut numbered = String::with_capacity(body_len + line_count * 6);
    for (index, line) in lines.enumerate() {
        if index > 0 {
            numbered.push('\n');
        }
        let _ = write!(numbered, "{}| {line}", start_line + index);
    }
    numbered
}

fn render_read_output(start_line_display: usize, state: ReadState) -> (String, String) {
    let mut display_body = state.display_body;
    let mut numbered_body = format_numbered_lines(
        display_body.split('\n'),
        state.line_count,
        start_line_display,
        display_body.len(),
    );
    if state.selected_truncated && state.line_count > 0 {
        let end_line_display = start_line_display + (state.line_count - 1);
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
        numbered_body.push_str("\n\n");
        numbered_body.push_str(&footer);
        display_body.push_str("\n\n");
        display_body.push_str(&footer);
    }
    (numbered_body, display_body)
}

const MAX_DIR_LIST_ENTRIES: usize = 200;

fn dir_file_size(bytes: u64) -> super::output::SizeDisplay {
    super::output::SizeDisplay(bytes, " ")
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
            .then_with(|| {
                a.1.bytes()
                    .map(|byte| byte.to_ascii_lowercase())
                    .cmp(b.1.bytes().map(|byte| byte.to_ascii_lowercase()))
            })
            .then_with(|| a.1.cmp(&b.1))
    });
    let total = items.len();
    let shown = total.min(MAX_DIR_LIST_ENTRIES);
    let mut out = format!("Directory listing for {display_path} ({total} entries):\n");
    for (is_dir, name, len) in items.into_iter().take(MAX_DIR_LIST_ENTRIES) {
        if is_dir {
            let _ = writeln!(out, "{name}/");
        } else {
            let _ = writeln!(out, "{name}  ({})", dir_file_size(len));
        }
    }
    if total > shown {
        let _ = write!(out, "\n[Showing {shown}/{total} entries; use glob to filter.]");
    }
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    ToolExecution::text(out.clone()).with_display(ToolDisplay { output: out, background_task_id: None })
}
