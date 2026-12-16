use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use model::Message;
use protocol::BuiltinToolName;
use similar::{ChangeTag, TextDiff};

use super::registry::{COMMAND_MAX_BYTES, COMMAND_MAX_LINES, ToolDisplay, ToolExecution};
use crate::session::{SessionData, SessionEntry};

const MAX_EDIT_FILE_BYTES: u64 = 20 * 1024 * 1024;
const COMPACT_FUZZY_DIFF_LINES: usize = 12;
const COMPACT_FUZZY_DIFF_BYTES: usize = 4 * 1024;
const MAX_SNAPSHOT_FILES: usize = 24;
const MAX_SNAPSHOT_TOTAL_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_SINGLE_SNAPSHOT_BYTES: usize = 256 * 1024;
const REREAD_DIFF_MAX_BYTES: usize = 8 * 1024;
const REREAD_DIFF_MIN_FILE_LINES: usize = 20;
const REREAD_DIFF_MAX_RATIO_PCT: usize = 30;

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
    read_stamp: Option<FileStamp>,
    spans: Vec<(usize, usize)>,
    last_read_text: Option<String>,
    snapshot_seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileTrackStatus {
    Untracked,
    Unchanged,
    ChangedOnDisk,
}

#[derive(Debug, Default)]
struct TrackerState {
    files: BTreeMap<String, TrackedFile>,
    next_seq: u64,
}

impl TrackerState {
    fn evict_snapshots(&mut self) {
        let mut snaps: Vec<(String, u64, usize)> = self
            .files
            .iter()
            .filter_map(|(k, v)| v.last_read_text.as_ref().map(|t| (k.clone(), v.snapshot_seq, t.len())))
            .collect();
        let mut total_bytes: usize = snaps.iter().map(|(_, _, len)| *len).sum();
        if snaps.len() <= MAX_SNAPSHOT_FILES && total_bytes <= MAX_SNAPSHOT_TOTAL_BYTES {
            return;
        }
        snaps.sort_by_key(|(_, seq, _)| *seq);
        let mut remaining_count = snaps.len();
        for (key, _, len) in snaps {
            if remaining_count <= MAX_SNAPSHOT_FILES && total_bytes <= MAX_SNAPSHOT_TOTAL_BYTES {
                break;
            }
            if let Some(entry) = self.files.get_mut(&key) {
                entry.last_read_text = None;
            }
            remaining_count = remaining_count.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(len);
        }
    }
}

#[derive(Debug, Default)]
pub struct FileReadTracker {
    state: Mutex<TrackerState>,
}

impl FileReadTracker {
    pub(crate) fn record_metadata(&self, key: String, metadata: &std::fs::Metadata) {
        let stamp = FileStamp::from_metadata(metadata);
        let mut state = self.state.lock().expect("file read tracker lock poisoned");
        let entry = state.files.entry(key).or_insert_with(|| TrackedFile {
            stamp,
            read_stamp: None,
            spans: Vec::new(),
            last_read_text: None,
            snapshot_seq: 0,
        });
        entry.stamp = stamp;
    }

    /// Update the disk stamp after an edit/write and invalidate verbatim read spans
    /// (preventing false "Already in context" on same-tick NTFS edits) while keeping
    /// `last_read_text` intact for compact diff-on-reread.
    pub(crate) fn record_edit(&self, key: String, metadata: &std::fs::Metadata) {
        let stamp = FileStamp::from_metadata(metadata);
        let mut state = self.state.lock().expect("file read tracker lock poisoned");
        let entry = state.files.entry(key).or_insert_with(|| TrackedFile {
            stamp,
            read_stamp: None,
            spans: Vec::new(),
            last_read_text: None,
            snapshot_seq: 0,
        });
        entry.stamp = stamp;
        entry.read_stamp = None;
        entry.spans.clear();
    }

