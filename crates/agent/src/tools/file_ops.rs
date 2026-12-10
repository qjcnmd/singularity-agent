use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::sync::Mutex;

use similar::{ChangeTag, TextDiff};

use super::registry::{COMMAND_MAX_BYTES, COMMAND_MAX_LINES, ToolDisplay, ToolExecution};

const MAX_EDIT_FILE_BYTES: u64 = 20 * 1024 * 1024;
const COMPACT_FUZZY_DIFF_LINES: usize = 12;
const COMPACT_FUZZY_DIFF_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: Option<std::time::SystemTime>,
    len: u64,
}

impl FileStamp {
    fn from_metadata(metadata: &std::fs::Metadata) -> Self {
        Self {
            modified: metadata.modified().ok(),
            len: metadata.len(),
        }
    }
}

#[derive(Debug, Clone)]
struct TrackedFile {
    stamp: FileStamp,
    spans: Vec<(usize, usize)>,
}

#[derive(Debug, Default)]
pub struct FileReadTracker {
    files: Mutex<HashMap<String, TrackedFile>>,
}

impl FileReadTracker {
    pub(crate) fn record_metadata(&self, key: String, metadata: &std::fs::Metadata) {
        self.files.lock().expect("file read tracker lock poisoned").insert(
            key,
            TrackedFile {
                stamp: FileStamp::from_metadata(metadata),
                spans: Vec::new(),
            },
        );
    }

    pub(crate) fn record_read_span(
        &self,
        key: String,
        metadata: &std::fs::Metadata,
        start_line: usize,
        end_line: usize,
    ) {
        let stamp = FileStamp::from_metadata(metadata);
        let mut files = self.files.lock().expect("file read tracker lock poisoned");
        let entry = files.entry(key).or_insert_with(|| TrackedFile { stamp, spans: Vec::new() });
        if entry.stamp != stamp {
            entry.stamp = stamp;
            entry.spans.clear();
        }
        if !entry.spans.iter().any(|&(s, e)| s <= start_line && end_line <= e) {
            entry.spans.push((start_line, end_line));
        }
    }

    pub(crate) fn is_span_in_context(
        &self,
        key: &str,
        metadata: &std::fs::Metadata,
        start_line: usize,
        end_line: usize,
    ) -> bool {
        let stamp = FileStamp::from_metadata(metadata);
        self.files
            .lock()
            .expect("file read tracker lock poisoned")
            .get(key)
            .is_some_and(|tracked| {
                tracked.stamp == stamp && tracked.spans.iter().any(|&(s, e)| s <= start_line && end_line <= e)
            })
    }

    pub(crate) fn verify_unchanged(
        &self,
        key: &str,
        metadata: &std::fs::Metadata,
        display_path: &str,
        verb: &str,
    ) -> Result<(), String> {
        let recorded = self
            .files
            .lock()
            .expect("file read tracker lock poisoned")
            .get(key)
            .map(|entry| entry.stamp);
        match recorded {
            None => Err(format!("Cannot {verb} {display_path}: read the file first.")),
            Some(previous) if previous != FileStamp::from_metadata(metadata) => Err(format!(
                "Cannot {verb} {display_path}: file changed on disk since last read; read it again."
            )),
            Some(_) => Ok(()),
        }
    }

    pub fn clear(&self) {
        self.files.lock().expect("file read tracker lock poisoned").clear();
    }
}

pub(super) fn read_opened_text_file(file: File, display_path: &str) -> Result<String, String> {
    let metadata = file.metadata().map_err(|error| format!("Could not inspect {display_path}: {error}"))?;
    if !metadata.is_file() {
        return Err(format!("{display_path} is not a regular file"));
    }
    if metadata.len() > MAX_EDIT_FILE_BYTES {
        return Err(format!("{display_path} exceeds the 20 MB text file limit"));
    }
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let head = reader.fill_buf().map_err(|error| format!("Could not read {display_path}: {error}"))?;
    if head.contains(&0) {
        return Err(format!("{display_path} is a binary file, not UTF-8 text"));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).expect("file size is at most 20 MiB"));
    reader
        .take(MAX_EDIT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read {display_path}: {error}"))?;
    if bytes.len() as u64 > MAX_EDIT_FILE_BYTES {
        return Err(format!("{display_path} exceeds the 20 MB text file limit"));
    }
    if bytes.contains(&0) {
        return Err(format!("{display_path} is a binary file, not UTF-8 text"));
    }
    String::from_utf8(bytes).map_err(|error| format!("Could not read {display_path} as UTF-8 text: {error}"))
}

struct DiffReport {
    added: usize,
    deleted: usize,
    changed_range: Option<(usize, usize)>,
    patch: String,
    display_output: String,
}

