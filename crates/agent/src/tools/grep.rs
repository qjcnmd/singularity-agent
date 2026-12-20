use std::borrow::Cow;
use std::fmt::Write as _;
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use grep_matcher::LineTerminator;
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{
    BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkContextKind, SinkMatch,
};
use ignore::WalkState;
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::glob::{
    CompiledGlob, SearchTarget, claim_slot, compile_glob, format_display_path, inspect_search_target,
    push_bounded_line, walk_files,
};
use super::registry::{ABORTED_MESSAGE, ToolExecution, error_result};
use protocol::BuiltinToolName;

const DEFAULT_GREP_LIMIT: usize = 100;
const MAX_GREP_LIMIT: usize = 500;
const MAX_GREP_CONTEXT: usize = 10;
const MAX_LINE_CHARS: usize = 240;
const GREP_MAX_BYTES: usize = 20 * 1024;
const MAX_COLLECT_FILES: usize = 10_000;
const MAX_SUMMARY_FILES: usize = 8;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GrepOutputMode {
    #[default]
    Content,
    FilesWithMatches,
    Count,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GrepArgs {
    pub(crate) pattern: String,
    pub(crate) path: Option<String>,
    pub(crate) glob: Option<String>,
    #[serde(default, deserialize_with = "super::registry::deserialize_null_default")]
    pub(crate) ignore_case: bool,
    #[serde(default, deserialize_with = "super::registry::deserialize_null_default")]
    pub(crate) literal: bool,
    #[serde(default, deserialize_with = "super::registry::deserialize_null_default")]
    pub(crate) output_mode: GrepOutputMode,
    pub(crate) context: Option<u64>,
    pub(crate) limit: Option<u64>,
}

impl GrepArgs {
    pub(crate) fn validate(self) -> Result<Self, ToolExecution> {
        if self.pattern.is_empty() {
            return Err(error_result("invalid tool arguments: pattern must not be empty"));
        }
        if self.limit == Some(0) {
            return Err(error_result("invalid tool arguments: limit must be at least 1"));
        }
        Ok(self)
    }
}

pub(crate) fn spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: BuiltinToolName::Grep.as_str().to_string(),
        description: format!(
            "Search file contents (regex or literal), respecting .gitignore and skipping binary/hidden files (e.g. .github/) unless targeted. Capped at {DEFAULT_GREP_LIMIT} results (max {MAX_GREP_LIMIT}) and {}KB.",
            GREP_MAX_BYTES / 1024
        ),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Regex (supports '\\n') or literal text" },
                "path": { "type": "string", "description": "File or dir (default workspace root)" },
                "glob": { "type": "string", "description": "File filter glob (e.g. '*.rs')" },
                "ignore_case": { "type": "boolean", "description": "Case-insensitive (default false)" },
                "literal": { "type": "boolean", "description": "Literal string match (default false)" },
                "output_mode": {
                    "type": "string",
                    "enum": ["content", "files_with_matches", "count"],
                    "description": "Default 'content'"
                },
                "context": { "type": "integer", "minimum": 0, "maximum": MAX_GREP_CONTEXT, "description": format!("Context lines (0-{MAX_GREP_CONTEXT})") },
                "limit": { "type": "integer", "minimum": 1, "maximum": MAX_GREP_LIMIT, "description": format!("Max matches/files (default {DEFAULT_GREP_LIMIT})") }
            },
            "required": ["pattern"],
            "additionalProperties": false
        }),
    }
}

