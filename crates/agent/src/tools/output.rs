mod spill;

use std::borrow::Cow;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use memchr::{memchr, memchr_iter, memrchr};

use self::spill::{SpillWriter, exceeds_spill_limit, spill_note_from_result};
pub(super) use self::spill::{format_spill_note, spill_to_disk};
use crate::tools::registry::{
    COMMAND_MAX_BYTES, COMMAND_MAX_LINES, COMMAND_MODEL_MAX_BYTES, COMMAND_MODEL_MAX_LINES, OutputBudget,
    WEB_MAX_BYTES, WEB_MAX_LINES,
};

const COMMAND_HEAD_LINES: usize = COMMAND_MAX_LINES / 2;
const COMMAND_TAIL_LINES: usize = COMMAND_MAX_LINES - COMMAND_HEAD_LINES;
const COMMAND_HEAD_BYTES: usize = COMMAND_MAX_BYTES / 2;
const COMMAND_TAIL_BYTES: usize = COMMAND_MAX_BYTES - COMMAND_HEAD_BYTES;
const COMMAND_MODEL_HEAD_LINES: usize = COMMAND_MODEL_MAX_LINES / 4;
const COMMAND_MODEL_TAIL_LINES: usize = COMMAND_MODEL_MAX_LINES - COMMAND_MODEL_HEAD_LINES;
const COMMAND_MODEL_HEAD_BYTES: usize = COMMAND_MODEL_MAX_BYTES / 4;
const COMMAND_MODEL_TAIL_BYTES: usize = COMMAND_MODEL_MAX_BYTES - COMMAND_MODEL_HEAD_BYTES;
const MIN_REPEAT_COLLAPSE: usize = 3;
const MIN_PARTIAL_LINE_FILL_BYTES: usize = 512;
const INTERNAL_TAIL_MAX_BYTES: usize = COMMAND_MAX_BYTES * 2;

pub(super) enum SandboxCapture {
    Ok(String),
    Overflowed { total_bytes: usize, max_bytes: usize },
}

struct SandboxRawCapture {
    buf: String,
    max_bytes: usize,
    overflowed: bool,
}

impl SandboxRawCapture {
    fn new(max_bytes: usize) -> Self {
        Self {
            buf: String::new(),
            max_bytes,
            overflowed: false,
        }
    }

    fn ingest(&mut self, text: &str) -> bool {
        if self.overflowed {
            return false;
        }
        if self.buf.len().saturating_add(text.len()) > self.max_bytes {
            self.overflowed = true;
            self.buf.clear();
            self.buf.shrink_to_fit();
            return true;
        }
        self.buf.push_str(text);
        false
    }

    fn will_overflow(&self, text: &str) -> bool {
        !self.overflowed && self.buf.len().saturating_add(text.len()) > self.max_bytes
    }

    fn finish(self, total_bytes: usize) -> SandboxCapture {
        if self.overflowed {
            SandboxCapture::Overflowed { total_bytes, max_bytes: self.max_bytes }
        } else {
            SandboxCapture::Ok(self.buf)
        }
    }
}

pub(crate) struct CaptureState {
    directory: PathBuf,
    head: String,
    head_newlines: usize,
    head_sealed: bool,
    head_hit_byte_cap: bool,
    tail: String,
    total_bytes: usize,
    completed_lines: usize,
    spill: Option<io::Result<SpillWriter>>,
    last_progress: Option<(Instant, usize)>,
    sandbox: Option<SandboxRawCapture>,
}

impl CaptureState {
    pub(super) fn persist(&mut self) {
        match &mut self.spill {
            None => {
                self.spill = Some(SpillWriter::create(&self.directory, &self.tail));
            }
            Some(Ok(spill)) => {
                if let Err(error) = spill.flush() {
                    self.spill = Some(Err(error));
                }
            }
            Some(Err(_)) => {}
        }
    }

    pub(super) fn discard_sandbox_raw(&mut self) {
        self.sandbox = None;
    }

