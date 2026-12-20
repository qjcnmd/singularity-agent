use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write as _;

use protocol::{ChangedFile, ChangedFileStatus};

pub(super) const MAX_DIFF_BYTES: usize = 200 * 1024;
const MAX_DIFF_LINES: usize = 2_000;
const BINARY_DIFF_MESSAGE: &str = "二进制文件已变更，暂不支持文本差异对比。";
const EMPTY_TEXT_DIFF_MESSAGE: &str = "无文本内容差异（空文件或文件模式变更）。";
pub(super) const NO_CHANGES_MESSAGE: &str = "该文件当前无改动。";
const TRUNCATED_MARKER: &str = "[Diff truncated]\n";

pub(super) fn normalize_git_path(raw: &[u8]) -> Cow<'_, str> {
    let text = String::from_utf8_lossy(raw);
    if memchr::memchr(b'\\', raw).is_none() {
        text
    } else {
        Cow::Owned(text.replace('\\', "/"))
    }
}

pub(super) fn parse_raw_numstat(out: &[u8], files: &mut BTreeMap<String, ChangedFile>) {
    let parse_count = |bytes: &[u8]| {
        std::str::from_utf8(bytes)
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX))
    };
    let mut parts = out.split(|&b| b == 0);
    while let Some(chunk) = parts.next() {
        if chunk.is_empty() {
            continue;
        }
        if chunk.starts_with(b":") {
            let Some(status_token) = chunk.split(u8::is_ascii_whitespace).rfind(|s| !s.is_empty()) else {
                continue;
            };
            let first_char = status_token[0];
            if matches!(first_char, b'R' | b'C') {
                let _old = parts.next();
            }
            let Some(path_bytes) = parts.next() else { break };
            let rel = normalize_git_path(path_bytes);
            if rel.is_empty() {
                continue;
            }
            let status = match first_char {
                b'A' => ChangedFileStatus::Added,
                b'D' => ChangedFileStatus::Deleted,
                _ => ChangedFileStatus::Modified,
            };
            let path = rel.into_owned();
            files.insert(path.clone(), ChangedFile { path, added: 0, deleted: 0, status });
            continue;
        }
        let Some(first_tab) = memchr::memchr(b'\t', chunk) else {
            continue;
        };
        let after_first = &chunk[first_tab + 1..];
        let Some(second_tab) = memchr::memchr(b'\t', after_first) else {
            continue;
        };
        let added = &chunk[..first_tab];
        let deleted = &after_first[..second_tab];
        let path_field = &after_first[second_tab + 1..];
        let path_bytes = if path_field.is_empty() {
            let _old = parts.next();
            let Some(new_bytes) = parts.next() else { break };
            new_bytes
        } else {
            path_field
        };
        let rel = normalize_git_path(path_bytes);
        if !rel.is_empty()
            && let Some(file) = files.get_mut(rel.as_ref())
        {
            file.added = parse_count(added);
            file.deleted = parse_count(deleted);
        }
    }
}

/// Returns `None` if a NUL byte is found, otherwise counts `\n` bytes.
pub(super) fn scan_text_newlines(bytes: &[u8]) -> Option<usize> {
    if memchr::memchr(0, bytes).is_some() {
        return None;
    }
    Some(memchr::memchr_iter(b'\n', bytes).count())
}

pub(super) fn finalize_line_count(newlines: usize, total_bytes: usize, last_byte: u8) -> u32 {
    if total_bytes == 0 {
        return 0;
    }
    let total = if last_byte == b'\n' {
        newlines
    } else {
        newlines + 1
    };
    u32::try_from(total).unwrap_or(u32::MAX)
}

pub(super) fn format_untracked_bytes(bytes: &[u8], truncated_file: bool) -> String {
    let Some(&last) = bytes.last() else {
        return EMPTY_TEXT_DIFF_MESSAGE.to_owned();
    };
    let Some(newlines) = scan_text_newlines(bytes) else {
        return BINARY_DIFF_MESSAGE.to_owned();
    };
    let added = finalize_line_count(newlines, bytes.len(), last);
    let mut output = String::with_capacity(bytes.len().min(MAX_DIFF_BYTES) + 64);
    let _ = write!(output, "+{added} -0\n@@ -0,0 +1,{added} @@\n");
    let mut truncated = truncated_file;
    let mut start = 0;
    let mut nl_iter = memchr::memchr_iter(b'\n', bytes);
    let mut index = 0;
    while start < bytes.len() {
        let (end, next_start) = nl_iter.next().map_or((bytes.len(), bytes.len()), |nl| (nl, nl + 1));
        let raw_line = bytes[start..end].strip_suffix(b"\r").unwrap_or(&bytes[start..end]);
        start = next_start;
        if index >= MAX_DIFF_LINES || output.len() + raw_line.len() + 2 > MAX_DIFF_BYTES {
            truncated = true;
            break;
        }
        let line = String::from_utf8_lossy(raw_line);
        if output.len() + line.len() + 2 > MAX_DIFF_BYTES {
            truncated = true;
            break;
        }
        output.push('+');
        output.push_str(&line);
        output.push('\n');
        index += 1;
    }
    if truncated {
        output.push_str(TRUNCATED_MARKER);
    }
    output
}

pub(crate) fn format_git_diff(raw: &str, truncated_stream: bool) -> String {
    if raw.trim().is_empty() && !truncated_stream {
        return NO_CHANGES_MESSAGE.to_owned();
    }
    let body = if truncated_stream && !raw.ends_with('\n') {
        memchr::memrchr(b'\n', raw.as_bytes()).map_or(raw, |idx| &raw[..=idx])
    } else {
        raw
    };
    let (mut in_hunks, mut saw_hunk, mut is_binary, mut buf_full, mut truncated) =
        (false, false, false, false, truncated_stream);
    let (mut added, mut deleted, mut hunk_lines) = (0u32, 0u32, 0usize);
    let mut hunk_buf = String::with_capacity(body.len().min(MAX_DIFF_BYTES));
    for line in body.lines() {
        if line.starts_with("diff --git ") {
            in_hunks = false;
            continue;
        }
        if !in_hunks {
            if line.starts_with("@@ ") {
                in_hunks = true;
                saw_hunk = true;
            } else {
                if (line.starts_with("Binary files ") && line.ends_with(" differ"))
                    || line == "GIT binary patch"
                {
                    is_binary = true;
                }
                continue;
            }
        }
        if line.starts_with('+') {
            added = added.saturating_add(1);
        } else if line.starts_with('-') {
            deleted = deleted.saturating_add(1);
        }
        if !buf_full {
            if hunk_lines >= MAX_DIFF_LINES || hunk_buf.len() + line.len() + 1 > MAX_DIFF_BYTES {
                buf_full = true;
                truncated = true;
            } else {
                hunk_buf.push_str(line);
                hunk_buf.push('\n');
                hunk_lines += 1;
            }
        }
    }
    if is_binary {
        BINARY_DIFF_MESSAGE.to_owned()
    } else if !saw_hunk {
        EMPTY_TEXT_DIFF_MESSAGE.to_owned()
    } else {
        let extra = 32 + if truncated { TRUNCATED_MARKER.len() } else { 0 };
        let mut out = String::with_capacity(hunk_buf.len() + extra);
        let _ = writeln!(out, "+{added} -{deleted}");
        out.push_str(&hunk_buf);
        if truncated {
            out.push_str(TRUNCATED_MARKER);
        }
        out
    }
}