pub(crate) fn execute(args: &GrepArgs, cwd: &Path, signal: &CancellationToken) -> ToolExecution {
    if signal.is_cancelled() {
        return error_result(ABORTED_MESSAGE);
    }
    let matcher = match build_matcher(args) {
        Ok(built) => built,
        Err(error) => return error_result(format!("Invalid regex pattern: {error}")),
    };
    let file_glob = match args.glob.as_deref().map(str::trim).filter(|g| !g.is_empty()) {
        Some(raw) => match compile_glob(raw) {
            Ok(compiled) => Some(compiled),
            Err(error) => return error,
        },
        None => None,
    };
    let context_lines = if args.output_mode == GrepOutputMode::Content {
        args.context
            .map_or(0, |value| usize::try_from(value).unwrap_or(MAX_GREP_CONTEXT).min(MAX_GREP_CONTEXT))
    } else {
        0
    };
    let limit = args.limit.map_or(DEFAULT_GREP_LIMIT, |value| {
        usize::try_from(value).unwrap_or(MAX_GREP_LIMIT).clamp(1, MAX_GREP_LIMIT)
    });

    let (search_path, metadata) = match inspect_search_target(args.path.as_deref(), cwd) {
        Ok(SearchTarget::Skip) => return ToolExecution::text("No matches found."),
        Ok(SearchTarget::Ready(path, metadata)) => (path, metadata),
        Err(error) => return error,
    };

    let opts = FileSearchOpts {
        matcher: &matcher,
        mode: args.output_mode,
        context_lines,
        match_limit: limit,
        signal,
    };
    let mut scanned = match scan_target(args, &search_path, &metadata, file_glob.as_ref(), &opts, cwd) {
        Ok(scanned) => scanned,
        Err(error) => return error,
    };
    if signal.is_cancelled() {
        return error_result(ABORTED_MESSAGE);
    }
    if scanned.hits.is_empty() {
        return empty_scan_result(&scanned);
    }

    scanned.hits.sort_by(|left, right| left.display.cmp(&right.display));
    let mut rendered = render_hits(&scanned.hits, args.output_mode, context_lines, limit);
    append_result_notes(&mut rendered, &scanned, args.output_mode, limit);
    ToolExecution::text(rendered.output)
}

struct ScanOutcome {
    hits: Vec<FileHit>,
    read_errors: usize,
    first_read_error: Option<(String, String)>,
    skipped_large: usize,
    stopped_early: bool,
}

fn scan_target(
    args: &GrepArgs,
    search_path: &Path,
    metadata: &std::fs::Metadata,
    file_glob: Option<&CompiledGlob>,
    opts: &FileSearchOpts<'_>,
    cwd: &Path,
) -> Result<ScanOutcome, ToolExecution> {
    if metadata.is_file() {
        return scan_single_target(args, search_path, opts, cwd);
    }
    if !metadata.is_dir() {
        let shown = args.path.as_deref().unwrap_or(".");
        return Err(error_result(format!("Path is neither a file nor a directory: {shown}")));
    }
    struct LocalCollected<'a> {
        shared: &'a Mutex<CollectedSearch>,
        buf: CollectedSearch,
    }
    impl Drop for LocalCollected<'_> {
        fn drop(&mut self) {
            if self.buf.hits.is_empty() && self.buf.skipped_large == 0 && self.buf.read_errors == 0 {
                return;
            }
            let mut collected = self.shared.lock().expect("grep results mutex poisoned");
            collected.hits.append(&mut self.buf.hits);
            collected.skipped_large += self.buf.skipped_large;
            collected.read_errors += self.buf.read_errors;
            if collected.first_read_error.is_none() {
                collected.first_read_error = self.buf.first_read_error.take();
            }
        }
    }

    let shared = Mutex::new(CollectedSearch::default());
    let matched_files = AtomicUsize::new(0);
    let stop_flag = AtomicBool::new(false);
    let (shared_ref, matched_ref, stop_ref) = (&shared, &matched_files, &stop_flag);
    walk_files(search_path, file_glob, opts.signal, stop_ref, || {
        let mut searcher = build_searcher(opts.context_lines);
        let mut local = LocalCollected {
            shared: shared_ref,
            buf: CollectedSearch::default(),
        };
        move |entry: &ignore::DirEntry| {
            match search_single_file(&mut searcher, opts, entry.path(), cwd) {
                Ok(SingleFileSearch::Hit(hit)) => {
                    if !claim_slot(matched_ref, stop_ref, MAX_COLLECT_FILES) {
                        return WalkState::Quit;
                    }
                    local.buf.hits.push(hit);
                    if stop_ref.load(Ordering::Relaxed) {
                        return WalkState::Quit;
                    }
                }
                Ok(SingleFileSearch::NoMatch) => {}
                Ok(SingleFileSearch::SkippedLarge) => {
                    local.buf.skipped_large += 1;
                }
                Err(error) => {
                    if opts.signal.is_cancelled() {
                        return WalkState::Quit;
                    }
                    local.buf.read_errors += 1;
                    if local.buf.first_read_error.is_none() {
                        local.buf.first_read_error =
                            Some((format_display_path(entry.path(), cwd), error.to_string()));
                    }
                }
            }
            WalkState::Continue
        }
    });
    if opts.signal.is_cancelled() {
        return Err(error_result(ABORTED_MESSAGE));
    }
    let collected = shared.into_inner().expect("grep results mutex poisoned");
    Ok(ScanOutcome {
        hits: collected.hits,
        read_errors: collected.read_errors,
        first_read_error: collected.first_read_error,
        skipped_large: collected.skipped_large,
        stopped_early: stop_flag.load(Ordering::Relaxed),
    })
}