    #[cfg(test)]
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self::new_for_budget(directory, OutputBudget::Model)
    }

    pub(crate) fn new_for_budget(directory: PathBuf, budget: OutputBudget) -> Self {
        let sandbox = match budget {
            OutputBudget::Model => None,
            OutputBudget::Sandbox { max_bytes } => Some(SandboxRawCapture::new(max_bytes)),
        };
        Self {
            directory,
            head: String::new(),
            head_newlines: 0,
            head_sealed: false,
            head_hit_byte_cap: false,
            tail: String::new(),
            total_bytes: 0,
            completed_lines: 0,
            spill: None,
            last_progress: None,
            sandbox,
        }
    }

    fn total_lines(&self) -> usize {
        let has_open_line = !self.tail.is_empty() && !self.tail.ends_with('\n');
        self.completed_lines + usize::from(has_open_line)
    }

    fn is_truncated(&self) -> bool {
        self.total_lines() > COMMAND_MAX_LINES || self.total_bytes > COMMAND_MAX_BYTES
    }

    pub(super) fn will_write_disk(&self, text: &str) -> bool {
        match &self.spill {
            Some(Ok(spill)) => {
                return !spill.truncated
                    && (spill.file.buffer().len() + text.len() >= spill.file.capacity()
                        || exceeds_spill_limit(spill.written, text.len()));
            }
            Some(Err(_)) => return false,
            None => {}
        }
        if self.sandbox.as_ref().is_some_and(|s| s.will_overflow(text)) {
            return true;
        }
        if self.total_bytes.saturating_add(text.len()) > COMMAND_MAX_BYTES {
            return true;
        }
        let incoming_lines = count_newlines(text);
        self.completed_lines + incoming_lines + 1 > COMMAND_MAX_LINES
    }

    pub(super) fn has_pending_output(&self) -> bool {
        self.total_bytes > 0 && self.last_progress.is_none_or(|(_, bytes)| bytes < self.total_bytes)
    }

    pub(super) fn has_buffered_spill(&self) -> bool {
        matches!(&self.spill, Some(Ok(spill)) if !spill.file.buffer().is_empty())
    }

    pub(super) fn progress_due(&self) -> bool {
        self.total_bytes > 0
            && self.last_progress.is_none_or(|(last, bytes)| {
                bytes != self.total_bytes && last.elapsed() >= Duration::from_millis(100)
            })
    }

    pub(super) fn take_progress(&mut self) -> String {
        self.flush();
        self.last_progress = Some((Instant::now(), self.total_bytes));
        self.display_output()
    }

    pub(super) fn display_output(&self) -> String {
        if self.total_bytes == 0 {
            return String::new();
        }
        let mut content = self.final_output();
        if let Some(note) = self.spill_note() {
            let _ = write!(content, "\n\n{note}");
        }
        content
    }

    pub(crate) fn ingest(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.total_bytes += text.len();
        self.completed_lines += count_newlines(text);
        if !self.head_sealed {
            let remaining = COMMAND_HEAD_BYTES.saturating_sub(self.head.len());
            let mut end = text.floor_char_boundary(remaining);
            let mut hit_byte_cap = end < text.len();
            let mut hit_line_cap = false;
            for idx in memchr_iter(b'\n', &text.as_bytes()[..end]) {
                self.head_newlines += 1;
                if self.head_newlines >= COMMAND_HEAD_LINES {
                    end = idx + 1;
                    hit_line_cap = true;
                    hit_byte_cap = false;
                    break;
                }
            }
            self.head.push_str(&text[..end]);
            if hit_line_cap || hit_byte_cap {
                self.head_sealed = true;
                self.head_hit_byte_cap = hit_byte_cap;
            }
        }
        let sandbox_overflowed = self.sandbox.as_mut().is_some_and(|s| s.ingest(text));
        if let Some(Ok(spill)) = &mut self.spill
            && let Err(error) = spill.write_bounded(text)
        {
            self.spill = Some(Err(error));
        }
        self.tail.push_str(text);
        if self.spill.is_none() && (self.is_truncated() || sandbox_overflowed) {
            self.spill = Some(SpillWriter::create(&self.directory, &self.tail));
        }
        // Trimming only past twice the limit keeps the retained suffix at least the limit while amortizing the copy.
        if self.tail.len() > INTERNAL_TAIL_MAX_BYTES * 2 {
            let start = self.tail.ceil_char_boundary(self.tail.len() - INTERNAL_TAIL_MAX_BYTES);
            self.tail.drain(..start);
        }
    }

    fn flush(&mut self) {
        if let Some(Ok(spill)) = &mut self.spill
            && let Err(error) = spill.flush()
        {
            self.spill = Some(Err(error));
        }
    }

    fn spill_path(&self) -> Option<String> {
        self.spill.as_ref()?.as_ref().ok().map(|spill| spill.path.to_string_lossy().into_owned())
    }

    fn spill_error(&self) -> Option<String> {
        self.spill.as_ref()?.as_ref().err().map(ToString::to_string)
    }

    pub(super) fn model_snapshot(&self) -> crate::session::CommandOutputSnapshot {
        let (text, _) = self.model_text();
        crate::session::CommandOutputSnapshot {
            text: Arc::from(text),
            total_bytes: self.total_bytes as u64,
            full_output: self.spill_path(),
            file_error: self.spill_error(),
            incomplete: false,
        }
    }

    pub(super) fn finish_with_model(mut self, incomplete: bool) -> FinishedCapture {
        self.flush();
        let display_spill_note = self.spill_note();
        let (model_content, model_truncated) = self.model_text();
        if model_truncated && self.spill.is_none() {
            self.persist();
        }
        let total_bytes = self.total_bytes as u64;
        let full_output = self.spill_path();
        let file_error = self.spill_error();
        let model_spill_note = self.spill_note();
        let display_content = if self.is_truncated() {
            self.final_output()
        } else {
            self.tail
        };
        let model_snapshot = crate::session::CommandOutputSnapshot {
            text: Arc::from(model_content.as_str()),
            total_bytes,
            full_output,
            file_error,
            incomplete,
        };
        let sandbox_raw = self.sandbox.take().map(|s| s.finish(self.total_bytes));
        FinishedCapture {
            display_content,
            display_spill_note,
            model_content,
            model_spill_note,
            model_snapshot,
            sandbox_raw,
        }
    }

    fn spill_note(&self) -> Option<String> {
        self.spill.as_ref().map(|spill| spill_note_from_result(spill.as_ref()))
    }

    fn model_head_truncation(&self) -> Truncation {
        if !self.head_hit_byte_cap {
            return truncate_folded_lines(
                &fold_command_lines(&self.head),
                false,
                COMMAND_MODEL_HEAD_LINES,
                COMMAND_MODEL_HEAD_BYTES,
            );
        }
        let Some(last_nl) = memrchr(b'\n', self.head.as_bytes()) else {
            let content = self.head[..self.head.floor_char_boundary(COMMAND_MODEL_HEAD_BYTES)].to_string();
            let lines = usize::from(!content.is_empty());
            return byte_truncation(content, lines, true);
        };
        let mut folded = fold_command_lines(&self.head[..=last_nl]);
        let complete =
            truncate_folded_lines(&folded, false, COMMAND_MODEL_HEAD_LINES, COMMAND_MODEL_HEAD_BYTES);
        let total_complete_lines: usize = folded.iter().map(|line| line.raw_lines).sum();
        let remaining = COMMAND_MODEL_HEAD_BYTES
            .saturating_sub(complete.content.len() + usize::from(!complete.content.is_empty()));
        if last_nl + 1 == self.head.len()
            || complete.output_lines >= COMMAND_MODEL_HEAD_LINES
            || complete.raw_lines < total_complete_lines
            || remaining < MIN_PARTIAL_LINE_FILL_BYTES
        {
            return complete;
        }
        folded.extend(fold_command_lines(&self.head[last_nl + 1..]));
        let mut trunc =
            truncate_folded_lines(&folded, false, COMMAND_MODEL_HEAD_LINES, COMMAND_MODEL_HEAD_BYTES);
        trunc.partial_line = true;
        trunc
    }

    fn head_truncation(&self) -> Truncation {
        if !self.head_hit_byte_cap {
            return truncate_lines(&self.head, false, COMMAND_HEAD_LINES, COMMAND_HEAD_BYTES);
        }
        if let Some(last_nl) = memrchr(b'\n', self.head.as_bytes()) {
            let complete = &self.head[..last_nl];
            if COMMAND_HEAD_BYTES.saturating_sub(complete.len() + 1) < MIN_PARTIAL_LINE_FILL_BYTES {
                return byte_truncation(complete.to_string(), count_newlines(complete) + 1, false);
            }
        }
        byte_truncation(self.head.clone(), count_lines(&self.head), true)
    }

    fn model_text(&self) -> (String, bool) {
        if self.total_bytes == 0 {
            return (String::new(), false);
        }
        if self.tail.len() == self.total_bytes {
            let folded = fold_command_lines(&self.tail);
            let trailing_nl = self.tail.ends_with('\n') && !folded.is_empty();
            let folded_bytes = folded.iter().map(|line| line.text.len()).sum::<usize>()
                + folded.len().saturating_sub(1)
                + usize::from(trailing_nl);
            if folded.len() <= COMMAND_MODEL_MAX_LINES && folded_bytes <= COMMAND_MODEL_MAX_BYTES {
                let mut joined = String::with_capacity(folded_bytes);
                for (idx, line) in folded.iter().enumerate() {
                    if idx > 0 {
                        joined.push('\n');
                    }
                    joined.push_str(&line.text);
                }
                if trailing_nl {
                    joined.push('\n');
                }
                return (joined, false);
            }
            let head =
                truncate_folded_lines(&folded, false, COMMAND_MODEL_HEAD_LINES, COMMAND_MODEL_HEAD_BYTES);
            let tail =
                truncate_folded_lines(&folded, true, COMMAND_MODEL_TAIL_LINES, COMMAND_MODEL_TAIL_BYTES);
            return (format_head_tail_parts(&head, &tail, self.total_bytes as u64, self.total_lines()), true);
        }
        let head = self.model_head_truncation();
        let tail_slice = match memchr(b'\n', self.tail.as_bytes()) {
            Some(nl) if self.tail.len().saturating_sub(nl + 1) >= COMMAND_MODEL_TAIL_BYTES => {
                &self.tail[nl + 1..]
            }
            _ => self.tail.as_str(),
        };
        let tail_folded = fold_command_lines(tail_slice);
        let tail =
            truncate_folded_lines(&tail_folded, true, COMMAND_MODEL_TAIL_LINES, COMMAND_MODEL_TAIL_BYTES);
        (format_head_tail_parts(&head, &tail, self.total_bytes as u64, self.total_lines()), true)
    }

    fn final_output(&self) -> String {
        if !self.is_truncated() {
            return self.tail.clone();
        }
        let head = self.head_truncation();
        let tail = truncate_lines(&self.tail, true, COMMAND_TAIL_LINES, COMMAND_TAIL_BYTES);
        format_head_tail_parts(&head, &tail, self.total_bytes as u64, self.total_lines())
    }
}

