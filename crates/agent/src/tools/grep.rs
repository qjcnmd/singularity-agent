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
    CompiledGlob, SearchTarget, WalkOptions, claim_slot, compile_glob, format_display_path,
    inspect_search_target, push_bounded_line, walk_files,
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
const MAX_SEARCH_FILE_BYTES: u64 = 32 * 1024 * 1024;
const SEARCHER_HEAP_LIMIT_BYTES: usize = 16 * 1024 * 1024;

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
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat JSON tool schema DTO with deny_unknown_fields"
)]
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
    #[serde(default, deserialize_with = "super::registry::deserialize_null_default")]
    pub(crate) include_ignored: bool,
    #[serde(default, deserialize_with = "super::registry::deserialize_null_default")]
    pub(crate) include_hidden: bool,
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
            "Search file contents (regex or literal), respecting .gitignore and skipping binary/hidden files unless targeted. Capped at {DEFAULT_GREP_LIMIT} results (max {MAX_GREP_LIMIT}) and {}KB.",
            GREP_MAX_BYTES / 1024
        ),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Regex (supports '\\n') or literal text" },
                "path": { "type": "string", "description": "File or dir (default workspace root)" },
                "glob": { "type": "string", "description": "File filter glob (e.g. '*.rs')" },
                "ignore_case": { "type": "boolean", "default": false, "description": "Case-insensitive" },
                "literal": { "type": "boolean", "default": false, "description": "Literal string match" },
                "output_mode": {
                    "type": "string",
                    "enum": ["content", "files_with_matches", "count"],
                    "default": "content"
                },
                "context": { "type": "integer", "minimum": 0, "maximum": MAX_GREP_CONTEXT, "description": "Context lines" },
                "limit": { "type": "integer", "minimum": 1, "maximum": MAX_GREP_LIMIT, "default": DEFAULT_GREP_LIMIT, "description": "Max matches/files" },
                "include_ignored": { "type": "boolean", "default": false, "description": "Include gitignored files" },
                "include_hidden": { "type": "boolean", "default": false, "description": "Include hidden files/dirs" }
            },
            "required": ["pattern"],
            "additionalProperties": false
        }),
    }
}

pub(crate) fn execute(args: &GrepArgs, cwd: &Path, signal: &CancellationToken) -> ToolExecution {
    execute_inner(args, cwd, signal).unwrap_or_else(|exec| exec)
}

fn execute_inner(
    args: &GrepArgs,
    cwd: &Path,
    signal: &CancellationToken,
) -> Result<ToolExecution, ToolExecution> {
    if signal.is_cancelled() {
        return Err(error_result(ABORTED_MESSAGE));
    }
    let matcher =
        build_matcher(args).map_err(|error| error_result(format!("Invalid regex pattern: {error}")))?;
    let file_glob = args
        .glob
        .as_deref()
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .map(compile_glob)
        .transpose()?;
    let context_lines = if args.output_mode == GrepOutputMode::Content {
        args.context
            .map_or(0, |v| usize::try_from(v).unwrap_or(MAX_GREP_CONTEXT).min(MAX_GREP_CONTEXT))
    } else {
        0
    };
    let limit = args.limit.map_or(DEFAULT_GREP_LIMIT, |v| {
        usize::try_from(v).unwrap_or(MAX_GREP_LIMIT).clamp(1, MAX_GREP_LIMIT)
    });
    let SearchTarget::Ready(search_path, metadata) = inspect_search_target(args.path.as_deref(), cwd)? else {
        return Ok(ToolExecution::text("No matches found."));
    };
    let opts = FileSearchOpts {
        matcher: &matcher,
        mode: args.output_mode,
        context_lines,
        match_limit: limit,
        signal,
    };
    let mut scanned = scan_target(args, &search_path, &metadata, file_glob.as_ref(), &opts, cwd)?;
    if signal.is_cancelled() {
        return Err(error_result(ABORTED_MESSAGE));
    }
    if scanned.hits.is_empty() {
        return Ok(empty_scan_result(&scanned));
    }
    scanned.hits.sort_by(|left, right| left.display.cmp(&right.display));
    let mut rendered = render_hits(&scanned.hits, args.output_mode, context_lines, limit);
    append_result_notes(&mut rendered, &scanned, args.output_mode, limit);
    Ok(ToolExecution::text(rendered.output))
}

