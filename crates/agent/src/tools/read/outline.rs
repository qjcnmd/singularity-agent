use std::fmt::Write as _;
use std::io::BufRead;
use std::path::Path;

use tokio_util::sync::CancellationToken;

use super::super::registry::{ABORTED_MESSAGE, DEFAULT_MAX_BYTES, ToolDisplay, ToolExecution, error_result};
use super::{count_remaining_lines, format_dir_file_size, read_line_bytes};

pub(super) const AUTO_OUTLINE_MIN_BYTES: u64 = 14 * 1024;
const AUTO_OUTLINE_MIN_LINES: usize = 350;
const AUTO_OUTLINE_HEAD_LINES: usize = 80;
const AUTO_PREVIEW_HEAD_LINES: usize = 120;
const AUTO_PREVIEW_MAX_BYTES: usize = 16 * 1024;
const AUTO_OUTLINE_MAP_MAX_BYTES: usize = 4 * 1024;
const AUTO_OUTLINE_MIN_DECLS: usize = 3;
const AUTO_OUTLINE_SCAN_MAX_BYTES: usize = 4 * 1024 * 1024;
const AUTO_OUTLINE_LINE_MAX_CHARS: usize = 120;

const OUTLINE_MODS: &[&str] = &[
    "public ",
    "private ",
    "protected ",
    "internal ",
    "static ",
    "final ",
    "abstract ",
    "sealed ",
    "virtual ",
    "override ",
    "readonly ",
    "synchronized ",
    "partial ",
    "default ",
    "const ",
    "async ",
    "unsafe ",
    "inline ",
    "constexpr ",
];

struct LargeFileScan {
    head_lines: Vec<String>,
    decl_entries: Vec<String>,
    total_decls: usize,
    line_number: usize,
    exact_lines: bool,
}

pub(super) fn try_large_file_preview(
    path: &str,
    file_bytes: u64,
    reader: &mut impl BufRead,
    signal: &CancellationToken,
) -> Option<(ToolExecution, Option<(usize, usize)>)> {
    let scan = match scan_large_file(path, reader, signal) {
        Ok(scan) => scan,
        Err(error) => return Some((error, None)),
    };
    if scan.line_number <= AUTO_OUTLINE_MIN_LINES {
        return None;
    }
    Some(format_large_file_preview(file_bytes, &scan))
}

fn scan_large_file(
    path: &str,
    reader: &mut impl BufRead,
    signal: &CancellationToken,
) -> Result<LargeFileScan, ToolExecution> {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("");
    let is_md = matches!(ext.to_ascii_lowercase().as_str(), "md" | "mdx" | "markdown");
    let is_c_like = matches!(
        ext.to_ascii_lowercase().as_str(),
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "java" | "cs"
    );
    let (mut head_lines, mut head_bytes, mut head_capped) = (Vec::new(), 0usize, false);
    let (mut decl_entries, mut decl_bytes, mut total_decls, mut decl_capped) =
        (Vec::new(), 0usize, 0usize, false);
    let (mut in_fence, mut line_number, mut scanned_bytes, mut exact_lines) = (false, 0usize, 0usize, true);

    loop {
        if signal.is_cancelled() {
            return Err(error_result(ABORTED_MESSAGE));
        }
        let mut line_reader = std::io::Read::take(&mut *reader, (DEFAULT_MAX_BYTES + 4) as u64);
        let (line, hit_newline) = match read_line_bytes(&mut line_reader) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => return Err(error_result(format!("Could not read file: {path}. {error}"))),
        };
        if !hit_newline {
            let skipped = reader
                .skip_until(b'\n')
                .map_err(|error| error_result(format!("Could not read file: {path}. {error}")))?;
            scanned_bytes = scanned_bytes.saturating_add(skipped);
        }
        let slice = if line_number == 0 {
            app_core::strip_utf8_bom_bytes(&line)
        } else {
            &line
        };
        line_number += 1;
        scanned_bytes = scanned_bytes.saturating_add(line.len() + 1);
        let text = String::from_utf8_lossy(slice);
        if !head_capped {
            push_preview_head_line(&text, line_number, &mut head_lines, &mut head_bytes, &mut head_capped);
        }
        if is_outline_decl(&text, is_md, is_c_like, &mut in_fence) {
            total_decls += 1;
            if !decl_capped {
                push_outline_entry(&text, line_number, &mut decl_entries, &mut decl_bytes, &mut decl_capped);
            }
        }
        if scanned_bytes >= AUTO_OUTLINE_SCAN_MAX_BYTES {
            match count_remaining_lines(reader, signal) {
                Ok((remaining, exact)) => {
                    line_number = line_number.saturating_add(remaining);
                    exact_lines = exact;
                    break;
                }
                Err(_) if signal.is_cancelled() => return Err(error_result(ABORTED_MESSAGE)),
                Err(error) => return Err(error_result(format!("Could not read file: {path}. {error}"))),
            }
        }
    }

    Ok(LargeFileScan {
        head_lines,
        decl_entries,
        total_decls,
        line_number,
        exact_lines,
    })
}

