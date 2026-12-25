use std::cmp::Reverse;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::SystemTime;

use globset::{GlobBuilder, GlobMatcher};
use ignore::{WalkBuilder, WalkState};
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::registry::{
    ABORTED_MESSAGE, DEFAULT_MAX_BYTES, OutputBudget, ToolExecution, default_max_kb, error_result,
};
use protocol::BuiltinToolName;

const DEFAULT_GLOB_LIMIT: usize = 100;
const MAX_GLOB_LIMIT: usize = 1000;
const MAX_COLLECT_MATCHES: usize = 10_000;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GlobArgs {
    pub(crate) pattern: String,
    pub(crate) path: Option<String>,
    pub(crate) limit: Option<u64>,
    #[serde(default, deserialize_with = "super::registry::deserialize_null_default")]
    pub(crate) include_ignored: bool,
    #[serde(default, deserialize_with = "super::registry::deserialize_null_default")]
    pub(crate) include_hidden: bool,
}

impl GlobArgs {
    pub(crate) fn validate(self) -> Result<Self, ToolExecution> {
        if self.pattern.trim().is_empty() {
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
        name: BuiltinToolName::Glob.as_str().to_string(),
        description: format!(
            "Find files by glob, newest first; respects .gitignore and skips hidden unless targeted (default {DEFAULT_GLOB_LIMIT} paths, max {MAX_GLOB_LIMIT}, {}KB).",
            default_max_kb()
        ),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Glob (e.g. '*.rs', 'src/**/*.ts')" },
                "path": { "type": "string", "description": "Directory (default cwd)" },
                "limit": { "type": "integer" },
                "include_ignored": { "type": "boolean" },
                "include_hidden": { "type": "boolean" }
            },
            "required": ["pattern"]
        }),
    }
}

pub(super) struct CompiledGlob {
    matcher: GlobMatcher,
    static_prefix: Vec<String>,
    include_hidden: bool,
    max_depth: Option<usize>,
    basename_matcher: Option<GlobMatcher>,
}

#[cfg(test)]
impl CompiledGlob {
    pub(super) fn matches_and_prefix(&self, path: &str) -> (bool, &[String]) {
        (self.matcher.is_match(path), &self.static_prefix)
    }
}

pub(super) fn compile_glob(raw_pattern: &str) -> Result<CompiledGlob, ToolExecution> {
    let has_sep = raw_pattern.contains('/') || raw_pattern.contains('\\');
    let normalized = raw_pattern.replace('\\', "/");
    let mut trimmed = normalized.as_str();
    while let Some(rest) = trimmed.strip_prefix("./").or_else(|| trimmed.strip_prefix('/')) {
        trimmed = rest;
    }
    if trimmed.is_empty() {
        return Err(error_result("invalid tool arguments: pattern must not be empty"));
    }
    let effective = if has_sep {
        trimmed.to_owned()
    } else {
        format!("**/{trimmed}")
    };
    let include_hidden = pattern_targets_hidden(&effective);
    let matcher = GlobBuilder::new(&effective)
        .literal_separator(true)
        .case_insensitive(cfg!(windows))
        .build()
        .map_err(|error| error_result(format!("Invalid glob pattern: {error}")))?
        .compile_matcher();
    let static_prefix = if has_sep {
        extract_static_prefix(&effective)
    } else {
        Vec::new()
    };
    let max_depth = (!effective.contains("**")).then(|| effective.split('/').count());
    let basename_matcher = (!has_sep)
        .then(|| {
            GlobBuilder::new(trimmed)
                .literal_separator(true)
                .case_insensitive(cfg!(windows))
                .build()
                .ok()
                .map(|g| g.compile_matcher())
        })
        .flatten();
    Ok(CompiledGlob {
        matcher,
        static_prefix,
        include_hidden,
        max_depth,
        basename_matcher,
    })
}

fn extract_static_prefix(pattern: &str) -> Vec<String> {
    let segments: Vec<&str> = pattern.split('/').collect();
    if segments.len() < 2 || segments.contains(&"..") {
        return Vec::new();
    }
    segments[..segments.len() - 1]
        .iter()
        .take_while(|segment| {
            !segment.is_empty() && **segment != "." && !segment.contains(['*', '?', '[', ']', '{', '}'])
        })
        .map(|segment| (*segment).to_owned())
        .collect()
}

pub(super) fn pattern_targets_hidden(pattern: &str) -> bool {
    pattern
        .split('/')
        .any(|segment| segment.starts_with('.') && segment != "." && segment != "..")
}

pub(super) enum SearchTarget {
    Skip,
    Ready(PathBuf, std::fs::Metadata),
}

fn is_git_dir_name(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|s| s.eq_ignore_ascii_case(".git"))
}