#[derive(Default)]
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
        shared: &'a Mutex<ScanOutcome>,
        buf: ScanOutcome,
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
            collected.first_read_error =
                collected.first_read_error.take().or_else(|| self.buf.first_read_error.take());
        }
    }

    let shared = Mutex::new(ScanOutcome::default());
    let matched_files = AtomicUsize::new(0);
    let stop_flag = AtomicBool::new(false);
    let (shared_ref, matched_ref, stop_ref) = (&shared, &matched_files, &stop_flag);
    let walk_options = WalkOptions {
        include_ignored: args.include_ignored,
        include_hidden: args.include_hidden,
    };
    walk_files(search_path, file_glob, walk_options, opts.signal, stop_ref, || {
        let mut searcher = build_searcher(opts.context_lines);
        let mut local = LocalCollected {
            shared: shared_ref,
            buf: ScanOutcome::default(),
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
                Ok(SingleFileSearch::SkippedLarge) => local.buf.skipped_large += 1,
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
    let mut collected = shared.into_inner().expect("grep results mutex poisoned");
    collected.stopped_early = stop_flag.load(Ordering::Relaxed);
    Ok(collected)
}

fn scan_single_target(
    args: &GrepArgs,
    search_path: &Path,
    opts: &FileSearchOpts<'_>,
    cwd: &Path,
) -> Result<ScanOutcome, ToolExecution> {
    let mut searcher = build_searcher(opts.context_lines);
    let mut outcome = ScanOutcome::default();
    let shown = args
        .path
        .as_deref()
        .map_or_else(|| Cow::Owned(format_display_path(search_path, cwd)), Cow::Borrowed);
    match search_single_file(&mut searcher, opts, search_path, cwd) {
        Ok(SingleFileSearch::Hit(hit)) => outcome.hits.push(hit),
        Ok(SingleFileSearch::NoMatch) => {}
        Ok(SingleFileSearch::SkippedLarge) => {
            return Err(error_result(format!(
                "Could not search file: {shown}. file exceeds 32 MiB search limit"
            )));
        }
        Err(error) if opts.signal.is_cancelled() => {
            let _ = error;
            return Err(error_result(ABORTED_MESSAGE));
        }
        Err(error) => return Err(error_result(format!("Could not search file: {shown}. {error}"))),
    }
    Ok(outcome)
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
            GrepOutputMode::FilesWithMatches | GrepOutputMode::Count => {
                let line = if mode == GrepOutputMode::Count {
                    Cow::Owned(format!("{}:{}", hit.display, hit.match_count))
                } else {
                    Cow::Borrowed(hit.display.as_str())
                };
                if !push_bounded_line(&mut rendered.output, &line, GREP_MAX_BYTES) {
                    rendered.hit_byte_limit = true;
                    push_remaining_files(&mut rendered.remaining_files, &file_hits[file_idx..], mode);
                    true
                } else {
                    rendered.emitted_units += 1;
                    false
                }
            }
            GrepOutputMode::Content => {
                render_content_hit(&file_hits[file_idx..], context_lines, limit, &mut rendered)
            }
        };
        if stopped {
            break;
        }
    }
    rendered
}

