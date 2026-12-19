use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use uuid::Uuid;

use crate::shared::FULL_OUTPUT_PREFIX;
use crate::tools::registry::{
    COMMAND_MAX_BYTES, COMMAND_MAX_LINES, COMMAND_MODEL_MAX_BYTES, COMMAND_MODEL_MAX_LINES, WEB_MAX_BYTES,
    WEB_MAX_LINES,
};

const FULL_OUTPUT_ERROR_PREFIX: &str = "Full output could not be saved: ";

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
const MAX_SPILL_BYTES: usize = 50 * 1024 * 1024;
const SPILL_TRUNCATED_MARKER: &str = "\n[Full output truncated at 50 MiB disk limit]\n";

pub(super) fn format_spill_note(path: Option<&str>, error: Option<&str>) -> Option<String> {
    if let Some(error) = error {
        Some(format!("{FULL_OUTPUT_ERROR_PREFIX}{error}"))
    } else {
        path.map(|path| format!("{FULL_OUTPUT_PREFIX}{path}"))
    }
}

pub(super) struct SpillOutcome {
    pub(super) note: String,
    pub(super) path: Option<String>,
}

fn spill_outcome(result: Result<&SpillWriter, &io::Error>) -> SpillOutcome {
    SpillOutcome {
        note: spill_note_from_result(result),
        path: result.ok().map(|spill| spill.path.to_string_lossy().into_owned()),
    }
}

fn spill_note_from_result(result: Result<&SpillWriter, &io::Error>) -> String {
    match result {
        Ok(spill) if spill.truncated => format!(
            "[Full output truncated at 50 MiB disk limit]\n{FULL_OUTPUT_PREFIX}{}",
            spill.path.display()
        ),
        Ok(spill) => format!("{FULL_OUTPUT_PREFIX}{}", spill.path.display()),
        Err(error) => format!("{FULL_OUTPUT_ERROR_PREFIX}{error}"),
    }
}

struct SpillWriter {
    path: PathBuf,
    file: io::BufWriter<std::fs::File>,
    written: usize,
    truncated: bool,
}

impl SpillWriter {
    fn create(root: &Path, initial: &str) -> io::Result<Self> {
        std::fs::create_dir_all(root)?;
        let path = root.join(format!("{}.log", Uuid::new_v4()));
        let file = io::BufWriter::with_capacity(16 * 1024, std::fs::File::create_new(&path)?);
        let mut writer = Self { path, file, written: 0, truncated: false };
        writer.write_bounded(initial)?;
        writer.flush()?;
        Ok(writer)
    }