fn scan_single_target(
    args: &GrepArgs,
    search_path: &Path,
    opts: &FileSearchOpts<'_>,
    cwd: &Path,
) -> Result<ScanOutcome, ToolExecution> {
    let mut searcher = build_searcher(opts.context_lines);
    let mut hits = Vec::new();
    let shown = || {
        args.path
            .as_deref()
            .map_or_else(|| Cow::Owned(format_display_path(search_path, cwd)), Cow::Borrowed)
    };
    match search_single_file(&mut searcher, opts, search_path, cwd) {
        Ok(SingleFileSearch::Hit(hit)) => hits.push(hit),
        Ok(SingleFileSearch::NoMatch) => {}
        Ok(SingleFileSearch::SkippedLarge) => {
            return Err(error_result(format!(
                "Could not search file: {}. file exceeds 32 MiB search limit",
                shown()
            )));
        }
        Err(error) => {
            if opts.signal.is_cancelled() {
                return Err(error_result(ABORTED_MESSAGE));
            }
            return Err(error_result(format!("Could not search file: {}. {error}", shown())));
        }
    }
    Ok(ScanOutcome {
        hits,
        read_errors: 0,
        first_read_error: None,
        skipped_large: 0,
        stopped_early: false,
    })
}

fn empty_scan_result(scanned: &ScanOutcome) -> ToolExecution {
    if let Some((path, err)) = &scanned.first_read_error {
        return error_result(format!("Could not search file: {path}. {err}"));
    }
    if scanned.skipped_large > 0 {
        return ToolExecution::text(format!(
            "No matches found.\n\n[Note: skipped {} file(s) exceeding 32 MiB search limit]",
            scanned.skipped_large
        ));
    }
    ToolExecution::text("No matches found.")
}

struct RenderedHits {
    output: String,
    emitted_units: usize,
    hit_match_limit: bool,
    hit_byte_limit: bool,
    remaining_files: Vec<(String, usize, bool)>,
}

fn push_remaining_files(
    remaining_files: &mut Vec<(String, usize, bool)>,
    hits: &[FileHit],
    mode: GrepOutputMode,
) {
    for rest in hits {
        let (count, capped) = match mode {
            GrepOutputMode::FilesWithMatches => (1, false),
            GrepOutputMode::Count => (rest.match_count, false),
            GrepOutputMode::Content => (rest.match_count, rest.hit_limit || rest.hit_byte_limit),
        };
        remaining_files.push((rest.display.clone(), count, capped));
    }
}