fn has_git_component(path: &Path) -> bool {
    path.components().any(|component| is_git_dir_name(component.as_os_str()))
}

pub(super) fn inspect_search_target(path: Option<&str>, cwd: &Path) -> Result<SearchTarget, ToolExecution> {
    let explicit = path.map(str::trim).filter(|p| !p.is_empty() && *p != ".");
    let search_path = match explicit {
        Some(raw) => super::file_ops::resolve_tool_path(cwd, raw),
        None => cwd.to_path_buf(),
    };
    if let Some(raw) = explicit {
        let targets_git = has_git_component(Path::new(raw))
            || search_path.strip_prefix(cwd).ok().is_some_and(has_git_component);
        if targets_git {
            return Ok(SearchTarget::Skip);
        }
    }
    let meta = std::fs::metadata(&search_path).map_err(|error| {
        let shown = path.unwrap_or(".");
        error_result(format!("Could not access path: {shown}. {error}"))
    })?;
    Ok(SearchTarget::Ready(search_path, meta))
}

pub(super) fn format_display_path(path: &Path, cwd: &Path) -> String {
    match path.strip_prefix(cwd) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().replace('\\', "/"),
        _ => app_core::display_path(path),
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct WalkOptions {
    pub(super) include_ignored: bool,
    pub(super) include_hidden: bool,
}

pub(super) fn walk_files<'s, V>(
    root: &'s Path,
    glob: Option<&'s CompiledGlob>,
    options: WalkOptions,
    signal: &'s CancellationToken,
    stop: &'s AtomicBool,
    mut visitor: impl FnMut() -> V,
) where
    V: FnMut(&ignore::DirEntry) -> WalkState + Send + 's,
{
    let prefix = glob.map_or_else(Vec::new, |glob| glob.static_prefix.clone());
    let show_hidden = options.include_hidden || glob.is_some_and(|glob| glob.include_hidden);
    let respect_ignore = !options.include_ignored;
    let max_depth = glob.and_then(|g| g.max_depth);
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(!show_hidden)
        .git_ignore(respect_ignore)
        .git_global(respect_ignore)
        .git_exclude(respect_ignore)
        .require_git(false)
        .ignore(respect_ignore)
        .follow_links(false)
        .max_depth(max_depth)
        .filter_entry(move |entry| {
            if is_git_dir_name(entry.file_name()) {
                return false;
            }
            let depth = entry.depth();
            if depth > 0 && depth <= prefix.len() {
                if !entry.file_type().is_some_and(|ft| ft.is_dir()) {
                    return false;
                }
                return entry.file_name().to_str().is_some_and(|name| {
                    if cfg!(windows) {
                        name.eq_ignore_ascii_case(prefix[depth - 1].as_str())
                    } else {
                        name == prefix[depth - 1].as_str()
                    }
                });
            }
            true
        });

    let matches_glob = |entry: &ignore::DirEntry| -> bool {
        let Some(glob) = glob else {
            return true;
        };
        if let Some(bm) = &glob.basename_matcher {
            return bm.is_match(entry.file_name());
        }
        entry.path().strip_prefix(root).is_ok_and(|rel| glob.matcher.is_match(rel))
    };

    // Single-directory walks (max_depth == Some(1)) avoid spawning 8 OS threads.
    if max_depth == Some(1) {
        let mut visit = visitor();
        for entry in builder.build() {
            if signal.is_cancelled() || stop.load(Ordering::Relaxed) {
                break;
            }
            let Ok(entry) = entry else {
                continue;
            };
            if !entry.file_type().is_some_and(|ft| ft.is_file()) || !matches_glob(&entry) {
                continue;
            }
            if matches!(visit(&entry), WalkState::Quit) {
                break;
            }
        }
        return;
    }

    builder
        .threads(std::thread::available_parallelism().map_or(4, |count| count.get().clamp(2, 8)))
        .build_parallel()
        .run(|| {
            let mut visit = visitor();
            Box::new(move |entry| {
                if signal.is_cancelled() || stop.load(Ordering::Relaxed) {
                    return WalkState::Quit;
                }
                let Ok(entry) = entry else {
                    return WalkState::Continue;
                };
                if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                    return WalkState::Continue;
                }
                if !matches_glob(&entry) {
                    return WalkState::Continue;
                }
                visit(&entry)
            })
        });
}

pub(super) fn claim_slot(claimed: &AtomicUsize, stop: &AtomicBool, max: usize) -> bool {
    let previous = claimed.fetch_add(1, Ordering::Relaxed);
    if previous + 1 >= max {
        stop.store(true, Ordering::Relaxed);
    }
    previous < max
}

pub(super) fn push_bounded_line(output: &mut String, line: &str, max_bytes: usize) -> bool {
    let sep = usize::from(!output.is_empty());
    if output.len() + sep + line.len() > max_bytes {
        return false;
    }
    if !output.is_empty() {
        output.push('\n');
    }
    output.push_str(line);
    true
}