pub(super) struct FinishedCapture {
    pub(super) display_content: String,
    pub(super) display_spill_note: Option<String>,
    pub(super) model_content: String,
    pub(super) model_spill_note: Option<String>,
    pub(super) model_snapshot: crate::session::CommandOutputSnapshot,
    pub(super) sandbox_raw: Option<SandboxCapture>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TruncatedBy {
    Lines,
    Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Truncation {
    content: String,
    truncated_by: TruncatedBy,
    output_lines: usize,
    raw_lines: usize,
    raw_bytes: usize,
    partial_line: bool,
}

fn byte_truncation(content: String, lines: usize, partial_line: bool) -> Truncation {
    let raw_bytes = content.len();
    Truncation {
        content,
        truncated_by: TruncatedBy::Bytes,
        output_lines: lines,
        raw_lines: lines,
        raw_bytes,
        partial_line,
    }
}

pub(super) struct SizeDisplay(pub(super) u64, pub(super) &'static str);

impl std::fmt::Display for SizeDisplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (bytes, sep) = (self.0, self.1);
        if bytes < 1024 {
            write!(f, "{bytes}{sep}B")
        } else if bytes < 1024 * 1024 {
            write!(f, "{:.1}{sep}KB", bytes as f64 / 1024.0)
        } else {
            write!(f, "{:.1}{sep}MB", bytes as f64 / (1024.0 * 1024.0))
        }
    }
}

fn format_head_tail_parts(
    head: &Truncation,
    tail: &Truncation,
    total_bytes: u64,
    total_lines: usize,
) -> String {
    let omitted_bytes =
        total_bytes.saturating_sub(head.raw_bytes as u64).saturating_sub(tail.raw_bytes as u64);
    let omitted_lines = total_lines.saturating_sub(head.raw_lines + tail.raw_lines);
    let mut out = String::with_capacity(head.content.len() + tail.content.len() + 128);
    if !head.partial_line && !tail.partial_line && omitted_lines > 0 {
        let tail_start = total_lines.saturating_sub(tail.raw_lines) + 1;
        let _ = write!(
            out,
            "{}\n\n[... {omitted_lines} lines ({}) omitted; showing lines 1-{} and {tail_start}-{total_lines} of {total_lines} ...]\n\n{}",
            head.content,
            SizeDisplay(omitted_bytes, ""),
            head.raw_lines,
            tail.content,
        );
    } else {
        let _ = write!(
            out,
            "{}\n\n[... {} omitted; showing first {} and last {} of {} ({total_lines} lines) ...]\n\n{}",
            head.content,
            SizeDisplay(omitted_bytes, ""),
            SizeDisplay(head.content.len() as u64, ""),
            SizeDisplay(tail.content.len() as u64, ""),
            SizeDisplay(total_bytes, ""),
            tail.content,
        );
    }
    out
}

pub(super) struct BoundedJsonWriter {
    buf: Vec<u8>,
    limit: usize,
}

impl BoundedJsonWriter {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            buf: Vec::with_capacity(limit.min(1024)),
            limit,
        }
    }

    pub(super) fn encode_if_fits(&mut self, value: &impl serde::Serialize) -> Option<String> {
        self.buf.clear();
        serde_json::to_writer(&mut *self, value).ok()?;
        Some(String::from_utf8(std::mem::take(&mut self.buf)).expect("serde_json emits valid UTF-8"))
    }
}