fn render_hits(
    file_hits: &[FileHit],
    mode: GrepOutputMode,
    context_lines: usize,
    limit: usize,
) -> RenderedHits {
    let mut rendered = RenderedHits {
        output: String::new(),
        emitted_units: 0,
        hit_match_limit: false,
        hit_byte_limit: false,
        remaining_files: Vec::new(),
    };

    for (file_idx, hit) in file_hits.iter().enumerate() {
        if rendered.emitted_units >= limit {
            rendered.hit_match_limit = true;
            push_remaining_files(&mut rendered.remaining_files, &file_hits[file_idx..], mode);
            break;
        }
        let stopped = match mode {
            GrepOutputMode::FilesWithMatches => {
                render_single_line_hit(&hit.display, file_hits, file_idx, mode, &mut rendered)
            }
            GrepOutputMode::Count => {
                let line = format!("{}:{}", hit.display, hit.match_count);
                render_single_line_hit(&line, file_hits, file_idx, mode, &mut rendered)
            }
            GrepOutputMode::Content => {
                render_content_hit(hit, &file_hits[file_idx + 1..], context_lines, limit, &mut rendered)
            }
        };
        if stopped {
            break;
        }
    }
    rendered
}

fn render_single_line_hit(
    line: &str,
    file_hits: &[FileHit],
    file_idx: usize,
    mode: GrepOutputMode,
    rendered: &mut RenderedHits,
) -> bool {
    if !push_bounded_line(&mut rendered.output, line, GREP_MAX_BYTES) {
        rendered.hit_byte_limit = true;
        push_remaining_files(&mut rendered.remaining_files, &file_hits[file_idx..], mode);
        return true;
    }
    rendered.emitted_units += 1;
    false
}

fn render_content_hit(
    hit: &FileHit,
    trailing_hits: &[FileHit],
    context_lines: usize,
    limit: usize,
    rendered: &mut RenderedHits,
) -> bool {
    let saved_len = rendered.output.len();
    let header = format!("{}:", hit.display);
    if !push_bounded_line(&mut rendered.output, &header, GREP_MAX_BYTES) {
        rendered.hit_byte_limit = true;
        rendered.remaining_files.push((
            hit.display.clone(),
            hit.match_count,
            hit.hit_limit || hit.hit_byte_limit,
        ));
        push_remaining_files(&mut rendered.remaining_files, trailing_hits, GrepOutputMode::Content);
        return true;
    }
    let mut file_hit_limit = false;
    let mut remaining_after = 0usize;
    let mut emitted_in_file = 0usize;
    for entry in &hit.entries {
        if file_hit_limit {
            if !entry.is_after_context || remaining_after == 0 {
                break;
            }
            if !push_bounded_line(&mut rendered.output, &entry.text, GREP_MAX_BYTES) {
                rendered.hit_byte_limit = true;
                break;
            }
            remaining_after -= 1;
            continue;
        }
        if !push_bounded_line(&mut rendered.output, &entry.text, GREP_MAX_BYTES) {
            rendered.hit_byte_limit = true;
            break;
        }
        if entry.is_match {
            rendered.emitted_units += 1;
            emitted_in_file += 1;
            if rendered.emitted_units >= limit {
                rendered.hit_match_limit = true;
                file_hit_limit = true;
                remaining_after = context_lines;
                if context_lines == 0 {
                    break;
                }
            }
        }
    }
    if !rendered.hit_match_limit && hit.hit_byte_limit {
        rendered.hit_byte_limit = true;
    }
    if rendered.hit_byte_limit && emitted_in_file == 0 {
        rendered.output.truncate(saved_len);
    }
    let (hit_byte_limit, hit_match_limit) = (rendered.hit_byte_limit, rendered.hit_match_limit);
    if hit_byte_limit || hit_match_limit {
        let unemitted = hit.match_count.saturating_sub(emitted_in_file);
        if unemitted > 0 || hit.hit_limit || hit.hit_byte_limit {
            rendered.remaining_files.push((
                hit.display.clone(),
                unemitted,
                hit.hit_limit || hit.hit_byte_limit,
            ));
        }
        push_remaining_files(&mut rendered.remaining_files, trailing_hits, GrepOutputMode::Content);
        return true;
    }
    false
}