    pub(crate) fn record_read_span_and_snapshot(
        &self,
        key: String,
        metadata: &std::fs::Metadata,
        start_line: usize,
        end_line: usize,
        full_text: Option<String>,
    ) {
        let stamp = FileStamp::from_metadata(metadata);
        let mut state = self.state.lock().expect("file read tracker lock poisoned");
        state.next_seq = state.next_seq.saturating_add(1);
        let seq = state.next_seq;
        let entry = state.files.entry(key).or_insert_with(|| TrackedFile {
            stamp,
            read_stamp: Some(stamp),
            spans: Vec::new(),
            last_read_text: None,
            snapshot_seq: 0,
        });
        entry.stamp = stamp;
        if entry.read_stamp != Some(stamp) {
            entry.read_stamp = Some(stamp);
            entry.spans.clear();
        }
        if !entry.spans.iter().any(|&(s, e)| s <= start_line && end_line <= e) {
            entry.spans.push((start_line, end_line));
        }
        if let Some(text) = full_text
            && text.len() <= MAX_SINGLE_SNAPSHOT_BYTES
        {
            entry.last_read_text = Some(text);
            entry.snapshot_seq = seq;
            state.evict_snapshots();
        }
    }

    /// Record updated snapshot after serving a compact re-read diff, clearing verbatim
    /// `spans` so an explicit `read(path, offset=1)` escape-hatch call always returns full text.
    pub(crate) fn record_reread_diff_snapshot(
        &self,
        key: String,
        metadata: &std::fs::Metadata,
        full_text: Option<String>,
    ) {
        let stamp = FileStamp::from_metadata(metadata);
        let mut state = self.state.lock().expect("file read tracker lock poisoned");
        state.next_seq = state.next_seq.saturating_add(1);
        let seq = state.next_seq;
        let entry = state.files.entry(key).or_insert_with(|| TrackedFile {
            stamp,
            read_stamp: Some(stamp),
            spans: Vec::new(),
            last_read_text: None,
            snapshot_seq: 0,
        });
        entry.stamp = stamp;
        entry.read_stamp = Some(stamp);
        entry.spans.clear();
        if let Some(text) = full_text
            && text.len() <= MAX_SINGLE_SNAPSHOT_BYTES
        {
            entry.last_read_text = Some(text);
            entry.snapshot_seq = seq;
            state.evict_snapshots();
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
        self.state
            .lock()
            .expect("file read tracker lock poisoned")
            .files
            .get(key)
            .is_some_and(|tracked| {
                tracked.read_stamp == Some(stamp)
                    && tracked.spans.iter().any(|&(s, e)| s <= start_line && end_line <= e)
            })
    }

    /// Returns a compact numbered diff when a previously full-read file has changed on disk
    /// and the diff is `< 30%` of current lines (and `< 8 KB`, `>= 1` hunk).
    pub(crate) fn try_reread_diff(
        &self,
        key: &str,
        metadata: &std::fs::Metadata,
        current_text: &str,
    ) -> Option<String> {
        let stamp = FileStamp::from_metadata(metadata);
        let previous = {
            let state = self.state.lock().expect("file read tracker lock poisoned");
            let tracked = state.files.get(key)?;
            if tracked.read_stamp == Some(stamp) {
                return None;
            }
            tracked.last_read_text.clone()?
        };
        format_compact_reread_diff(&previous, current_text)
    }

    pub(crate) fn has_stale_snapshot(&self, key: &str, metadata: &std::fs::Metadata) -> bool {
        let stamp = FileStamp::from_metadata(metadata);
        self.state
            .lock()
            .expect("file read tracker lock poisoned")
            .files
            .get(key)
            .is_some_and(|tracked| tracked.last_read_text.is_some() && tracked.read_stamp != Some(stamp))
    }

    pub(crate) fn check_status(&self, key: &str, metadata: &std::fs::Metadata) -> FileTrackStatus {
        let recorded = self
            .state
            .lock()
            .expect("file read tracker lock poisoned")
            .files
            .get(key)
            .map(|entry| entry.stamp);
        match recorded {
            None => FileTrackStatus::Untracked,
            Some(previous) if previous != FileStamp::from_metadata(metadata) => {
                FileTrackStatus::ChangedOnDisk
            }
            Some(_) => FileTrackStatus::Unchanged,
        }
    }

    /// Clear cached read spans & snapshots (dedup/diff cache) while preserving disk stamps so
    /// unchanged files do not trigger false "read first" errors after pruning/compaction.
    pub fn clear(&self) {
        for tracked in self.state.lock().expect("file read tracker lock poisoned").files.values_mut() {
            tracked.spans.clear();
            tracked.read_stamp = None;
            tracked.last_read_text = None;
        }
    }

    /// Build a tracker pre-hydrated with disk stamps from active-branch `read`/`write`/`edit`
    /// tool calls whose files on disk have not been modified since the recorded tool result.
    pub fn hydrated(data: &SessionData) -> Self {
        let tracker = Self::default();
        tracker.rehydrate_from_session(data);
        tracker
    }

    /// Reset and re-hydrate disk stamps from active-branch `read`/`write`/`edit` tool calls
    /// whose current disk `mtime` is at or before the last recorded tool result (+2s FS grace).
    pub fn rehydrate_from_session(&self, data: &SessionData) {
        const MTIME_GRACE: Duration = Duration::from_secs(2);
        let cwd = data.cwd();
        let mut call_map: HashMap<&str, &serde_json::Value> = HashMap::new();
        let mut latest_seen: BTreeMap<PathBuf, SystemTime> = BTreeMap::new();
        for entry in data.entries() {
            let SessionEntry::Message { message, timestamp, .. } = entry else {
                continue;
            };
            match message {
                Message::Assistant { .. } => {
                    for call in message.tool_calls() {
                        let tracks_file = match BuiltinToolName::from_name(&call.tool_name) {
                            Some(BuiltinToolName::Read | BuiltinToolName::Write | BuiltinToolName::Edit) => {
                                true
                            }
                            Some(
                                BuiltinToolName::Bash
                                | BuiltinToolName::Grep
                                | BuiltinToolName::Glob
                                | BuiltinToolName::Todo
                                | BuiltinToolName::AskUserQuestion
                                | BuiltinToolName::Skill
                                | BuiltinToolName::WebSearch
                                | BuiltinToolName::WebFetch
                                | BuiltinToolName::McpSchema
                                | BuiltinToolName::McpCall,
                            )
                            | None => false,
                        };
                        if tracks_file {
                            call_map.insert(call.tool_call_id.as_str(), &call.arguments);
                        }
                    }
                }
                Message::ToolResult { tool_call_id, is_error: false, .. } => {
                    let Some(&args) = call_map.get(tool_call_id.as_str()) else {
                        continue;
                    };
                    let Some(raw_path) = args
                        .get("path")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                    else {
                        continue;
                    };
                    let Some(entry_time) = app_core::iso_to_system_time(timestamp) else {
                        continue;
                    };
                    let resolved = resolve_tool_path(cwd, raw_path);
                    latest_seen
                        .entry(resolved)
                        .and_modify(|prev| {
                            if entry_time > *prev {
                                *prev = entry_time;
                            }
                        })
                        .or_insert(entry_time);
                }
                _ => {}
            }
        }
        let mut hydrated_files = BTreeMap::new();
        for (path, seen_at) in latest_seen {
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let Some(mtime) = meta.modified().ok() else {
                continue;
            };
            if seen_at.checked_add(MTIME_GRACE).is_some_and(|limit| mtime > limit) {
                continue;
            }
            let Ok(canonical) = path.canonicalize() else {
                continue;
            };
            let stamp = FileStamp::from_metadata(&meta);
            hydrated_files.insert(
                app_core::workspace_key(&canonical),
                TrackedFile {
                    stamp,
                    read_stamp: None,
                    spans: Vec::new(),
                    last_read_text: None,
                    snapshot_seq: 0,
                },
            );
        }
        let mut state = self.state.lock().expect("file read tracker lock poisoned");
        state.files = hydrated_files;
    }
}

fn format_compact_reread_diff(previous: &str, current: &str) -> Option<String> {
    let prev = normalize_line_endings(previous);
    let curr = normalize_line_endings(current);
    if prev == curr {
        return None;
    }
    let total_curr_lines = curr.lines().count();
    if total_curr_lines < REREAD_DIFF_MIN_FILE_LINES {
        return None;
    }
    let diff = TextDiff::from_lines(&*prev, &*curr);
    let groups = diff.grouped_ops(2);
    if groups.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut rendered_lines = 0usize;
    let mut changed_lines = 0usize;
    for (gi, group) in groups.iter().enumerate() {
        if gi > 0 {
            out.push_str("...\n");
            rendered_lines += 1;
        }
        for op in group {
            for change in diff.iter_changes(op) {
                let text = change.value().trim_end_matches('\n');
                match change.tag() {
                    ChangeTag::Equal => {
                        let ln = change.new_index().map_or(0, |i| i + 1);
                        let _ = writeln!(out, "{ln}|  {text}");
                    }
                    ChangeTag::Insert => {
                        changed_lines += 1;
                        let ln = change.new_index().map_or(0, |i| i + 1);
                        let _ = writeln!(out, "{ln}| +{text}");
                    }
                    ChangeTag::Delete => {
                        changed_lines += 1;
                        let _ = writeln!(out, "   -{text}");
                    }
                }
                rendered_lines += 1;
                if out.len() >= REREAD_DIFF_MAX_BYTES {
                    return None;
                }
            }
        }
    }
    if changed_lines == 0 {
        return None;
    }
    if rendered_lines.saturating_mul(100) >= total_curr_lines.saturating_mul(REREAD_DIFF_MAX_RATIO_PCT) {
        return None;
    }
    Some(out.trim_end_matches('\n').to_owned())
}

pub(super) fn resolve_tool_path(cwd: &Path, raw: &str) -> PathBuf {
    #[cfg(windows)]
    if let Some(normalized) = normalize_msys_path(cwd, raw) {
        return normalized;
    }
    cwd.join(raw)
}

#[cfg(windows)]
fn normalize_msys_path(cwd: &Path, raw: &str) -> Option<PathBuf> {
    if raw == "/tmp" || raw.starts_with("/tmp/") {
        let mut temp = std::env::temp_dir();
        if let Some(rest) = raw.strip_prefix("/tmp/") {
            for part in rest.split('/').filter(|part| !part.is_empty()) {
                temp.push(part);
            }
        }
        return Some(temp);
    }
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'/' || !bytes[1].is_ascii_alphabetic() {
        return None;
    }
    if bytes.len() > 2 && bytes[2] != b'/' {
        return None;
    }
    if cwd.join(raw).exists() {
        return None;
    }
    let drive = (bytes[1] as char).to_ascii_uppercase();
    let root = format!("{drive}:/");
    if !Path::new(&root).exists() {
        return None;
    }
    let rest = raw.get(2..).unwrap_or("");
    if rest.is_empty() {
        Some(PathBuf::from(root))
    } else {
        Some(PathBuf::from(format!("{drive}:{rest}")))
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
    ToolExecution::text(message).with_display(ToolDisplay {
        output: report.display_output,
        background_task_id: None,
    })
}

pub(super) fn format_write_result(existed: bool, path: &str, before: &str, after: &str) -> ToolExecution {
    let report = compute_diff(before, after);
    let message = if existed {
        format!("Wrote {path} (+{} -{} lines).", report.added, report.deleted)
    } else {
        format!("Created {path} ({} lines, {} bytes).", report.added, after.len())
    };
    ToolExecution::text(message).with_file_created(!existed).with_display(ToolDisplay {
        output: report.display_output,
        background_task_id: None,
    })
}
