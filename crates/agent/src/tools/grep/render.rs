use std::borrow::Cow;
use std::fmt::Write as _;

use crate::tools::glob::push_bounded_line;
use crate::tools::output::SizeDisplay;

use super::{FileHit, GrepOutputMode, ScanOutcome};

const MAX_SUMMARY_FILES: usize = 8;

pub(super) struct RenderedHits {
    pub(super) output: String,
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

pub(super) fn render_hits(
    file_hits: &[FileHit],
    mode: GrepOutputMode,
    context_lines: usize,
    limit: usize,
    max_bytes: usize,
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
                if !push_bounded_line(&mut rendered.output, &line, max_bytes) {
                    rendered.hit_byte_limit = true;
                    push_remaining_files(&mut rendered.remaining_files, &file_hits[file_idx..], mode);
                    true
                } else {
                    rendered.emitted_units += 1;
                    false
                }
            }
            GrepOutputMode::Content => {
                render_content_hit(&file_hits[file_idx..], context_lines, limit, max_bytes, &mut rendered)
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
    max_bytes: usize,
    rendered: &mut RenderedHits,
) -> bool {
    let (hit, trailing_hits) = (&hits[0], &hits[1..]);
    let saved_len = rendered.output.len();
    let header_sep = usize::from(saved_len > 0);
    if saved_len + header_sep + hit.display.len() + 1 > max_bytes {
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
        if !push_bounded_line(&mut rendered.output, &entry.text, max_bytes) {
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

pub(super) fn append_result_notes(
    rendered: &mut RenderedHits,
    scanned: &ScanOutcome,
    mode: GrepOutputMode,
    limit: usize,
    max_bytes: usize,
) {
    let output = &mut rendered.output;
    let sep = |out: &str| if out.is_empty() { "" } else { "\n\n" };
    if rendered.hit_byte_limit || rendered.hit_match_limit {
        let rest = format_remaining_summary(&rendered.remaining_files, mode);
        let prefix = sep(output);
        if rendered.hit_byte_limit {
            let _ = write!(
                output,
                "{prefix}[Output truncated at {} after {} matches.{rest} Narrow the path or glob filter.]",
                SizeDisplay(max_bytes as u64, ""),
                rendered.emitted_units
            );
        } else {
            let _ = write!(
                output,
                "{prefix}[Stopped at match limit ({limit}).{rest} Narrow the path or glob filter, or increase limit.]"
            );
        }
    }
    if scanned.stopped_early {
        let prefix = sep(output);
        let _ = write!(
            output,
            "{prefix}[Stopped scanning early after hitting scan budget; results may be incomplete. Narrow the path or glob filter.]"
        );
    }
    if let Some((path, err)) = &scanned.first_read_error {
        let prefix = sep(output);
        let _ = write!(
            output,
            "{prefix}[Note: skipped {} unreadable file(s); first: {path}: {err}]",
            scanned.read_errors
        );
    }
    if scanned.skipped_large > 0 {
        let prefix = sep(output);
        let _ = write!(
            output,
            "{prefix}[Note: skipped {} file(s) exceeding 32 MiB search limit]",
            scanned.skipped_large
        );
    }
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