fn append_result_notes(
    rendered: &mut RenderedHits,
    scanned: &ScanOutcome,
    mode: GrepOutputMode,
    limit: usize,
) {
    let remaining_summary = format_remaining_summary(&rendered.remaining_files, mode);
    let output = &mut rendered.output;
    if rendered.hit_byte_limit {
        let _ = write!(
            output,
            "\n\n[Output truncated at {}KB after {} matches.{remaining_summary} Narrow the path or glob filter.]",
            GREP_MAX_BYTES / 1024,
            rendered.emitted_units
        );
    } else if rendered.hit_match_limit {
        let _ = write!(
            output,
            "\n\n[Stopped at match limit ({limit}).{remaining_summary} Narrow the path or glob filter, or increase limit.]"
        );
    }
    if scanned.stopped_early {
        let _ = write!(
            output,
            "\n\n[Stopped scanning after {MAX_COLLECT_FILES} matching files; results may be incomplete. Narrow the path or glob filter.]"
        );
    }
    if let Some((path, err)) = &scanned.first_read_error {
        let _ = write!(
            output,
            "\n\n[Note: skipped {} unreadable file(s); first: {path}: {err}]",
            scanned.read_errors
        );
    }
    if scanned.skipped_large > 0 {
        let _ = write!(
            output,
            "\n\n[Note: skipped {} file(s) exceeding 32 MiB search limit]",
            scanned.skipped_large
        );
    }
}

/// `\s` and negated classes never cross a newline; a pattern that spells out a newline is built without that restriction.
fn build_matcher(args: &GrepArgs) -> Result<grep_regex::RegexMatcher, grep_regex::Error> {
    let mut builder = RegexMatcherBuilder::new();
    builder
        .case_insensitive(args.ignore_case)
        .fixed_strings(args.literal)
        .multi_line(true)
        .crlf(true);
    match builder.build(&args.pattern) {
        Err(error) if matches!(error.kind(), grep_regex::ErrorKind::NotAllowed(_)) => {
            builder.line_terminator(None).build(&args.pattern)
        }
        built => built,
    }
}

const MAX_SEARCH_FILE_BYTES: u64 = 32 * 1024 * 1024;
const SEARCHER_HEAP_LIMIT_BYTES: usize = 16 * 1024 * 1024;

fn build_searcher(context_lines: usize) -> Searcher {
    SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .heap_limit(Some(SEARCHER_HEAP_LIMIT_BYTES))
        .line_number(true)
        .line_terminator(LineTerminator::crlf())
        .multi_line(true)
        .before_context(context_lines)
        .after_context(context_lines)
        .build()
}

struct ContentEntry {
    text: String,
    is_match: bool,
    is_after_context: bool,
}

struct FileHit {
    display: String,
    match_count: usize,
    entries: Vec<ContentEntry>,
    hit_limit: bool,
    hit_byte_limit: bool,
}

fn format_remaining_summary(remaining: &[(String, usize, bool)], mode: GrepOutputMode) -> String {
    if remaining.is_empty() {
        return String::new();
    }
    let mut out = String::from(" Remaining: ");
    for (idx, (path, count, more)) in remaining.iter().take(MAX_SUMMARY_FILES).enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        if mode == GrepOutputMode::FilesWithMatches {
            out.push_str(path);
        } else if *more {
            if *count > 0 {
                let _ = write!(out, "{path} ({count}+)");
            } else {
                let _ = write!(out, "{path} (+)");
            }
        } else {
            let _ = write!(out, "{path} ({count})");
        }
    }
    let extra = remaining.len().saturating_sub(MAX_SUMMARY_FILES);
    if extra > 0 {
        let _ = write!(out, ", +{extra} more files.");
    } else {
        out.push('.');
    }
    out
}

#[derive(Default)]
struct CollectedSearch {
    hits: Vec<FileHit>,
    read_errors: usize,
    first_read_error: Option<(String, String)>,
    skipped_large: usize,
}

enum SingleFileSearch {
    Hit(FileHit),
    NoMatch,
    SkippedLarge,
}

