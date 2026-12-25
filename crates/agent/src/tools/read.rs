use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::file_ops::{FileReadTracker, resolve_tool_path};
use super::registry::{
    ABORTED_MESSAGE, DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES, OutputBudget, ToolDisplay, ToolExecution,
    default_cap_summary, default_max_kb, error_result,
};
use protocol::BuiltinToolName;

const MAX_LINE_COUNT_SCAN_BYTES: usize = 64 * 1024 * 1024;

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
            "Read a text file (`N| ` line prefixes are reference only), image, or directory (capped at {}; paginate via offset/limit).",
            default_cap_summary(),
        ),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "offset": { "type": "integer", "description": "1-indexed start line" },
                "limit": { "type": "integer", "description": format!("Max lines (default {DEFAULT_MAX_LINES})") }
            },
            "required": ["path"]
        }),
    }
}

pub(crate) fn execute(
    args: &ReadArgs,
    cwd: &Path,
    file_reads: &FileReadTracker,
    output_budget: OutputBudget,
    signal: &CancellationToken,
) -> ToolExecution {
    if signal.is_cancelled() {
        return error_result(ABORTED_MESSAGE);
    }
    let full_path = resolve_tool_path(cwd, &args.path);
    if full_path.is_dir() {
        return read_directory_listing(&full_path, &args.path, output_budget);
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
        Ok(bytes) if memchr::memchr(0, bytes).is_some() => {
            return error_result(format!("{} is a binary file, not text.", args.path));
        }
        Ok(_) => {}
        Err(error) => return error_result(format!("Could not read file: {}. {error}", args.path)),
    }
    // A capped scan reports a page-dependent lower bound. Only reuse totals
    // when every page can reach EOF within the scan budget.
    let cache_metadata = metadata.as_ref().filter(|meta| {
        meta.is_file() && meta.len() < MAX_LINE_COUNT_SCAN_BYTES as u64 && meta.modified().is_ok()
    });
    let cached_total = canonical_key
        .as_deref()
        .zip(cache_metadata)
        .and_then(|(key, meta)| file_reads.cached_line_count(key, meta));
    let (execution, discovered_total) =
        execute_reader(&args.path, args.offset, args.limit, output_budget, &mut reader, cached_total, signal);
    if !execution.is_error()
        && let (Some(key), Some(metadata)) = (canonical_key, metadata.as_ref())
    {
        if cache_metadata.is_some()
            && let Some((total, true)) = discovered_total
        {
            file_reads.record_line_count(key, metadata, total);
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
                && (memchr::memchr(0, bytes).is_some()
                    || std::str::from_utf8(bytes).is_err_and(|err| err.error_len().is_some()))
        }
        _ => false,
    }
}

fn execute_reader(
    path: &str,
    offset: Option<u64>,
    limit: Option<u64>,
    output_budget: OutputBudget,
    reader: &mut impl BufRead,
    cached_total_lines: Option<usize>,
    signal: &CancellationToken,
) -> (ToolExecution, Option<(usize, bool)>) {
    if offset == Some(0) {
        return (error_result("offset must be at least 1"), None);
    }
    if limit == Some(0) {
        return (error_result("limit must be at least 1"), None);
    }
    let start_line =
        offset.map_or(0, |offset| usize::try_from(offset).unwrap_or(usize::MAX).saturating_sub(1));
    let start_line_display = start_line + 1;
    let (byte_limit, user_line_limit, sandbox_mode) = match output_budget {
        OutputBudget::Model => (
            DEFAULT_MAX_BYTES,
            limit.map_or(DEFAULT_MAX_LINES, |limit| {
                usize::try_from(limit).unwrap_or(DEFAULT_MAX_LINES).min(DEFAULT_MAX_LINES)
            }),
            false,
        ),
        OutputBudget::Sandbox { max_bytes } => (
            max_bytes,
            limit.map_or(usize::MAX, |limit| usize::try_from(limit).unwrap_or(usize::MAX)),
            true,
        ),
    };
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
    if start_line > 0 {
        match skip_lines_bulk(reader, start_line, signal) {
            Ok(skipped) => line_number = skipped,
            Err(error) => {
                if signal.is_cancelled() {
                    return (error_result(ABORTED_MESSAGE), None);
                }
                return (error_result(format!("Could not read file: {path}. {error}")), None);
            }
        }
    }
    loop {
        if signal.is_cancelled() {
            return (error_result(ABORTED_MESSAGE), None);
        }
        let mut line_reader = std::io::Read::take(&mut *reader, (byte_limit.saturating_add(4)) as u64);
        let hit_newline = match read_line_bytes(&mut line_reader, &mut line_buf) {
            Ok(Some(hit_newline)) => hit_newline,
            Ok(None) => break,
            Err(error) => {
                return (error_result(format!("Could not read file: {path}. {error}")), None);
            }
        };
        if signal.is_cancelled() {
            return (error_result(ABORTED_MESSAGE), None);
        }
        let line_slice = if line_number == 0 {
            app_core::strip_utf8_bom_bytes(&line_buf)
        } else {
            &line_buf
        };
        line_number += 1;
        let text = String::from_utf8_lossy(line_slice);
        let prefix_len = if sandbox_mode {
            0
        } else {
            line_number.ilog10() as usize + 3
        };
        let sep = usize::from(state.line_count > 0);
        let next_bytes = state.selected_bytes + prefix_len + text.len() + sep;
        if next_bytes > byte_limit {
            if sandbox_mode {
                return (
                    error_result(format!(
                        "Could not read file: {path}. Exceeds sandbox read limit ({}); use offset/limit, grep, or bash.",
                        super::output::SizeDisplay(byte_limit as u64, "")
                    )),
                    None,
                );
            }
            if state.line_count == 0 {
                let text_budget = byte_limit.saturating_sub(prefix_len);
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
                    return (error_result(format!("Could not read file: {path}. {error}")), None);
                }
            };
            break;
        }
    }

    if line_number == 0 && start_line_display == 1 {
        return (
            ToolExecution::text(String::new()).with_read_source(read_source(start_line_display, &state)),
            Some((0, true)),
        );
    }

    if start_line >= line_number {
        return (
            error_result(format!(
                "Offset {start_line_display} is beyond end of file ({line_number} lines total)"
            )),
            Some((line_number, true)),
        );
    }

    if sandbox_mode {
        let source = read_source(start_line_display, &state);
        return (ToolExecution::text(state.display_body).with_read_source(source), None);
    }

    let mut discovered_total = None;
    if state.selected_truncated {
        if let Some(cached) = cached_total_lines
            && cached >= line_number
        {
            state.total_lines = Some((cached, true));
        } else {
            if unfinished_line && let Err(error) = reader.skip_until(b'\n') {
                return (error_result(format!("Could not read file: {path}. {error}")), None);
            }
            match count_remaining_lines(reader, signal) {
                Ok((remaining_after, exact)) => {
                    let total = (line_number.saturating_add(remaining_after), exact);
                    state.total_lines = Some(total);
                    discovered_total = Some(total);
                }
                Err(error) => {
                    if signal.is_cancelled() {
                        return (error_result(ABORTED_MESSAGE), None);
                    }
                    return (error_result(format!("Could not read file: {path}. {error}")), None);
                }
            }
        }
    } else {
        discovered_total = Some((line_number, true));
    }

    let source = read_source(start_line_display, &state);
    let (llm_output, display_output) = render_read_output(start_line_display, state);
    (
        ToolExecution::text(llm_output).with_read_source(source).with_display(ToolDisplay {
            output: display_output,
            background_task_id: None,
        }),
        discovered_total,
    )
}