fn render_content_hit(
    hits: &[FileHit],
    context_lines: usize,
    limit: usize,
    rendered: &mut RenderedHits,
) -> bool {
    let (hit, trailing_hits) = (&hits[0], &hits[1..]);
    let saved_len = rendered.output.len();
    let header_sep = usize::from(saved_len > 0);
    if saved_len + header_sep + hit.display.len() + 1 > GREP_MAX_BYTES {
        rendered.hit_byte_limit = true;
        push_remaining_files(&mut rendered.remaining_files, hits, GrepOutputMode::Content);
        return true;
    }
    if header_sep > 0 {
        rendered.output.push('\n');
    }
    let _ = write!(rendered.output, "{}:", hit.display);
    let (mut file_hit_limit, mut remaining_after, mut emitted_in_file) = (false, 0usize, 0usize);
    for entry in &hit.entries {
        if file_hit_limit && (!entry.is_after_context || remaining_after == 0) {
            break;
        }
        if !push_bounded_line(&mut rendered.output, &entry.text, GREP_MAX_BYTES) {
            rendered.hit_byte_limit = true;
            break;
        }
        if file_hit_limit {
            remaining_after -= 1;
        } else if entry.is_match {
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
    rendered.hit_byte_limit |= !rendered.hit_match_limit && hit.hit_byte_limit;
    if rendered.hit_byte_limit && emitted_in_file == 0 {
        rendered.output.truncate(saved_len);
    }
    if rendered.hit_byte_limit || rendered.hit_match_limit {
        let unemitted = hit.match_count.saturating_sub(emitted_in_file);
        let capped = hit.hit_limit || hit.hit_byte_limit;
        if unemitted > 0 || capped {
            rendered.remaining_files.push((hit.display.clone(), unemitted, capped));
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
    let output = &mut rendered.output;
    if rendered.hit_byte_limit || rendered.hit_match_limit {
        let rest = format_remaining_summary(&rendered.remaining_files, mode);
        if rendered.hit_byte_limit {
            let _ = write!(
                output,
                "\n\n[Output truncated at {}KB after {} matches.{rest} Narrow the path or glob filter.]",
                GREP_MAX_BYTES / 1024,
                rendered.emitted_units
            );
        } else {
            let _ = write!(
                output,
                "\n\n[Stopped at match limit ({limit}).{rest} Narrow the path or glob filter, or increase limit.]"
            );
        }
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

#[derive(Default)]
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
        let _ = match (mode, *more, *count > 0) {
            (GrepOutputMode::FilesWithMatches, _, _) => out.write_str(path),
            (_, true, true) => write!(out, "{path} ({count}+)"),
            (_, true, false) => write!(out, "{path} (+)"),
            (_, false, _) => write!(out, "{path} ({count})"),
        };
    }
    match remaining.len().saturating_sub(MAX_SUMMARY_FILES) {
        0 => out.push('.'),
        extra => {
            let _ = write!(out, ", +{extra} more files.");
        }
    }
    out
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
        hit: FileHit::default(),
        bytes: 0,
        remaining_after: 0,
    };
    searcher.search_reader(
        opts.matcher,
        CancellableReader { inner: file, signal: opts.signal },
        &mut sink,
    )?;
    if sink.hit.match_count == 0 && !sink.hit.hit_byte_limit {
        return Ok(SingleFileSearch::NoMatch);
    }
    sink.hit.display = format_display_path(path, cwd);
    Ok(SingleFileSearch::Hit(sink.hit))
}

struct FileSink<'a> {
    opts: &'a FileSearchOpts<'a>,
    hit: FileHit,
    bytes: usize,
    remaining_after: usize,
}

impl FileSink<'_> {
    fn push_entry(&mut self, text: String, is_match: bool, is_after_context: bool) -> bool {
        let extra = text.len() + usize::from(!self.hit.entries.is_empty());
        if self.bytes + extra > GREP_MAX_BYTES {
            self.hit.hit_byte_limit = true;
            return false;
        }
        self.bytes += extra;
        self.hit.entries.push(ContentEntry { text, is_match, is_after_context });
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
                self.hit.match_count = 1;
                return Ok(false);
            }
            GrepOutputMode::Count => {
                self.hit.match_count += memchr::memchr_iter(b'\n', raw).count() + 1;
                return Ok(true);
            }
            GrepOutputMode::Content => {}
        }
        if self.hit.hit_limit {
            return Ok(false);
        }
        let start_line = mat.line_number().unwrap_or(0);
        for (offset, segment) in raw.split(|byte| *byte == b'\n').enumerate() {
            let formatted = format_sink_line(
                start_line.saturating_add(offset as u64),
                ':',
                segment,
                Some(self.opts.matcher),
            );
            if !self.push_entry(formatted, true, false) {
                return Ok(false);
            }
            self.hit.match_count += 1;
            if self.hit.match_count >= self.opts.match_limit {
                self.hit.hit_limit = true;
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
        if self.hit.hit_limit && (!is_after || self.remaining_after == 0) {
            return Ok(false);
        }
        let formatted = format_sink_line(ctx.line_number().unwrap_or(0), '-', ctx.bytes(), None);
        if !self.push_entry(formatted, false, is_after) {
            return Ok(false);
        }
        if self.hit.hit_limit {
            self.remaining_after -= 1;
            return Ok(self.remaining_after > 0);
        }
        Ok(true)
    }

    fn context_break(&mut self, _searcher: &Searcher) -> Result<bool, Self::Error> {
        if self.opts.signal.is_cancelled() || self.opts.mode != GrepOutputMode::Content || self.hit.hit_limit
        {
            return Ok(false);
        }
        Ok(self.opts.context_lines == 0
            || self.hit.entries.is_empty()
            || self.push_entry("--".to_owned(), false, false))
    }
}

fn format_sink_line(
    line_no: u64,
    sep: char,
    raw: &[u8],
    matcher: Option<&grep_regex::RegexMatcher>,
) -> String {
    let mut formatted = String::with_capacity(raw.len().min(MAX_LINE_CHARS * 4) + 24);
    let _ = write!(formatted, "  {line_no}{sep} ");
    write_line_bytes(&mut formatted, raw, matcher);
    formatted
}

fn write_line_bytes(out: &mut String, raw: &[u8], matcher: Option<&grep_regex::RegexMatcher>) {
    let stripped = raw.strip_suffix(b"\n").unwrap_or(raw);
    let text = String::from_utf8_lossy(stripped.strip_suffix(b"\r").unwrap_or(stripped));
    if text.len() <= MAX_LINE_CHARS {
        out.push_str(&text);
        return;
    }
    let match_bounds = matcher
        .and_then(|m| grep_matcher::Matcher::find(m, text.as_bytes()).ok().flatten())
        .map(|m| {
            (
                text.floor_char_boundary(m.start().min(text.len())),
                text.floor_char_boundary(m.end().min(text.len())),
            )
        });
    let (mut char_count, mut ms_c, mut me_c) = (0usize, 0usize, 0usize);
    for (bi, _) in text.char_indices() {
        if let Some((ms, me)) = match_bounds {
            ms_c += usize::from(bi < ms);
            me_c += usize::from(bi < me);
        }
        char_count += 1;
    }
    if char_count <= MAX_LINE_CHARS {
        out.push_str(&text);
        return;
    }
    let start_c = match_bounds
        .map_or(0, |_| ms_c.saturating_add(me_c) / 2)
        .saturating_sub(MAX_LINE_CHARS / 2)
        .min(char_count.saturating_sub(MAX_LINE_CHARS));
    let end_c = (start_c + MAX_LINE_CHARS).min(char_count);
    let start_b = text.char_indices().nth(start_c).map_or(0, |(bi, _)| bi);
    let end_b = text[start_b..]
        .char_indices()
        .nth(end_c - start_c)
        .map_or(text.len(), |(rel, _)| start_b + rel);
    let (lead, trail) = (if start_c > 0 { "..." } else { "" }, if end_c < char_count { "..." } else { "" });
    let _ = write!(out, "{lead}{}{trail} [clipped, {char_count} chars total]", &text[start_b..end_b]);
}