    fn write_bounded(&mut self, text: &str) -> io::Result<()> {
        if self.truncated || text.is_empty() {
            return Ok(());
        }
        let remaining = MAX_SPILL_BYTES.saturating_sub(self.written);
        if text.len() <= remaining {
            self.file.write_all(text.as_bytes())?;
            self.written += text.len();
            return Ok(());
        }
        let end = text.floor_char_boundary(remaining);
        if end > 0 {
            self.file.write_all(&text.as_bytes()[..end])?;
            self.written += end;
        }
        self.file.write_all(SPILL_TRUNCATED_MARKER.as_bytes())?;
        self.file.flush()?;
        self.truncated = true;
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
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

    pub(crate) fn new(directory: PathBuf) -> Self {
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
                        || spill.written.saturating_add(text.len()) > MAX_SPILL_BYTES);
            }
            Some(Err(_)) => return false,
            None => {}
        }
        if self.total_bytes.saturating_add(text.len()) > COMMAND_MAX_BYTES {
            return true;
        }
        let incoming_lines = text.bytes().filter(|byte| *byte == b'\n').count();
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
        self.completed_lines += text.bytes().filter(|byte| *byte == b'\n').count();
        if !self.head_sealed {
            let remaining = COMMAND_HEAD_BYTES.saturating_sub(self.head.len());
            let mut end = text.floor_char_boundary(remaining);
            let mut hit_byte_cap = end < text.len();
            let mut hit_line_cap = false;
            for (idx, byte) in text.as_bytes()[..end].iter().enumerate() {
                if *byte == b'\n' {
                    self.head_newlines += 1;
                    if self.head_newlines >= COMMAND_HEAD_LINES {
                        end = idx + 1;
                        hit_line_cap = true;
                        hit_byte_cap = false;
                        break;
                    }
                }
            }
            self.head.push_str(&text[..end]);
            if hit_line_cap || hit_byte_cap {
                self.head_sealed = true;
                self.head_hit_byte_cap = hit_byte_cap;
            }
        }
        if let Some(Ok(spill)) = &mut self.spill
            && let Err(error) = spill.write_bounded(text)
        {
            self.spill = Some(Err(error));
        }
        self.tail.push_str(text);
        if self.spill.is_none() && self.is_truncated() {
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
        self.spill
            .as_ref()
            .and_then(|spill| spill.as_ref().ok().map(|spill| spill.path.to_string_lossy().into_owned()))
    }

    fn spill_error(&self) -> Option<String> {
        self.spill.as_ref().and_then(|spill| spill.as_ref().err().map(ToString::to_string))
    }

    pub(super) fn model_snapshot(&self) -> crate::session::CommandOutputSnapshot {
        let (text, _) = self.model_text();
        crate::session::CommandOutputSnapshot {
            text,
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
            text: model_content.clone(),
            total_bytes,
            full_output,
            file_error,
            incomplete,
        };
        FinishedCapture {
            display_content,
            display_spill_note,
            model_content,
            model_spill_note,
            model_snapshot,
        }
    }

    fn spill_note(&self) -> Option<String> {
        self.spill.as_ref().map(|spill| spill_note_from_result(spill.as_ref()))
    }

    fn head_truncation(&self) -> Truncation {
        if self.head_hit_byte_cap {
            if let Some(last_nl) = self.head.rfind('\n') {
                let complete = &self.head[..last_nl];
                let remaining = COMMAND_HEAD_BYTES.saturating_sub(complete.len() + 1);
                if remaining < MIN_PARTIAL_LINE_FILL_BYTES {
                    let output_lines = complete.bytes().filter(|byte| *byte == b'\n').count() + 1;
                    return Truncation {
                        content: complete.to_string(),
                        truncated_by: TruncatedBy::Bytes,
                        output_lines,
                        raw_lines: output_lines,
                        raw_bytes: complete.len(),
                        partial_line: false,
                    };
                }
            }
            let output_lines = count_lines(&self.head);
            return Truncation {
                content: self.head.clone(),
                truncated_by: TruncatedBy::Bytes,
                output_lines,
                raw_lines: output_lines,
                raw_bytes: self.head.len(),
                partial_line: true,
            };
        }
        truncate_lines(&self.head, false, COMMAND_HEAD_LINES, COMMAND_HEAD_BYTES)
    }

    fn model_head_truncation(&self) -> Truncation {
        if self.head_hit_byte_cap {
            if let Some(last_nl) = self.head.rfind('\n') {
                let complete_folded = fold_command_lines(&self.head[..=last_nl]);
                let complete_trunc = truncate_folded_lines(
                    &complete_folded,
                    false,
                    COMMAND_MODEL_HEAD_LINES,
                    COMMAND_MODEL_HEAD_BYTES,
                );
                let total_complete_lines: usize = complete_folded.iter().map(|line| line.raw_lines).sum();
                let remaining = COMMAND_MODEL_HEAD_BYTES.saturating_sub(
                    complete_trunc.content.len() + usize::from(!complete_trunc.content.is_empty()),
                );
                if last_nl + 1 == self.head.len()
                    || complete_trunc.output_lines >= COMMAND_MODEL_HEAD_LINES
                    || complete_trunc.raw_lines < total_complete_lines
                    || remaining < MIN_PARTIAL_LINE_FILL_BYTES
                {
                    return complete_trunc;
                }
                let mut folded = complete_folded;
                folded.extend(fold_command_lines(&self.head[last_nl + 1..]));
                let mut trunc =
                    truncate_folded_lines(&folded, false, COMMAND_MODEL_HEAD_LINES, COMMAND_MODEL_HEAD_BYTES);
                trunc.partial_line = true;
                return trunc;
            }
            let cut = self.head.floor_char_boundary(COMMAND_MODEL_HEAD_BYTES);
            let content = self.head[..cut].to_string();
            let len = content.len();
            let lines = usize::from(len > 0);
            return Truncation {
                content,
                truncated_by: TruncatedBy::Bytes,
                output_lines: lines,
                raw_lines: lines,
                raw_bytes: len,
                partial_line: true,
            };
        }
        let folded = fold_command_lines(&self.head);
        truncate_folded_lines(&folded, false, COMMAND_MODEL_HEAD_LINES, COMMAND_MODEL_HEAD_BYTES)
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
        let tail_slice = match self.tail.find('\n') {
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

fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1}KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1}MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn head_tail_marker(head: &Truncation, tail: &Truncation, total_bytes: u64, total_lines: usize) -> String {
    let omitted_bytes =
        total_bytes.saturating_sub(head.raw_bytes as u64).saturating_sub(tail.raw_bytes as u64);
    let omitted_lines = total_lines.saturating_sub(head.raw_lines + tail.raw_lines);
    if !head.partial_line && !tail.partial_line && omitted_lines > 0 {
        let tail_start = total_lines.saturating_sub(tail.raw_lines) + 1;
        format!(
            "[... {omitted_lines} lines ({}) omitted; showing lines 1-{} and {tail_start}-{total_lines} of {total_lines} ...]",
            format_size(omitted_bytes),
            head.raw_lines,
        )
    } else {
        format!(
            "[... {} omitted; showing first {} and last {} of {} ({total_lines} lines) ...]",
            format_size(omitted_bytes),
            format_size(head.content.len() as u64),
            format_size(tail.content.len() as u64),
            format_size(total_bytes),
        )
    }
}