fn push_preview_head_line(
    text: &str,
    line_number: usize,
    head_lines: &mut Vec<String>,
    head_bytes: &mut usize,
    head_capped: &mut bool,
) {
    if head_lines.len() >= AUTO_PREVIEW_HEAD_LINES {
        return;
    }
    let prefix_len = line_number.ilog10() as usize + 3;
    let next_bytes = *head_bytes + prefix_len + text.len() + usize::from(!head_lines.is_empty());
    if next_bytes > AUTO_PREVIEW_MAX_BYTES {
        if head_lines.is_empty() {
            let prefix = &text[..text.floor_char_boundary(AUTO_PREVIEW_MAX_BYTES.saturating_sub(prefix_len))];
            head_lines.push(format!("{prefix}…[truncated]"));
        }
        *head_capped = true;
    } else {
        head_lines.push(text.to_owned());
        *head_bytes = next_bytes;
    }
}

fn push_outline_entry(
    text: &str,
    line_number: usize,
    decl_entries: &mut Vec<String>,
    decl_bytes: &mut usize,
    decl_capped: &mut bool,
) {
    let trimmed = text.trim();
    let indent = if text.starts_with([' ', '\t']) { "  " } else { "" };
    let snippet = match trimmed.char_indices().nth(AUTO_OUTLINE_LINE_MAX_CHARS) {
        Some((idx, _)) => &trimmed[..idx],
        None => trimmed,
    };
    let entry = format!("{indent}L{line_number}: {snippet}");
    if *decl_bytes + entry.len() < AUTO_OUTLINE_MAP_MAX_BYTES.saturating_sub(64) {
        *decl_bytes += entry.len() + 1;
        decl_entries.push(entry);
    } else {
        *decl_capped = true;
    }
}

fn format_large_file_preview(
    file_bytes: u64,
    scan: &LargeFileScan,
) -> (ToolExecution, Option<(usize, usize)>) {
    let is_outline = scan.total_decls >= AUTO_OUTLINE_MIN_DECLS;
    let head_shown = scan.head_lines.len().min(if is_outline {
        AUTO_OUTLINE_HEAD_LINES
    } else {
        AUTO_PREVIEW_HEAD_LINES
    });
    let shown = &scan.head_lines[..head_shown];
    let display_head = shown.join("\n");
    let mut numbered_head = String::with_capacity(display_head.len() + head_shown * 6);
    for (idx, line) in shown.iter().enumerate() {
        if idx > 0 {
            numbered_head.push('\n');
        }
        let _ = write!(numbered_head, "{}| {line}", idx + 1);
    }
    let size_str = format_dir_file_size(file_bytes);
    let total_str = if scan.exact_lines {
        scan.line_number.to_string()
    } else {
        format!(">{}", scan.line_number)
    };
    let footer = if is_outline {
        let mut map = format!(
            "[Structure outline ({} declarations, {total_str} lines, {size_str}):]\n",
            scan.total_decls
        );
        map.push_str(&scan.decl_entries.join("\n"));
        if scan.decl_entries.len() < scan.total_decls {
            let _ = write!(
                map,
                "\n... ({} more declarations omitted)",
                scan.total_decls - scan.decl_entries.len()
            );
        }
        let _ = write!(
            map,
            "\n\n[Showing lines 1-{head_shown} of {total_str} ({size_str}). Use read(path, offset, limit) to inspect specific ranges, or offset=1 for raw start.]"
        );
        map
    } else {
        format!(
            "[Large file ({total_str} lines, {size_str}): showing lines 1-{head_shown}. Use read(path, offset, limit) to slice or bash to query/filter.]"
        )
    };
    let execution = ToolExecution::text(format!("{numbered_head}\n\n{footer}"))
        .with_read_source(protocol::ReadSource {
            start_line: 1,
            line_count: head_shown as u64,
        })
        .with_display(ToolDisplay {
            output: format!("{display_head}\n\n{footer}"),
            background_task_id: None,
        });
    (execution, (head_shown > 0).then_some((1, head_shown)))
}

