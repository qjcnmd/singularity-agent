use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Write as _};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime};

use model::Message;
use protocol::BuiltinToolName;
use similar::{ChangeTag, TextDiff};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use super::registry::{
    ABORTED_MESSAGE, COMMAND_MAX_BYTES, COMMAND_MAX_LINES, ToolDisplay, ToolExecution, error_result,
    normalized_joined_path_key,
};
use crate::session::{SessionData, SessionEntry};

const MAX_EDIT_FILE_BYTES: u64 = 20 * 1024 * 1024;
const COMPACT_FUZZY_DIFF_LINES: usize = 12;
const COMPACT_FUZZY_DIFF_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileStamp {
    Observed { modified: Option<SystemTime>, len: u64 },
    Stale,
}

impl FileStamp {
    fn from_metadata(metadata: &std::fs::Metadata) -> Self {
        Self::Observed {
            modified: metadata.modified().ok(),
            len: metadata.len(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileTrackStatus {
    Untracked,
    Unchanged,
    ChangedOnDisk,
}

#[derive(Debug, Default)]
pub struct FileReadTracker {
    files: Mutex<BTreeMap<String, FileStamp>>,
}

impl FileReadTracker {
    pub(crate) fn record_metadata(&self, key: String, metadata: &std::fs::Metadata) {
        self.files
            .lock()
            .expect("file read tracker lock poisoned")
            .insert(key, FileStamp::from_metadata(metadata));
    }

    pub(crate) fn check_status(&self, key: &str, metadata: &std::fs::Metadata) -> FileTrackStatus {
        let recorded = self.files.lock().expect("file read tracker lock poisoned").get(key).copied();
        match recorded {
            None => FileTrackStatus::Untracked,
            Some(previous) if previous != FileStamp::from_metadata(metadata) => {
                FileTrackStatus::ChangedOnDisk
            }
            Some(_) => FileTrackStatus::Unchanged,
        }
    }

    pub(crate) fn rehydrate_from_session(&self, data: &SessionData) {
        self.rehydrate_from_entries(data.cwd(), data.entries());
    }

    pub(crate) fn rehydrate_from_entries(&self, cwd: &Path, entries: &[SessionEntry]) {
        const MTIME_GRACE: Duration = Duration::from_secs(2);
        let mut call_map: HashMap<&str, &serde_json::Value> = HashMap::new();
        let mut latest_seen: BTreeMap<PathBuf, SystemTime> = BTreeMap::new();
        for entry in entries {
            let SessionEntry::Message { message, timestamp, .. } = entry else {
                continue;
            };
            match message {
                Message::Assistant { .. } => {
                    for call in message.tool_calls() {
                        if matches!(
                            BuiltinToolName::from_name(&call.tool_name),
                            Some(BuiltinToolName::Read | BuiltinToolName::Write | BuiltinToolName::Edit)
                        ) {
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
                    let Ok(canonical) = resolve_tool_path(cwd, raw_path).canonicalize() else {
                        continue;
                    };
                    latest_seen
                        .entry(canonical)
                        .and_modify(|slot| *slot = (*slot).max(entry_time))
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
            let Some(mtime) = meta.is_file().then(|| meta.modified().ok()).flatten() else {
                continue;
            };
            let key = app_core::workspace_key(&path);
            let stamp = if seen_at.checked_add(MTIME_GRACE).is_some_and(|limit| mtime > limit) {
                FileStamp::Stale
            } else {
                FileStamp::from_metadata(&meta)
            };
            hydrated_files.insert(key, stamp);
        }
        *self.files.lock().expect("file read tracker lock poisoned") = hydrated_files;
    }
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

pub(super) enum FileChange {
    Edit(Vec<super::edit::Replacement>),
    Write(String),
}

// Scheduling only orders one batch. Independent sessions and nested tools can target the same file.
pub(super) fn write_lock(target: &Path) -> Arc<AsyncMutex<()>> {
    static LOCKS: Mutex<BTreeMap<String, Weak<AsyncMutex<()>>>> = Mutex::new(BTreeMap::new());
    let key = normalized_joined_path_key(target);
    let mut locks = LOCKS.lock().expect("file lock registry poisoned");
    locks.retain(|_, lock| lock.strong_count() != 0);
    if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
        return lock;
    }
    let lock = Arc::new(AsyncMutex::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    lock
}

impl FileChange {
    pub(super) async fn execute(
        self,
        cwd: PathBuf,
        path: String,
        reads: Arc<FileReadTracker>,
        signal: CancellationToken,
    ) -> ToolExecution {
        let (path, target, lock) = tokio::task::spawn_blocking(move || {
            let target = resolve_tool_path(&cwd, &path);
            let lock = write_lock(&target);
            (path, target, lock)
        })
        .await
        .expect("file path worker completes");
        let guard = tokio::select! {
            biased;
            () = signal.cancelled() => return error_result(ABORTED_MESSAGE),
            guard = lock.lock_owned() => guard,
        };
        tokio::task::spawn_blocking(move || {
            self.apply(&path, target, &reads, &signal, guard).unwrap_or_else(error_result)
        })
        .await
        .expect("file change worker completes")
    }

    fn apply(
        self,
        path: &str,
        target: PathBuf,
        reads: &FileReadTracker,
        signal: &CancellationToken,
        guard: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<ToolExecution, String> {
        if signal.is_cancelled() {
            return Err(ABORTED_MESSAGE.into());
        }
        let write = matches!(self, Self::Write(_));
        let (target, before, existed) = match std::fs::metadata(&target) {
            Ok(meta) => {
                if !meta.is_file() {
                    return Err(format!("{path} is not a regular file"));
                }
                let canonical =
                    target.canonicalize().map_err(|e| format!("Could not inspect {path}: {e}"))?;
                let file = File::open(&canonical).map_err(|e| format!("Could not read {path}: {e}"))?;
                let meta = file.metadata().map_err(|e| format!("Could not inspect {path}: {e}"))?;
                if reads.check_status(&app_core::workspace_key(&canonical), &meta)
                    == FileTrackStatus::ChangedOnDisk
                {
                    let verb = if write { "overwrite" } else { "edit" };
                    return Err(format!(
                        "Cannot {verb} {path}: file changed on disk since last read; read it again."
                    ));
                }
                let content = read_opened_text_file(file, path, meta.len());
                let before = if write {
                    content.unwrap_or_default()
                } else {
                    content?
                };
                (canonical, before, true)
            }
            Err(error) if write && error.kind() == std::io::ErrorKind::NotFound => {
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("Could not create parent directory for {path}: {e}"))?;
                }
                (target, String::new(), false)
            }
            Err(error) => return Err(format!("Could not inspect {path}: {error}")),
        };
        let (view, updated, fuzzy) = match self {
            Self::Edit(edits) => super::edit::apply_edits(&before, path, &edits)?,
            Self::Write(text) => {
                (Cow::Borrowed(before.as_str()), super::write::preserve_format(&before, text), false)
            }
        };
        if signal.is_cancelled() {
            return Err(ABORTED_MESSAGE.into());
        }
        app_core::write_bytes_atomic(&target, updated.as_bytes())
            .map_err(|error| format!("Could not write {path}: {error}"))?;
        if let Ok(meta) = std::fs::metadata(&target)
            && let Ok(canonical) = target.canonicalize()
        {
            reads.record_metadata(app_core::workspace_key(&canonical), &meta);
        }
        drop(guard);
        Ok(if write {
            format_write_result(existed, path, &view, &updated)
        } else {
            format_edit_result(path, &view, &updated, fuzzy)
        })
    }
}

fn read_opened_text_file(mut file: File, display_path: &str, meta_len: u64) -> Result<String, String> {
    if meta_len > MAX_EDIT_FILE_BYTES {
        return Err(format!("{display_path} exceeds the 20 MB text file limit"));
    }
    const PROBE_BYTES: usize = 64 * 1024;
    let mut bytes = Vec::with_capacity(usize::try_from(meta_len).expect("file size is at most 20 MiB"));
    let head_len = file
        .by_ref()
        .take(PROBE_BYTES as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read {display_path}: {error}"))?;
    if memchr::memchr(0, &bytes).is_some() {
        return Err(format!("{display_path} is a binary file, not UTF-8 text"));
    }
    if head_len == PROBE_BYTES {
        file.take(MAX_EDIT_FILE_BYTES + 1 - head_len as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("Could not read {display_path}: {error}"))?;
        if bytes.len() as u64 > MAX_EDIT_FILE_BYTES {
            return Err(format!("{display_path} exceeds the 20 MB text file limit"));
        }
        if memchr::memchr(0, &bytes[head_len..]).is_some() {
            return Err(format!("{display_path} is a binary file, not UTF-8 text"));
        }
    }
    String::from_utf8(bytes).map_err(|error| format!("Could not read {display_path} as UTF-8 text: {error}"))
}

struct DiffReport {
    added: usize,
    deleted: usize,
    truncated: bool,
    changed_range: Option<(usize, usize)>,
    fuzzy_preview: Option<String>,
    display_output: String,
}

pub(super) fn normalize_crlf(text: &str) -> Cow<'_, str> {
    if text.contains("\r\n") {
        Cow::Owned(text.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

fn normalize_line_endings(text: &str) -> Cow<'_, str> {
    normalize_crlf(app_core::strip_utf8_bom(text))
}

#[derive(Default)]
struct FuzzyPreview {
    text: String,
    lines: usize,
    truncated_bytes: bool,
    remaining_lines: usize,
}

impl FuzzyPreview {
    fn push_line(&mut self, line: &str) {
        if self.lines >= COMPACT_FUZZY_DIFF_LINES || self.truncated_bytes {
            self.remaining_lines += 1;
            return;
        }
        let sep = usize::from(!self.text.is_empty());
        if self.text.len() + sep + line.len() > COMPACT_FUZZY_DIFF_BYTES {
            let budget = COMPACT_FUZZY_DIFF_BYTES.saturating_sub(self.text.len() + sep + '…'.len_utf8());
            let cut = line.floor_char_boundary(budget);
            if cut > 0 {
                if sep > 0 {
                    self.text.push('\n');
                }
                self.text.push_str(&line[..cut]);
                self.text.push('…');
            } else {
                self.remaining_lines += 1;
            }
            self.truncated_bytes = true;
        } else {
            if sep > 0 {
                self.text.push('\n');
            }
            self.text.push_str(line);
        }
        self.lines += 1;
    }

    fn finish(self, saw_patch_content: bool) -> Option<String> {
        saw_patch_content.then(|| {
            let mut msg = String::with_capacity(self.text.len() + 64);
            msg.push_str("\n[Fuzzy match applied]\n");
            msg.push_str(&self.text);
            if self.remaining_lines > 0 {
                let _ = write!(msg, "\n... ({} more diff lines)", self.remaining_lines);
            } else if self.truncated_bytes {
                msg.push_str("\n... (diff preview truncated)");
            }
            msg
        })
    }
}

struct DiffLineWriter {
    line_buf: String,
    display_output: String,
    display_lines: usize,
    truncated: bool,
    saw_patch_content: bool,
    fuzzy: Option<FuzzyPreview>,
}

impl DiffLineWriter {
    fn new(added: usize, deleted: usize, capture_fuzzy: bool) -> Self {
        Self {
            line_buf: String::new(),
            display_output: format!("+{added} -{deleted}\n"),
            display_lines: 0,
            truncated: false,
            saw_patch_content: false,
            fuzzy: capture_fuzzy.then(FuzzyPreview::default),
        }
    }

    fn flush_line(&mut self) -> bool {
        let line = self.line_buf.strip_suffix('\r').unwrap_or(&self.line_buf);
        self.saw_patch_content = true;
        if !self.truncated {
            if self.display_lines >= COMMAND_MAX_LINES
                || self.display_output.len() + line.len() + 1 > COMMAND_MAX_BYTES
            {
                self.display_output.push_str("[Diff truncated]\n");
                self.truncated = true;
            } else {
                self.display_output.push_str(line);
                self.display_output.push('\n');
                self.display_lines += 1;
            }
        }
        if let Some(fuzzy) = &mut self.fuzzy {
            fuzzy.push_line(line);
        }
        self.line_buf.clear();
        !self.truncated || self.fuzzy.is_some()
    }

    fn finish(mut self) -> (String, bool, Option<String>) {
        if !self.line_buf.is_empty() {
            self.flush_line();
        }
        let fuzzy = self.fuzzy.and_then(|preview| preview.finish(self.saw_patch_content));
        (self.display_output, self.truncated, fuzzy)
    }
}

impl fmt::Write for DiffLineWriter {
    fn write_str(&mut self, mut s: &str) -> fmt::Result {
        while let Some(pos) = memchr::memchr(b'\n', s.as_bytes()) {
            self.line_buf.push_str(&s[..pos]);
            if !self.flush_line() {
                return Err(fmt::Error);
            }
            s = &s[pos + 1..];
        }
        self.line_buf.push_str(s);
        Ok(())
    }
}

fn compute_new_file_diff(after: &str, capture_fuzzy: bool) -> DiffReport {
    if after.is_empty() {
        return DiffReport {
            added: 0,
            deleted: 0,
            truncated: false,
            changed_range: None,
            fuzzy_preview: None,
            display_output: "+0 -0\n".to_string(),
        };
    }
    let bytes = after.as_bytes();
    let ends_nl = bytes.ends_with(b"\n");
    let added = memchr::memchr_iter(b'\n', bytes).count() + usize::from(!ends_nl);
    let mut writer = DiffLineWriter::new(added, 0, capture_fuzzy);
    let _ = writeln!(writer, "@@ -1,0 +1,{added} @@");
    for line in after.split_inclusive('\n') {
        let stripped = line.strip_suffix('\n').unwrap_or(line);
        if writeln!(writer, "+{stripped}").is_err() {
            break;
        }
    }
    if !ends_nl {
        let _ = writeln!(writer, "\\ No newline at end of file");
    }
    let (display_output, truncated, fuzzy_preview) = writer.finish();
    DiffReport {
        added,
        deleted: 0,
        truncated,
        changed_range: Some((1, added)),
        fuzzy_preview,
        display_output,
    }
}

/// Trims identical leading and trailing lines (preserving 2 context lines on both sides) so
/// `TextDiff::from_lines` only runs Myers diff on the changed region of large files.
fn trim_common_lines<'a>(before: &'a str, after: &'a str) -> (usize, &'a str, &'a str) {
    let b = before.as_bytes();
    let a = after.as_bytes();
    let min_len = b.len().min(a.len());
    let mut prefix = 0usize;
    while prefix < min_len && b[prefix] == a[prefix] {
        prefix += 1;
    }
    let mut cut_prefix = memchr::memrchr(b'\n', &b[..prefix]).map_or(0, |p| p + 1);
    for _ in 0..2 {
        if cut_prefix == 0 {
            break;
        }
        cut_prefix = memchr::memrchr(b'\n', &b[..cut_prefix - 1]).map_or(0, |p| p + 1);
    }
    let skipped_lines = memchr::memchr_iter(b'\n', &b[..cut_prefix]).count();

    let b_rem = &b[cut_prefix..];
    let a_rem = &a[cut_prefix..];
    let min_rem = b_rem.len().min(a_rem.len());
    let mut suffix = 0usize;
    while suffix < min_rem && b_rem[b_rem.len() - 1 - suffix] == a_rem[a_rem.len() - 1 - suffix] {
        suffix += 1;
    }
    let b_diff_end = b_rem.len() - suffix;
    let mut keep_after = 0usize;
    let mut pos = b_diff_end;
    for _ in 0..3 {
        if let Some(nl) = memchr::memchr(b'\n', &b_rem[pos..]) {
            pos += nl + 1;
            keep_after = pos - b_diff_end;
        } else {
            keep_after = b_rem.len() - b_diff_end;
            break;
        }
    }
    let trim_suffix = suffix.saturating_sub(keep_after);
    (
        skipped_lines,
        &before[cut_prefix..before.len() - trim_suffix],
        &after[cut_prefix..after.len() - trim_suffix],
    )
}

fn shift_hunk_header(line: &str, offset: usize) -> Option<String> {
    if offset == 0 || !line.starts_with("@@ -") {
        return None;
    }
    let rest = line.strip_prefix("@@ -")?;
    let (old_part, after_space) = rest.split_once(" +")?;
    let (new_part, tail) = after_space.split_once(" @@")?;
    let shift = |part: &str| -> Option<String> {
        match part.split_once(',') {
            Some((start, len)) => {
                let s: usize = start.parse().ok()?;
                Some(format!("{},{len}", s + offset))
            }
            None => {
                let s: usize = part.parse().ok()?;
                Some(format!("{}", s + offset))
            }
        }
    };
    Some(format!("@@ -{} +{} @@{tail}", shift(old_part)?, shift(new_part)?))
}

fn compute_diff(before: &str, after: &str, capture_fuzzy: bool) -> DiffReport {
    let before = normalize_line_endings(before);
    let after = normalize_line_endings(after);
    if before.is_empty() {
        return compute_new_file_diff(&after, capture_fuzzy);
    }
    let (skipped_lines, before_slice, after_slice) = if before.len().max(after.len()) >= 16 * 1024 {
        trim_common_lines(&before, &after)
    } else {
        (0, &*before, &*after)
    };
    let diff = TextDiff::from_lines(before_slice, after_slice);
    let (mut added, mut deleted) = (0usize, 0usize);
    let mut first_line: Option<usize> = None;
    let mut last_line: Option<usize> = None;
    let mut new_line = skipped_lines;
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
    let total_after_lines = if skipped_lines > 0 {
        let after_bytes = after.as_bytes();
        memchr::memchr_iter(b'\n', after_bytes).count() + usize::from(!after_bytes.ends_with(b"\n"))
    } else {
        new_line
    };
    let max_line = total_after_lines.max(1);
    let changed_range = first_line.zip(last_line).map(|(start, end)| {
        let s = start.clamp(1, max_line);
        let e = end.clamp(s, max_line);
        (s, e)
    });
    let mut writer = DiffLineWriter::new(added, deleted, capture_fuzzy);
    if skipped_lines == 0 {
        let _ = write!(writer, "{}", diff.unified_diff().context_radius(2));
    } else {
        let unified = diff.unified_diff().context_radius(2).to_string();
        for line in unified.lines() {
            let shifted = shift_hunk_header(line, skipped_lines);
            let out_line = shifted.as_deref().unwrap_or(line);
            if writeln!(writer, "{out_line}").is_err() {
                break;
            }
        }
    }
    let (display_output, truncated, fuzzy_preview) = writer.finish();
    DiffReport {
        added,
        deleted,
        truncated,
        changed_range,
        fuzzy_preview,
        display_output,
    }
}

fn build_diff_execution(message: String, report: DiffReport, file_created: Option<bool>) -> ToolExecution {
    let stats = protocol::DiffStats {
        added: u32::try_from(report.added).unwrap_or(u32::MAX),
        deleted: u32::try_from(report.deleted).unwrap_or(u32::MAX),
        truncated: report.truncated,
    };
    let exec = ToolExecution::text(message).with_display(ToolDisplay {
        output: report.display_output,
        background_task_id: None,
    });
    match file_created {
        Some(created) => exec.with_write_outcome(created, stats),
        None => exec.with_diff_stats(stats),
    }
}

fn format_edit_result(path: &str, before: &str, after: &str, used_fuzzy: bool) -> ToolExecution {
    let report = compute_diff(before, after, used_fuzzy);
    let mut message = format!("Edited {path} (+{} -{} lines", report.added, report.deleted);
    match report.changed_range {
        Some((start, end)) if start == end => {
            let _ = write!(message, ", L{start}");
        }
        Some((start, end)) => {
            let _ = write!(message, ", L{start}-L{end}");
        }
        None => {}
    }
    message.push_str(").");
    if let Some(fuzzy) = &report.fuzzy_preview {
        message.push_str(fuzzy);
    }
    build_diff_execution(message, report, None)
}

fn format_write_result(existed: bool, path: &str, before: &str, after: &str) -> ToolExecution {
    let report = compute_diff(before, after, false);
    let message = if existed {
        format!("Wrote {path} (+{} -{} lines).", report.added, report.deleted)
    } else {
        format!("Created {path} ({} lines, {} bytes).", report.added, after.len())
    };
    build_diff_execution(message, report, Some(!existed))
}