fn format_head_tail_parts(
    head: &Truncation,
    tail: &Truncation,
    total_bytes: u64,
    total_lines: usize,
) -> String {
    let marker = head_tail_marker(head, tail, total_bytes, total_lines);
    format!("{}\n\n{marker}\n\n{}", head.content, tail.content)
}

pub(super) struct BoundedOutput {
    pub(super) content: String,
    pub(super) spill_path: Option<String>,
}

pub(super) fn format_head_tail_bounded(content: &str, output_directory: &Path) -> BoundedOutput {
    let total_lines = count_lines(content);
    if content.len() <= COMMAND_MAX_BYTES && total_lines <= COMMAND_MAX_LINES {
        return BoundedOutput {
            content: content.to_string(),
            spill_path: None,
        };
    }
    let body = format_head_tail_truncated(content, total_lines);
    let spill = spill_outcome(SpillWriter::create(output_directory, content).as_ref());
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

fn count_lines(content: &str) -> usize {
    if content.is_empty() {
        return 0;
    }
    let newlines = content.bytes().filter(|byte| *byte == b'\n').count();
    newlines + usize::from(!content.ends_with('\n'))
}

fn truncate_lines(content: &str, from_end: bool, max_lines: usize, max_bytes: usize) -> Truncation {
    let mut lines = content.split_terminator('\n');
    let mut output: Vec<Cow<'_, str>> = Vec::new();
    let mut output_bytes = 0usize;
    let mut truncated_by = TruncatedBy::Bytes;
    let mut partial_line = false;
    while let Some(line) = if from_end { lines.next_back() } else { lines.next() } {
        if output.len() >= max_lines {
            truncated_by = TruncatedBy::Lines;
            break;
        }
        let sep = usize::from(!output.is_empty());
        let line_bytes = line.len() + sep;
        if output_bytes + line_bytes > max_bytes {
            let avail = max_bytes.saturating_sub(output_bytes + sep);
            if output.is_empty() || avail >= MIN_PARTIAL_LINE_FILL_BYTES {
                let partial = if from_end {
                    truncate_string_to_bytes_from_end(line, avail)
                } else {
                    line[..line.floor_char_boundary(avail)].to_string()
                };
                if !partial.is_empty() {
                    output.push(Cow::Owned(partial));
                    partial_line = true;
                }
            }
            truncated_by = TruncatedBy::Bytes;
            break;
        }
        output.push(Cow::Borrowed(line));
        output_bytes += line_bytes;
    }
    if from_end {
        output.reverse();
    }
    let content = output.join("\n");
    let raw_bytes = content.len();
    Truncation {
        content,
        truncated_by,
        output_lines: output.len(),
        raw_lines: output.len(),
        raw_bytes,
        partial_line,
    }
}

fn truncate_string_to_bytes_from_end(line: &str, max_bytes: usize) -> String {
    if line.len() <= max_bytes {
        return line.to_string();
    }
    let start = line.ceil_char_boundary(line.len() - max_bytes);
    line[start..].to_string()
}

struct FoldedLine {
    text: String,
    raw_lines: usize,
    raw_bytes: usize,
}

fn fold_command_lines(raw: &str) -> Vec<FoldedLine> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<FoldedLine> = Vec::new();
    let mut prev: Option<String> = None;
    let mut run_len = 0usize;
    let mut run_bytes = 0usize;

    let flush_run =
        |out: &mut Vec<FoldedLine>, prev: &mut Option<String>, run_len: &mut usize, run_bytes: &mut usize| {
            if let Some(line) = prev.take() {
                if *run_len >= MIN_REPEAT_COLLAPSE {
                    let first_bytes = (line.len() + 1).min(*run_bytes);
                    out.push(FoldedLine {
                        text: line,
                        raw_lines: 1,
                        raw_bytes: first_bytes,
                    });
                    out.push(FoldedLine {
                        text: format!("... (repeated {} times)", *run_len),
                        raw_lines: *run_len - 1,
                        raw_bytes: run_bytes.saturating_sub(first_bytes),
                    });
                } else {
                    let per_line = (*run_bytes) / (*run_len).max(1);
                    for _ in 1..*run_len {
                        out.push(FoldedLine {
                            text: line.clone(),
                            raw_lines: 1,
                            raw_bytes: per_line,
                        });
                    }
                    let last_bytes = run_bytes.saturating_sub(per_line * (*run_len - 1));
                    out.push(FoldedLine {
                        text: line,
                        raw_lines: 1,
                        raw_bytes: last_bytes,
                    });
                }
                *run_len = 0;
                *run_bytes = 0;
            }
        };

    for raw_line in raw.split_inclusive('\n') {
        let line_bytes = raw_line.len();
        let cleaned = raw_line.strip_suffix('\n').unwrap_or(raw_line).trim_end_matches([' ', '\t']);
        if prev.as_deref() == Some(cleaned) {
            run_len += 1;
            run_bytes += line_bytes;
        } else {
            flush_run(&mut out, &mut prev, &mut run_len, &mut run_bytes);
            prev = Some(cleaned.to_owned());
            run_len = 1;
            run_bytes = line_bytes;
        }
    }
    flush_run(&mut out, &mut prev, &mut run_len, &mut run_bytes);
    out
}