pub(in crate::tools) fn strip_decl_modifiers<'a>(mut s: &'a str, mods: &[&str]) -> (&'a str, bool) {
    let mut exported = false;
    if let Some(rest) = s.strip_prefix("export ") {
        exported = true;
        s = rest.trim_start();
        for kw in ["default ", "declare "] {
            if let Some(r) = s.strip_prefix(kw) {
                s = r.trim_start();
            }
        }
    }
    if let Some(rest) = s.strip_prefix("pub") {
        if let Some(a) = rest.strip_prefix('(').and_then(|r| r.split_once(')')).map(|(_, a)| a)
            && a.starts_with(' ')
        {
            s = a.trim_start();
        } else if let Some(a) = rest.strip_prefix(' ') {
            s = a.trim_start();
        }
    }
    while let Some(rest) = mods
        .iter()
        .find_map(|kw| (!exported || *kw != "const ").then(|| s.strip_prefix(kw)).flatten())
    {
        s = rest.trim_start();
    }
    (s, exported)
}

fn starts_with_ident(s: &str) -> bool {
    s.bytes().next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
}

fn is_markdown_heading(line: &str, trimmed: &str, in_fence: &mut bool) -> bool {
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        *in_fence = !*in_fence;
        return false;
    }
    !*in_fence
        && !line.starts_with([' ', '\t'])
        && trimmed
            .strip_prefix("### ")
            .or_else(|| trimmed.strip_prefix("## "))
            .or_else(|| trimmed.strip_prefix("# "))
            .is_some_and(|h| !h.trim().is_empty())
}

fn is_c_like_decl(trimmed: &str) -> bool {
    if trimmed.starts_with("template<") || trimmed.starts_with("template ") {
        return true;
    }
    if !trimmed.contains('(')
        || !(trimmed.ends_with('{') || trimmed.ends_with(')'))
        || !starts_with_ident(trimmed)
    {
        return false;
    }
    let word = trimmed.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or("");
    !matches!(
        word,
        "if" | "else"
            | "for"
            | "while"
            | "switch"
            | "catch"
            | "return"
            | "sizeof"
            | "alignof"
            | "typedef"
            | "using"
            | "new"
            | "delete"
            | "throw"
            | "try"
            | "do"
            | "case"
    )
}

fn is_outline_decl(line: &str, is_md: bool, is_c_like: bool, in_fence: &mut bool) -> bool {
    let trimmed = line.trim();
    if is_md {
        return is_markdown_heading(line, trimmed, in_fence);
    }
    if trimmed.is_empty() || ["//", "/*", "*", "#", "--", "<!--", ";"].iter().any(|p| trimmed.starts_with(p))
    {
        return false;
    }
    let indent: usize = line
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .map(|b| if b == b'\t' { 4 } else { 1 })
        .sum();
    if indent > 8 {
        return false;
    }
    if let Some(rest) = trimmed.strip_prefix("async def ").or_else(|| trimmed.strip_prefix("def ")) {
        return starts_with_ident(rest) && trimmed.contains('(');
    }
    if indent == 0
        && let Some(rest) = trimmed.strip_prefix("func ")
    {
        return (starts_with_ident(rest) || rest.starts_with('(')) && trimmed.contains('(');
    }
    let (s, exported) = strip_decl_modifiers(trimmed, OUTLINE_MODS);
    if let Some(rest) = s.strip_prefix("fn ").or_else(|| s.strip_prefix("function ")) {
        return (starts_with_ident(rest) || rest.starts_with('(')) && trimmed.contains('(');
    }
    if s.starts_with("impl<") || s.strip_prefix("impl ").is_some_and(starts_with_ident) {
        return true;
    }
    if [
        "class ",
        "struct ",
        "enum ",
        "trait ",
        "interface ",
        "mod ",
        "namespace ",
        "record ",
    ]
    .iter()
    .any(|kw| s.strip_prefix(kw).is_some_and(starts_with_ident))
        && !trimmed.ends_with(',')
    {
        return true;
    }
    if let Some(rest) = s.strip_prefix("type ") {
        return (exported || indent == 0)
            && starts_with_ident(rest)
            && (rest.contains(['=', '<'])
                || rest.contains("struct")
                || rest.contains("interface")
                || rest.contains("func"));
    }
    if exported && let Some(rest) = s.strip_prefix("const ").or_else(|| s.strip_prefix("let ")) {
        return starts_with_ident(rest);
    }
    is_c_like && indent <= 4 && is_c_like_decl(trimmed)
}