struct FileSearchOpts<'a> {
    matcher: &'a grep_regex::RegexMatcher,
    mode: GrepOutputMode,
    context_lines: usize,
    match_limit: usize,
    signal: &'a CancellationToken,
}

struct CancellableReader<'a, R> {
    inner: R,
    signal: &'a CancellationToken,
}

impl<R: io::Read> io::Read for CancellableReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.signal.is_cancelled() {
            return Err(io::Error::other(ABORTED_MESSAGE));
        }
        self.inner.read(buf)
    }
}

fn search_single_file(
    searcher: &mut Searcher,
    opts: &FileSearchOpts<'_>,
    path: &Path,
    cwd: &Path,
) -> io::Result<SingleFileSearch> {
    if opts.signal.is_cancelled() {
        return Err(io::Error::other(ABORTED_MESSAGE));
    }
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() > MAX_SEARCH_FILE_BYTES {
        return Ok(SingleFileSearch::SkippedLarge);
    }
    let mut sink = FileSink {
        opts,
        entries: Vec::new(),
        bytes: 0,
        match_count: 0,
        hit_limit: false,
        hit_byte_limit: false,
        remaining_after: 0,
    };
    searcher.search_reader(
        opts.matcher,
        CancellableReader { inner: file, signal: opts.signal },
        &mut sink,
    )?;
    if sink.match_count == 0 && !sink.hit_byte_limit {
        return Ok(SingleFileSearch::NoMatch);
    }
    Ok(SingleFileSearch::Hit(FileHit {
        display: format_display_path(path, cwd),
        match_count: sink.match_count,
        entries: sink.entries,
        hit_limit: sink.hit_limit,
        hit_byte_limit: sink.hit_byte_limit,
    }))
}

struct FileSink<'a> {
    opts: &'a FileSearchOpts<'a>,
    entries: Vec<ContentEntry>,
    bytes: usize,
    match_count: usize,
    hit_limit: bool,
    hit_byte_limit: bool,
    remaining_after: usize,
}

impl FileSink<'_> {
    fn push_entry(&mut self, text: String, is_match: bool, is_after_context: bool) -> bool {
        let extra = text.len() + usize::from(!self.entries.is_empty());
        if self.bytes + extra > GREP_MAX_BYTES {
            self.hit_byte_limit = true;
            return false;
        }
        self.bytes += extra;
        self.entries.push(ContentEntry { text, is_match, is_after_context });
        true
    }
}

impl Sink for FileSink<'_> {
    type Error = io::Error;

    fn matched(&mut self, _searcher: &Searcher, mat: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        if self.opts.signal.is_cancelled() {
            return Ok(false);
        }
        let raw = mat.bytes().strip_suffix(b"\n").unwrap_or(mat.bytes());
        match self.opts.mode {
            GrepOutputMode::FilesWithMatches => {
                self.match_count = 1;
                return Ok(false);
            }
            GrepOutputMode::Count => {
                self.match_count += raw.split(|byte| *byte == b'\n').count();
                return Ok(true);
            }
            GrepOutputMode::Content => {}
        }
        if self.hit_limit {
            return Ok(false);
        }
        let start_line = mat.line_number().unwrap_or(0);
        for (offset, segment) in raw.split(|byte| *byte == b'\n').enumerate() {
            let line_no = start_line.saturating_add(offset as u64);
            let mut formatted = String::with_capacity(segment.len().min(MAX_LINE_CHARS * 4) + 24);
            let _ = write!(formatted, "  {line_no}: ");
            write_line_bytes(&mut formatted, segment, Some(self.opts.matcher));
            if !self.push_entry(formatted, true, false) {
                return Ok(false);
            }
            self.match_count += 1;
            if self.match_count >= self.opts.match_limit {
                self.hit_limit = true;
                self.remaining_after = self.opts.context_lines;
                return Ok(self.opts.context_lines > 0);
            }
        }
        Ok(true)
    }

    fn context(&mut self, _searcher: &Searcher, ctx: &SinkContext<'_>) -> Result<bool, Self::Error> {
        if self.opts.signal.is_cancelled() || self.opts.mode != GrepOutputMode::Content {
            return Ok(false);
        }
        let is_after = *ctx.kind() == SinkContextKind::After;
        if self.hit_limit && (!is_after || self.remaining_after == 0) {
            return Ok(false);
        }
        let bytes = ctx.bytes();
        let mut formatted = String::with_capacity(bytes.len().min(MAX_LINE_CHARS * 4) + 24);
        let _ = write!(formatted, "  {}- ", ctx.line_number().unwrap_or(0));
        write_line_bytes(&mut formatted, bytes, None);
        if !self.push_entry(formatted, false, is_after) {
            return Ok(false);
        }
        if self.hit_limit {
            self.remaining_after -= 1;
            return Ok(self.remaining_after > 0);
        }
        Ok(true)
    }

    fn context_break(&mut self, _searcher: &Searcher) -> Result<bool, Self::Error> {
        if self.opts.signal.is_cancelled() || self.opts.mode != GrepOutputMode::Content || self.hit_limit {
            return Ok(false);
        }
        Ok(self.opts.context_lines == 0
            || self.entries.is_empty()
            || self.push_entry("--".to_owned(), false, false))
    }
}