fn truncate_folded_lines(
    lines: &[FoldedLine],
    from_end: bool,
    max_lines: usize,
    max_bytes: usize,
) -> Truncation {
    let mut iter = lines.iter();
    let mut output: Vec<Cow<'_, str>> = Vec::new();
    let mut output_bytes = 0usize;
    let mut raw_lines = 0usize;
    let mut raw_bytes = 0usize;
    let mut truncated_by = TruncatedBy::Bytes;
    let mut partial_line = false;
    while let Some(line) = if from_end { iter.next_back() } else { iter.next() } {
        if output.len() >= max_lines {
            truncated_by = TruncatedBy::Lines;
            break;
        }
        let sep = usize::from(!output.is_empty());
        let line_bytes = line.text.len() + sep;
        if output_bytes + line_bytes > max_bytes {
            let avail = max_bytes.saturating_sub(output_bytes + sep);
            if output.is_empty() || avail >= MIN_PARTIAL_LINE_FILL_BYTES {
                let partial = if from_end {
                    truncate_string_to_bytes_from_end(&line.text, avail)
                } else {
                    line.text[..line.text.floor_char_boundary(avail)].to_string()
                };
                if !partial.is_empty() {
                    let partial_len = partial.len();
                    output.push(Cow::Owned(partial));
                    raw_lines += 1;
                    raw_bytes += partial_len;
                    partial_line = true;
                }
            }
            truncated_by = TruncatedBy::Bytes;
            break;
        }
        output.push(Cow::Borrowed(&line.text));
        output_bytes += line_bytes;
        raw_lines += line.raw_lines;
        raw_bytes += line.raw_bytes;
    }
    if from_end {
        output.reverse();
    }
    let content = output.join("\n");
    Truncation {
        content,
        truncated_by,
        output_lines: output.len(),
        raw_lines,
        raw_bytes,
        partial_line,
    }
}

pub(super) fn spill_to_disk(content: &str, output_directory: &Path) -> SpillOutcome {
    spill_outcome(SpillWriter::create(output_directory, content).as_ref())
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
    let spill = spill_outcome(SpillWriter::create(output_directory, content).as_ref());
    let summary = if head.partial_line && head.output_lines <= 1 {
        format!(
            "[Showing the first {} of output (line 1 of {total_lines}). Use read to inspect the full output.]",
            format_size(head.content.len() as u64),
        )
    } else if head.partial_line {
        format!(
            "[Showing the first {} of output (lines 1-{} of {total_lines}, last line truncated). Use read to inspect the full output.]",
            format_size(head.content.len() as u64),
            head.output_lines,
        )
    } else if head.truncated_by == TruncatedBy::Lines {
        format!(
            "[Showing lines 1-{} of {total_lines}. Use read with offset={} to inspect the rest.]",
            head.output_lines,
            head.output_lines + 1,
        )
    } else {
        format!(
            "[Showing lines 1-{} of {total_lines} ({} limit). Use read with offset={} to inspect the rest.]",
            head.output_lines,
            format_size(WEB_MAX_BYTES as u64),
            head.output_lines + 1,
        )
    };
    let display = format!("{}\n\n{summary}\n\n{}", head.content, spill.note);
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