impl io::Write for BoundedJsonWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.limit - self.buf.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) struct BoundedOutput {
    pub(super) content: String,
    pub(super) spill_path: Option<String>,
}

pub(super) fn format_head_tail_bounded(content: &str, output_directory: &Path) -> BoundedOutput {
    bound_with_preview(Cow::Borrowed(content), output_directory, |_| None)
}

pub(super) fn bound_with_preview(
    content: Cow<'_, str>,
    output_directory: &Path,
    preview: impl FnOnce(&str) -> Option<String>,
) -> BoundedOutput {
    let total_lines = count_lines(&content);
    if content.len() <= COMMAND_MAX_BYTES && total_lines <= COMMAND_MAX_LINES {
        return BoundedOutput {
            content: content.into_owned(),
            spill_path: None,
        };
    }
    let body = preview(&content).unwrap_or_else(|| format_head_tail_truncated(&content, total_lines));
    let spill = spill_to_disk(&content, output_directory);
    BoundedOutput {
        content: format!("{body}\n\n{}", spill.note),
        spill_path: spill.path,
    }
}

fn format_head_tail_truncated(content: &str, total_lines: usize) -> String {
    let head = truncate_lines(content, false, COMMAND_HEAD_LINES, COMMAND_HEAD_BYTES);
    let tail = truncate_lines(content, true, COMMAND_TAIL_LINES, COMMAND_TAIL_BYTES);
    format_head_tail_parts(&head, &tail, content.len() as u64, total_lines)
}