fn skip_lines_bulk(
    reader: &mut impl BufRead,
    target_lines: usize,
    signal: &CancellationToken,
) -> std::io::Result<usize> {
    let mut skipped = 0usize;
    let mut saw_trailing_bytes = false;
    while skipped < target_lines {
        if signal.is_cancelled() {
            return Err(std::io::Error::other(ABORTED_MESSAGE));
        }
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            if saw_trailing_bytes {
                skipped += 1;
            }
            break;
        }
        let remaining = target_lines - skipped;
        saw_trailing_bytes = !buf.ends_with(b"\n");
        let newlines = memchr::memchr_iter(b'\n', buf);
        // Count whole distant blocks in bulk. Nearby offsets can stop at the first few matches.
        let block_lines = (remaining > DEFAULT_MAX_LINES).then(|| newlines.clone().count());
        if let Some(count) = block_lines.filter(|&count| count < remaining) {
            skipped += count;
        } else {
            for pos in newlines {
                skipped += 1;
                if skipped == target_lines {
                    reader.consume(pos + 1);
                    return Ok(skipped);
                }
            }
        }
        let consumed = buf.len();
        reader.consume(consumed);
    }
    Ok(skipped)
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
        lines = lines.saturating_add(memchr::memchr_iter(b'\n', buf).count());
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
            let scope = match state.total_lines {
                Some((total, true)) => {
                    format!(" of {total} ({} remaining)", total.saturating_sub(end_line_display))
                }
                Some((total, false)) => format!(" of >{total} lines"),
                None => String::new(),
            };
            format!(
                "[Showing lines {start_line_display}-{end_line_display}{scope}. Pass offset={next_offset} (and optional limit), or use grep to jump to symbols.]"
            )
        };
        let _ = write!(numbered_body, "\n\n{footer}");
        let _ = write!(display_body, "\n\n{footer}");
    }
    (numbered_body, display_body)
}

const MAX_DIR_LIST_ENTRIES: usize = 200;

fn dir_file_size(bytes: u64) -> super::output::SizeDisplay {
    super::output::SizeDisplay(bytes, " ")
}

fn read_directory_listing(dir: &Path, display_path: &str, output_budget: OutputBudget) -> ToolExecution {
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
    let max_entries = match output_budget {
        OutputBudget::Model => MAX_DIR_LIST_ENTRIES,
        OutputBudget::Sandbox { .. } => usize::MAX,
    };
    let shown = total.min(max_entries);
    let mut out = format!("Directory listing for {display_path} ({total} entries):\n");
    for (is_dir, name, len) in items.into_iter().take(max_entries) {
        let line = if is_dir {
            format!("{name}/\n")
        } else {
            format!("{name}  ({})\n", dir_file_size(len))
        };
        if let OutputBudget::Sandbox { max_bytes } = output_budget
            && out.len().saturating_add(line.len()) > max_bytes
        {
            return error_result(format!(
                "Could not read directory: {display_path}. Listing exceeds sandbox limit ({}); use glob to filter.",
                super::output::SizeDisplay(max_bytes as u64, "")
            ));
        }
        out.push_str(&line);
    }
    if total > shown {
        let _ = write!(out, "\n[Showing {shown}/{total} entries; use glob to filter.]");
    }
    let trimmed_len = out.trim_end().len();
    out.truncate(trimmed_len);
    ToolExecution::text(out.clone()).with_display(ToolDisplay { output: out, background_task_id: None })
}
