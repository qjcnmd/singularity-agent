mod render;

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

use self::render::{append_result_notes, render_hits};
use super::glob::{
    CompiledGlob, SearchTarget, WalkOptions, claim_slot, compile_glob, format_display_path,
    inspect_search_target, walk_files,
};
use super::registry::{ABORTED_MESSAGE, OutputBudget, ToolExecution, error_result};
use protocol::BuiltinToolName;

const DEFAULT_GREP_LIMIT: usize = 100;
const MAX_GREP_LIMIT: usize = 500;
const MAX_GREP_CONTEXT: usize = 10;
const MAX_LINE_CHARS: usize = 240;
const GREP_MAX_BYTES: usize = 20 * 1024;
const MAX_COLLECT_FILES: usize = 10_000;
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
            "Search file contents (regex or literal); respects .gitignore and skips binary/hidden unless targeted (default {DEFAULT_GREP_LIMIT} results, max {MAX_GREP_LIMIT}, {}KB).",
            GREP_MAX_BYTES / 1024
        ),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Regex or literal text" },
                "path": { "type": "string", "description": "File or dir (default cwd)" },
                "glob": { "type": "string", "description": "File filter (e.g. '*.rs')" },
                "ignore_case": { "type": "boolean" },
                "literal": { "type": "boolean" },
                "output_mode": {
                    "type": "string",
                    "enum": ["content", "files_with_matches", "count"]
                },
                "context": { "type": "integer", "description": "Context lines (0-10)" },
                "limit": { "type": "integer" },
                "include_ignored": { "type": "boolean" },
                "include_hidden": { "type": "boolean" }
            },
            "required": ["pattern"]
        }),
    }
}

pub(crate) fn execute(
    args: &GrepArgs,
    cwd: &Path,
    output_budget: OutputBudget,
    signal: &CancellationToken,
) -> ToolExecution {
    execute_inner(args, cwd, output_budget, signal).unwrap_or_else(|exec| exec)
}

fn execute_inner(
    args: &GrepArgs,
    cwd: &Path,
    output_budget: OutputBudget,
    signal: &CancellationToken,
) -> Result<ToolExecution, ToolExecution> {
    if signal.is_cancelled() {
        return Err(error_result(ABORTED_MESSAGE));
    }
    let (max_bytes, default_limit, max_limit, max_line_chars, max_total_bytes) = match output_budget {
        OutputBudget::Model => {
            (GREP_MAX_BYTES, DEFAULT_GREP_LIMIT, MAX_GREP_LIMIT, MAX_LINE_CHARS, usize::MAX)
        }
        OutputBudget::Sandbox { max_bytes } => {
            (max_bytes, MAX_COLLECT_FILES, MAX_COLLECT_FILES, usize::MAX, max_bytes.saturating_mul(2))
        }
    };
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
    let limit = args
        .limit
        .map_or(default_limit, |v| usize::try_from(v).unwrap_or(max_limit).clamp(1, max_limit));
    let SearchTarget::Ready(search_path, metadata) = inspect_search_target(args.path.as_deref(), cwd)? else {
        return Ok(ToolExecution::text("No matches found."));
    };
    let collected_bytes = AtomicUsize::new(0);
    let hit_global_limit = AtomicBool::new(false);
    let opts = FileSearchOpts {
        matcher: &matcher,
        mode: args.output_mode,
        context_lines,
        match_limit: limit,
        max_bytes,
        max_total_bytes,
        collected_bytes: &collected_bytes,
        hit_global_limit: &hit_global_limit,
        max_line_chars,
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
    let mut rendered = render_hits(&scanned.hits, args.output_mode, context_lines, limit, max_bytes);
    append_result_notes(&mut rendered, &scanned, args.output_mode, limit, max_bytes);
    Ok(ToolExecution::text(rendered.output))
}

#[derive(Default)]
struct ScanOutcome {
    hits: Vec<FileHit>,
    pub(self) read_errors: usize,
    pub(self) first_read_error: Option<(String, String)>,
    pub(self) skipped_large: usize,
    pub(self) stopped_early: bool,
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
        let mut searcher = build_searcher(opts.context_lines, opts.mode == GrepOutputMode::Content);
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
                    if opts.hit_global_limit.load(Ordering::Relaxed) {
                        stop_ref.store(true, Ordering::Relaxed);
                        return WalkState::Quit;
                    }
                    if stop_ref.load(Ordering::Relaxed) {
                        return WalkState::Quit;
                    }
                }
                Ok(SingleFileSearch::NoMatch) => {
                    if opts.hit_global_limit.load(Ordering::Relaxed) {
                        stop_ref.store(true, Ordering::Relaxed);
                        return WalkState::Quit;
                    }
                }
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
    collected.stopped_early =
        stop_flag.load(Ordering::Relaxed) || opts.hit_global_limit.load(Ordering::Relaxed);
    Ok(collected)
}