fn count_newlines(content: &str) -> usize {
    memchr_iter(b'\n', content.as_bytes()).count()
}

pub(super) fn count_lines(content: &str) -> usize {
    if content.is_empty() {
        return 0;
    }
    count_newlines(content) + usize::from(!content.ends_with('\n'))
}

fn slice_partial(line: &str, max_bytes: usize, from_end: bool) -> &str {
    if line.len() <= max_bytes {
        return line;
    }
    if from_end {
        let start = line.ceil_char_boundary(line.len() - max_bytes);
        &line[start..]
    } else {
        &line[..line.floor_char_boundary(max_bytes)]
    }
}

fn join_lines(parts: &[&str], capacity: usize) -> String {
    let mut content = String::with_capacity(capacity);
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            content.push('\n');
        }
        content.push_str(part);
    }
    content
}

fn truncate_iter<'a>(
    mut items: impl DoubleEndedIterator<Item = (&'a str, usize, usize)>,
    from_end: bool,
    max_lines: usize,
    max_bytes: usize,
    use_content_len: bool,
) -> Truncation {
    let mut parts: Vec<&'a str> = Vec::new();
    let (mut output_bytes, mut raw_lines, mut raw_bytes) = (0usize, 0usize, 0usize);
    let (mut truncated_by, mut partial_line) = (TruncatedBy::Bytes, false);
    let mut trailing_repeat = None;
    while let Some((text, item_lines, item_bytes)) = if from_end { items.next_back() } else { items.next() } {
        if parts.len() >= max_lines {
            truncated_by = TruncatedBy::Lines;
            break;
        }
        let sep = usize::from(!parts.is_empty());
        if output_bytes + text.len() + sep > max_bytes {
            let avail = max_bytes.saturating_sub(output_bytes + sep);
            if parts.is_empty() || avail >= MIN_PARTIAL_LINE_FILL_BYTES {
                let partial = slice_partial(text, avail, from_end);
                if !partial.is_empty() {
                    parts.push(partial);
                    output_bytes += partial.len() + sep;
                    raw_lines += 1;
                    raw_bytes += partial.len();
                    partial_line = true;
                }
            }
            truncated_by = TruncatedBy::Bytes;
            break;
        }
        parts.push(text);
        trailing_repeat = (item_lines > 1).then_some((item_lines, item_bytes));
        output_bytes += text.len() + sep;
        raw_lines += item_lines;
        raw_bytes += item_bytes;
    }
    if from_end {
        // A repeat count alone tells the model nothing about the line it describes.
        if !partial_line && let Some((lines, bytes)) = trailing_repeat {
            parts.pop();
            raw_lines -= lines;
            raw_bytes -= bytes;
        }
        parts.reverse();
    }
    let output_lines = parts.len();
    let content = join_lines(&parts, output_bytes);
    Truncation {
        raw_lines: if use_content_len { output_lines } else { raw_lines },
        raw_bytes: if use_content_len { content.len() } else { raw_bytes },
        content,
        truncated_by,
        output_lines,
        partial_line,
    }
}