fn char_count_and_slice(text: &str, start_c: usize, end_c: usize) -> (usize, usize, usize) {
    let (mut start_b, mut end_b, mut count) = (0usize, text.len(), 0usize);
    for (bi, _) in text.char_indices() {
        if count == start_c {
            start_b = bi;
        }
        if count == end_c {
            end_b = bi;
        }
        count += 1;
    }
    (count, start_b, end_b)
}

fn write_line_bytes(out: &mut String, raw: &[u8], matcher: Option<&grep_regex::RegexMatcher>) {
    let stripped = raw.strip_suffix(b"\n").unwrap_or(raw);
    let stripped = stripped.strip_suffix(b"\r").unwrap_or(stripped);
    let text = String::from_utf8_lossy(stripped);
    if text.len() <= MAX_LINE_CHARS {
        out.push_str(&text);
        return;
    }
    let Some(matcher) = matcher else {
        let (char_count, _, byte_idx) = char_count_and_slice(&text, 0, MAX_LINE_CHARS);
        if char_count <= MAX_LINE_CHARS {
            out.push_str(&text);
        } else {
            let _ = write!(out, "{}... [clipped, {char_count} chars total]", &text[..byte_idx]);
        }
        return;
    };
    let match_bounds = grep_matcher::Matcher::find(matcher, text.as_bytes()).ok().flatten().map(|m| {
        (
            text.floor_char_boundary(m.start().min(text.len())),
            text.floor_char_boundary(m.end().min(text.len())),
        )
    });
    let (mut char_count, mut start_c_raw, mut end_c_raw) = (0usize, 0usize, 0usize);
    for (bi, _) in text.char_indices() {
        if let Some((ms, me)) = match_bounds {
            if bi < ms {
                start_c_raw += 1;
            }
            if bi < me {
                end_c_raw += 1;
            }
        }
        char_count += 1;
    }
    if char_count <= MAX_LINE_CHARS {
        out.push_str(&text);
        return;
    }
    let match_char_mid = match_bounds.map_or(0, |_| start_c_raw.saturating_add(end_c_raw) / 2);
    let start_c = match_char_mid
        .saturating_sub(MAX_LINE_CHARS / 2)
        .min(char_count.saturating_sub(MAX_LINE_CHARS));
    let end_c = (start_c + MAX_LINE_CHARS).min(char_count);
    let (_, start_b, end_b) = char_count_and_slice(&text, start_c, end_c);
    let (lead, trail) = (if start_c > 0 { "..." } else { "" }, if end_c < char_count { "..." } else { "" });
    let _ = write!(out, "{lead}{}{trail} [clipped, {char_count} chars total]", &text[start_b..end_b]);
}