pub(crate) fn execute(
    args: &GlobArgs,
    cwd: &Path,
    output_budget: OutputBudget,
    signal: &CancellationToken,
) -> ToolExecution {
    if signal.is_cancelled() {
        return error_result(ABORTED_MESSAGE);
    }
    let (max_bytes, default_limit, max_limit) = match output_budget {
        OutputBudget::Model => (DEFAULT_MAX_BYTES, DEFAULT_GLOB_LIMIT, MAX_GLOB_LIMIT),
        OutputBudget::Sandbox { max_bytes } => (max_bytes, MAX_COLLECT_MATCHES, MAX_COLLECT_MATCHES),
    };
    let compiled = match compile_glob(&args.pattern) {
        Ok(compiled) => compiled,
        Err(error) => return error,
    };
    let limit = args
        .limit
        .map_or(default_limit, |value| usize::try_from(value).unwrap_or(max_limit).clamp(1, max_limit));
    let (search_root, metadata) = match inspect_search_target(args.path.as_deref(), cwd) {
        Ok(SearchTarget::Skip) => return ToolExecution::text("No files found."),
        Ok(SearchTarget::Ready(path, metadata)) => (path, metadata),
        Err(error) => return error,
    };
    if !metadata.is_dir() {
        let shown = args.path.as_deref().unwrap_or(".");
        return error_result(format!("Path is not a directory: {shown}"));
    }

    struct LocalMatches<'a> {
        shared: &'a Mutex<Vec<(SystemTime, String)>>,
        buf: Vec<(SystemTime, String)>,
    }
    impl Drop for LocalMatches<'_> {
        fn drop(&mut self) {
            if !self.buf.is_empty() {
                self.shared.lock().expect("glob results mutex poisoned").append(&mut self.buf);
            }
        }
    }

    let shared_matches = Mutex::new(Vec::<(SystemTime, String)>::new());
    let collected = AtomicUsize::new(0);
    let hit_collect_cap = AtomicBool::new(false);
    let (matches, claimed, cap) = (&shared_matches, &collected, &hit_collect_cap);
    let walk_options = WalkOptions {
        include_ignored: args.include_ignored,
        include_hidden: args.include_hidden,
    };
    walk_files(&search_root, Some(&compiled), walk_options, signal, cap, || {
        let mut local = LocalMatches { shared: matches, buf: Vec::new() };
        move |entry: &ignore::DirEntry| {
            if !claim_slot(claimed, cap, MAX_COLLECT_MATCHES) {
                return WalkState::Quit;
            }
            let mtime = entry
                .metadata()
                .ok()
                .and_then(|meta| meta.modified().ok())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            local.buf.push((mtime, format_display_path(entry.path(), cwd)));
            if cap.load(Ordering::Relaxed) {
                WalkState::Quit
            } else {
                WalkState::Continue
            }
        }
    });

    if signal.is_cancelled() {
        return error_result(ABORTED_MESSAGE);
    }
    let mut matches = shared_matches.into_inner().expect("glob results mutex poisoned");
    let hit_collect_cap = hit_collect_cap.load(Ordering::Relaxed);
    if matches.is_empty() {
        return ToolExecution::text("No files found.");
    }

    let cmp = |(a_time, a_path): &(SystemTime, String), (b_time, b_path): &(SystemTime, String)| {
        Reverse(*a_time).cmp(&Reverse(*b_time)).then_with(|| a_path.cmp(b_path))
    };
    let total_found = matches.len();
    if total_found > limit {
        matches.select_nth_unstable_by(limit, cmp);
        matches.truncate(limit);
    }
    matches.sort_unstable_by(cmp);

    let mut output = String::new();
    let mut shown = 0usize;
    let mut truncated_by_bytes = false;

    for (_, path) in &matches {
        if !push_bounded_line(&mut output, path, max_bytes) {
            truncated_by_bytes = true;
            break;
        }
        shown += 1;
    }

    if truncated_by_bytes {
        let _ = write!(
            output,
            "\n\n[Output truncated at {} (showing {shown} of {total_found} matches). Narrow the path or pattern.]",
            super::output::SizeDisplay(max_bytes as u64, "")
        );
    } else if hit_collect_cap {
        let _ = write!(
            output,
            "\n\n[Stopped scanning after {MAX_COLLECT_MATCHES} matching files; results may not be globally sorted by mtime (showing {shown}). Narrow the path or pattern.]"
        );
    } else if total_found > shown {
        let _ = write!(
            output,
            "\n\n[Showing {shown} of {total_found} matching files (sorted by newest mtime). Narrow the path or pattern, or increase limit.]"
        );
    }

    ToolExecution::text(output)
}