fn truncate_lines(content: &str, from_end: bool, max_lines: usize, max_bytes: usize) -> Truncation {
    truncate_iter(
        content.split_terminator('\n').map(|line| (line, 1, line.len())),
        from_end,
        max_lines,
        max_bytes,
        true,
    )
}

struct FoldedLine<'a> {
    text: Cow<'a, str>,
    raw_lines: usize,
    raw_bytes: usize,
}

fn flush_folded_run<'a>(out: &mut Vec<FoldedLine<'a>>, line: &'a str, run_len: usize, run_bytes: usize) {
    if run_len >= MIN_REPEAT_COLLAPSE {
        let first_bytes = (line.len() + 1).min(run_bytes);
        out.push(FoldedLine {
            text: Cow::Borrowed(line),
            raw_lines: 1,
            raw_bytes: first_bytes,
        });
        out.push(FoldedLine {
            text: Cow::Owned(format!("... (repeated {run_len} times)")),
            raw_lines: run_len - 1,
            raw_bytes: run_bytes.saturating_sub(first_bytes),
        });
    } else {
        let per_line = run_bytes / run_len.max(1);
        for i in 0..run_len {
            let raw_bytes = if i + 1 == run_len {
                run_bytes.saturating_sub(per_line * (run_len - 1))
            } else {
                per_line
            };
            out.push(FoldedLine {
                text: Cow::Borrowed(line),
                raw_lines: 1,
                raw_bytes,
            });
        }
    }
}