fn normalize_line_endings(text: &str) -> std::borrow::Cow<'_, str> {
    let stripped = app_core::strip_utf8_bom(text);
    if stripped.contains("\r\n") {
        std::borrow::Cow::Owned(stripped.replace("\r\n", "\n"))
    } else {
        std::borrow::Cow::Borrowed(stripped)
    }
}

fn compute_diff(before: &str, after: &str) -> DiffReport {
    let before = normalize_line_endings(before);
    let after = normalize_line_endings(after);
    let diff = TextDiff::from_lines(&*before, &*after);
    let (mut added, mut deleted) = (0usize, 0usize);
    let mut first_line: Option<usize> = None;
    let mut last_line: Option<usize> = None;
    let mut new_line = 0usize;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => {
                added += 1;
                new_line += 1;
                first_line.get_or_insert(new_line);
                last_line = Some(new_line);
            }
            ChangeTag::Delete => {
                deleted += 1;
                let anchor = new_line + 1;
                first_line.get_or_insert(anchor);
                last_line = Some(last_line.map_or(anchor, |prev| prev.max(anchor)));
            }
            ChangeTag::Equal => {
                new_line += 1;
            }
        }
    }
    let max_line = new_line.max(1);
    let changed_range = first_line.zip(last_line).map(|(start, end)| {
        let s = start.clamp(1, max_line);
        let e = end.clamp(s, max_line);
        (s, e)
    });
    let patch = diff.unified_diff().context_radius(2).to_string();
    let summary = format!("+{added} -{deleted}\n");
    let mut display_output = summary;
    for (index, line) in patch.lines().enumerate() {
        if index >= COMMAND_MAX_LINES || display_output.len() + line.len() + 1 > COMMAND_MAX_BYTES {
            display_output.push_str("[Diff truncated]\n");
            break;
        }
        display_output.push_str(line);
        display_output.push('\n');
    }
    DiffReport {
        added,
        deleted,
        changed_range,
        patch,
        display_output,
    }
}

pub(super) fn format_diff_result(
    verb: &str,
    path: &str,
    before: &str,
    after: &str,
    used_fuzzy: bool,
) -> ToolExecution {
    let report = compute_diff(before, after);
    let range_suffix = match report.changed_range {
        Some((start, end)) if start == end => format!(", L{start}"),
        Some((start, end)) => format!(", L{start}-L{end}"),
        None => String::new(),
    };
    let mut message = format!("{verb} {path} (+{} -{} lines{range_suffix}).", report.added, report.deleted);
    if used_fuzzy && !report.patch.is_empty() {
        let mut preview = String::new();
        let mut truncated_bytes = false;
        let mut remaining_lines = 0usize;
        for (idx, line) in report.patch.lines().enumerate() {
            if idx >= COMPACT_FUZZY_DIFF_LINES || truncated_bytes {
                remaining_lines += 1;
                continue;
            }
            let sep = usize::from(!preview.is_empty());
            if preview.len() + sep + line.len() > COMPACT_FUZZY_DIFF_BYTES {
                let budget = COMPACT_FUZZY_DIFF_BYTES.saturating_sub(preview.len() + sep + '…'.len_utf8());
                let cut = line.floor_char_boundary(budget);
                if cut > 0 {
                    if sep > 0 {
                        preview.push('\n');
                    }
                    preview.push_str(&line[..cut]);
                    preview.push('…');
                } else {
                    remaining_lines += 1;
                }
                truncated_bytes = true;
                continue;
            }
            if sep > 0 {
                preview.push('\n');
            }
            preview.push_str(line);
        }
        message.push_str("\n[Fuzzy match applied]\n");
        message.push_str(&preview);
        if remaining_lines > 0 {
            let _ = write!(message, "\n... ({remaining_lines} more diff lines)");
        } else if truncated_bytes {
            message.push_str("\n... (diff preview truncated)");
        }
    }
    let mut execution = ToolExecution::text(message);
    execution.display = Some(Box::new(ToolDisplay {
        output: report.display_output,
        background_task_id: None,
    }));
    execution
}

pub(super) fn format_write_result(existed: bool, path: &str, before: &str, after: &str) -> ToolExecution {
    let report = compute_diff(before, after);
    let message = if existed {
        format!("Wrote {path} (+{} -{} lines).", report.added, report.deleted)
    } else {
        format!("Created {path} ({} lines, {} bytes).", report.added, after.len())
    };
    let mut execution = ToolExecution::text(message);
    execution.file_created = Some(!existed);
    execution.display = Some(Box::new(ToolDisplay {
        output: report.display_output,
        background_task_id: None,
    }));
    execution
}