fn scan_single_target(
    args: &GrepArgs,
    search_path: &Path,
    opts: &FileSearchOpts<'_>,
    cwd: &Path,
) -> Result<ScanOutcome, ToolExecution> {
    let mut searcher = build_searcher(opts.context_lines, opts.mode == GrepOutputMode::Content);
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

fn build_searcher(context_lines: usize, line_number: bool) -> Searcher {
    SearcherBuilder::new()
        .binary_detection(BinaryDetection::quit(b'\x00'))
        .heap_limit(Some(SEARCHER_HEAP_LIMIT_BYTES))
        .line_number(line_number)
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
    max_bytes: usize,
    max_total_bytes: usize,
    collected_bytes: &'a AtomicUsize,
    hit_global_limit: &'a AtomicBool,
    max_line_chars: usize,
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
        if self.bytes + extra > self.opts.max_bytes {
            self.hit.hit_byte_limit = true;
            return false;
        }
        if self.opts.max_total_bytes != usize::MAX {
            let prev = self.opts.collected_bytes.fetch_add(extra, Ordering::Relaxed);
            if prev.saturating_add(extra) > self.opts.max_total_bytes {
                self.opts.hit_global_limit.store(true, Ordering::Relaxed);
                return false;
            }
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
        let mut start = 0;
        for (offset, end) in memchr::memchr_iter(b'\n', raw).chain([raw.len()]).enumerate() {
            let segment = &raw[start..end];
            start = end + 1;
            if self.opts.max_line_chars == usize::MAX && segment.len() > self.opts.max_bytes {
                self.hit.hit_byte_limit = true;
                return Ok(false);
            }
            let formatted = format_sink_line(
                start_line.saturating_add(offset as u64),
                ':',
                segment,
                Some(self.opts.matcher),
                self.opts.max_line_chars,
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
        if self.opts.max_line_chars == usize::MAX && ctx.bytes().len() > self.opts.max_bytes {
            self.hit.hit_byte_limit = true;
            return Ok(false);
        }
        let formatted = format_sink_line(
            ctx.line_number().unwrap_or(0),
            '-',
            ctx.bytes(),
            None,
            self.opts.max_line_chars,
        );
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
    max_line_chars: usize,
) -> String {
    let cap = if max_line_chars == usize::MAX {
        raw.len().saturating_add(24)
    } else {
        raw.len().min(max_line_chars.saturating_mul(4)).saturating_add(24)
    };
    let mut formatted = String::with_capacity(cap);
    let _ = write!(formatted, "  {line_no}{sep} ");
    write_line_bytes(&mut formatted, raw, matcher, max_line_chars);
    formatted
}

fn write_line_bytes(
    out: &mut String,
    raw: &[u8],
    matcher: Option<&grep_regex::RegexMatcher>,
    max_line_chars: usize,
) {
    let stripped = raw.strip_suffix(b"\n").unwrap_or(raw);
    let text = String::from_utf8_lossy(stripped.strip_suffix(b"\r").unwrap_or(stripped));
    if text.len() <= max_line_chars {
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
    if text.is_ascii() {
        let char_count = text.len();
        let start_b = match_bounds
            .map_or(0, |(ms, me)| ms.saturating_add(me) / 2)
            .saturating_sub(max_line_chars / 2)
            .min(char_count.saturating_sub(max_line_chars));
        let end_b = (start_b + max_line_chars).min(char_count);
        let (lead, trail) =
            (if start_b > 0 { "..." } else { "" }, if end_b < char_count { "..." } else { "" });
        let _ = write!(out, "{lead}{}{trail} [clipped, {char_count} chars total]", &text[start_b..end_b]);
        return;
    }
    let (char_count, center) = if let Some((ms, me)) = match_bounds {
        let before = text[..ms].chars().count();
        let matched = text[ms..me].chars().count();
        (before + matched + text[me..].chars().count(), before + matched / 2)
    } else {
        (text.chars().count(), 0)
    };
    if char_count <= max_line_chars {
        out.push_str(&text);
        return;
    }
    let start_c = center.saturating_sub(max_line_chars / 2).min(char_count.saturating_sub(max_line_chars));
    let end_c = (start_c + max_line_chars).min(char_count);
    let start_b = text.char_indices().nth(start_c).map_or(0, |(bi, _)| bi);
    let end_b = text[start_b..]
        .char_indices()
        .nth(end_c - start_c)
        .map_or(text.len(), |(rel, _)| start_b + rel);
    let (lead, trail) = (if start_c > 0 { "..." } else { "" }, if end_c < char_count { "..." } else { "" });
    let _ = write!(out, "{lead}{}{trail} [clipped, {char_count} chars total]", &text[start_b..end_b]);
}