fn fold_command_lines<'a>(raw: &'a str) -> Vec<FoldedLine<'a>> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity((raw.len() / 64).min(512));
    let (mut prev, mut run_len, mut run_bytes) = (None::<&'a str>, 0usize, 0usize);
    let mut start = 0;
    let ends = memchr_iter(b'\n', raw.as_bytes()).map(|index| index + 1);
    for end in ends.chain((!raw.ends_with('\n')).then_some(raw.len())) {
        let raw_line = &raw[start..end];
        start = end;
        let cleaned = raw_line.strip_suffix('\n').unwrap_or(raw_line).trim_end_matches([' ', '\t']);
        if prev == Some(cleaned) {
            run_len += 1;
            run_bytes += raw_line.len();
        } else {
            if let Some(line) = prev.replace(cleaned) {
                flush_folded_run(&mut out, line, run_len, run_bytes);
            }
            run_len = 1;
            run_bytes = raw_line.len();
        }
    }
    if let Some(line) = prev {
        flush_folded_run(&mut out, line, run_len, run_bytes);
    }
    out
}

fn truncate_folded_lines(
    lines: &[FoldedLine<'_>],
    from_end: bool,
    max_lines: usize,
    max_bytes: usize,
) -> Truncation {
    truncate_iter(
        lines.iter().map(|line| (line.text.as_ref(), line.raw_lines, line.raw_bytes)),
        from_end,
        max_lines,
        max_bytes,
        false,
    )
}

pub(super) struct HeadBoundedOutput {
    pub(super) display: String,
    pub(super) spill_note: Option<String>,
    pub(super) spill_path: Option<String>,
}

pub(super) fn format_head_bounded_with_spill(content: &str, output_directory: &Path) -> HeadBoundedOutput {
    let total_lines = count_lines(content);
    if total_lines <= WEB_MAX_LINES && content.len() <= WEB_MAX_BYTES {
        return HeadBoundedOutput {
            display: content.to_string(),
            spill_note: None,
            spill_path: None,
        };
    }
    let head = truncate_lines(content, false, WEB_MAX_LINES, WEB_MAX_BYTES);
    if !head.partial_line && head.output_lines >= total_lines {
        return HeadBoundedOutput {
            display: head.content,
            spill_note: None,
            spill_path: None,
        };
    }
    let spill = spill_to_disk(content, output_directory);
    let mut display = String::with_capacity(head.content.len() + spill.note.len() + 144);
    let _ = match (head.partial_line, head.output_lines <= 1, head.truncated_by) {
        (true, true, _) => write!(
            display,
            "{}\n\n[Showing the first {} of output (line 1 of {total_lines}). Use read to inspect the full output.]\n\n{}",
            head.content,
            SizeDisplay(head.content.len() as u64, ""),
            spill.note,
        ),
        (true, false, _) => write!(
            display,
            "{}\n\n[Showing the first {} of output (lines 1-{} of {total_lines}, last line truncated). Use read to inspect the full output.]\n\n{}",
            head.content,
            SizeDisplay(head.content.len() as u64, ""),
            head.output_lines,
            spill.note,
        ),
        (false, _, TruncatedBy::Lines) => write!(
            display,
            "{}\n\n[Showing lines 1-{} of {total_lines}. Use read with offset={} to inspect the rest.]\n\n{}",
            head.content,
            head.output_lines,
            head.output_lines + 1,
            spill.note,
        ),
        (false, _, TruncatedBy::Bytes) => write!(
            display,
            "{}\n\n[Showing lines 1-{} of {total_lines} ({} limit). Use read with offset={} to inspect the rest.]\n\n{}",
            head.content,
            head.output_lines,
            SizeDisplay(WEB_MAX_BYTES as u64, ""),
            head.output_lines + 1,
            spill.note,
        ),
    };
    HeadBoundedOutput {
        display,
        spill_note: Some(spill.note),
        spill_path: spill.path,
    }
}

#[cfg(test)]
pub(crate) fn format_head_bounded(content: &str, output_directory: &Path) -> String {
    format_head_bounded_with_spill(content, output_directory).display
}

#[cfg(test)]
mod tests;
