use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::file_ops::{
    FileReadTracker, FileTrackStatus, format_write_result, read_opened_text_file, resolve_tool_path,
};
use super::registry::{ABORTED_MESSAGE, ToolExecution, WRITE_TOOL_NAME, error_result};

const WITNESS_MIN_LINE_CHARS: usize = 20;
const WITNESS_MIN_MATCHING_LINES: usize = 2;
const WITNESS_SHRINK_GUARD_BYTES: usize = 512;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteArgs {
    pub(crate) path: String,
    pub(crate) content: String,
}

pub(crate) fn spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: WRITE_TOOL_NAME.into(),
        description: "Create a new UTF-8 text file (creating parent dirs) or overwrite an entire existing file atomically. Read existing files before overwriting; provide complete content without omission placeholders.".into(),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path" },
                "content": { "type": "string", "description": "Complete file content" }
            },
            "required": ["path", "content"],
            "additionalProperties": false
        }),
    }
}

pub(crate) async fn execute(
    args: WriteArgs,
    cwd: PathBuf,
    file_reads: Arc<FileReadTracker>,
    signal: CancellationToken,
) -> ToolExecution {
    if signal.is_cancelled() {
        return error_result(ABORTED_MESSAGE);
    }
    if args.path.trim().is_empty() {
        return error_result("path must not be empty");
    }
    if args.content.contains('\0') {
        return error_result("write only supports UTF-8 text content without NUL bytes");
    }
    let target = resolve_tool_path(&cwd, &args.path);
    tokio::task::spawn_blocking(move || {
        execute_locked(&args, &target, &file_reads, &signal).unwrap_or_else(error_result)
    })
    .await
    .expect("tool worker completes while the runtime is running")
}

fn execute_locked(
    args: &WriteArgs,
    target: &Path,
    file_reads: &FileReadTracker,
    signal: &CancellationToken,
) -> Result<ToolExecution, String> {
    if signal.is_cancelled() {
        return Err(ABORTED_MESSAGE.into());
    }
    let (write_target, before, existed) = match std::fs::File::open(target) {
        Ok(file) => {
            let metadata =
                file.metadata().map_err(|error| format!("Could not inspect {}: {error}", args.path))?;
            let canonical = target
                .canonicalize()
                .map_err(|error| format!("Could not inspect {}: {error}", args.path))?;
            if metadata.is_file() && metadata.len() > 0 {
                match file_reads.check_status(&app_core::workspace_key(&canonical), &metadata) {
                    FileTrackStatus::ChangedOnDisk => {
                        return Err(format!(
                            "Cannot overwrite {}: file changed on disk since last read; read it again.",
                            args.path
                        ));
                    }
                    FileTrackStatus::Untracked => {
                        if args.content.trim().is_empty() {
                            return Err(format!("Cannot overwrite {}: read the file first.", args.path));
                        }
                        let before = read_opened_text_file(file, &args.path)
                            .map_err(|_| format!("Cannot overwrite {}: read the file first.", args.path))?;
                        if !write_witnesses_existing(&before, &args.content) {
                            return Err(format!("Cannot overwrite {}: read the file first.", args.path));
                        }
                        return write_atomically(args, &canonical, &before, true, file_reads, signal);
                    }
                    FileTrackStatus::Unchanged => {}
                }
            }
            let before = read_opened_text_file(file, &args.path)?;
            (canonical, before, true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            (target.to_path_buf(), String::new(), false)
        }
        Err(error) => return Err(format!("Could not inspect {}: {error}", args.path)),
    };
    write_atomically(args, &write_target, &before, existed, file_reads, signal)
}

fn write_atomically(
    args: &WriteArgs,
    write_target: &Path,
    before: &str,
    existed: bool,
    file_reads: &FileReadTracker,
    signal: &CancellationToken,
) -> Result<ToolExecution, String> {
    if let Some(parent) = write_target.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create parent directory for {}: {error}", args.path))?;
    }
    let preserve_bom = existed && before.starts_with('\u{feff}') && !args.content.starts_with('\u{feff}');
    let body = if existed && before.contains("\r\n") && !args.content.contains("\r\n") {
        args.content.replace('\n', "\r\n")
    } else {
        args.content.clone()
    };
    let content = if preserve_bom {
        format!("\u{feff}{body}")
    } else {
        body
    };
    if signal.is_cancelled() {
        return Err(ABORTED_MESSAGE.into());
    }
    app_core::write_bytes_atomic(write_target, content.as_bytes())
        .map_err(|error| format!("Could not write {}: {error}", args.path))?;
    if let Ok(updated_meta) = std::fs::metadata(write_target)
        && let Ok(canonical) = write_target.canonicalize()
    {
        file_reads.record_edit(app_core::workspace_key(&canonical), &updated_meta);
    }
    Ok(format_write_result(existed, &args.path, before, &content))
}

fn write_witnesses_existing(existing: &str, proposed: &str) -> bool {
    let existing = app_core::strip_utf8_bom(existing);
    let proposed = app_core::strip_utf8_bom(proposed);
    if proposed.trim().is_empty()
        || (existing.len() > WITNESS_SHRINK_GUARD_BYTES && proposed.len().saturating_mul(5) < existing.len())
    {
        return false;
    }
    let existing_syms: HashSet<&str> = existing
        .lines()
        .filter_map(|line| top_level_decl_ident(line.trim_end_matches('\r')))
        .collect();
    if !existing_syms.is_empty()
        && proposed
            .lines()
            .filter_map(|line| top_level_decl_ident(line.trim_end_matches('\r')))
            .any(|sym| existing_syms.contains(sym))
    {
        return true;
    }
    let mut existing_lines: HashSet<&str> =
        existing.lines().map(str::trim).filter(|line| is_nontrivial_witness_line(line)).collect();
    if existing_lines.len() < WITNESS_MIN_MATCHING_LINES {
        return false;
    }
    let mut matches = 0usize;
    for line in proposed.lines().map(str::trim).filter(|line| is_nontrivial_witness_line(line)) {
        if existing_lines.remove(line) {
            matches += 1;
            if matches >= WITNESS_MIN_MATCHING_LINES {
                return true;
            }
        }
    }
    false
}

fn top_level_decl_ident(line: &str) -> Option<&str> {
    if line.is_empty() || line.starts_with([' ', '\t']) {
        return None;
    }
    let (mut s, mut exported) = (line, false);
    if let Some(rest) = s.strip_prefix("async def ").or_else(|| s.strip_prefix("def ")) {
        return parse_nontrivial_ident(rest);
    }
    if let Some(rest) = s.strip_prefix("func ") {
        let rest = rest.trim_start();
        let after_recv = if let Some(after) = rest.strip_prefix('(') {
            after.split_once(')')?.1.trim_start()
        } else {
            rest
        };
        return parse_nontrivial_ident(after_recv);
    }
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
    const MODS: &[&str] = &[
        "public ",
        "private ",
        "protected ",
        "internal ",
        "abstract ",
        "final ",
        "sealed ",
        "static ",
        "const ",
        "async ",
        "unsafe ",
        "default ",
    ];
    while let Some(rest) = MODS
        .iter()
        .find_map(|kw| (!exported || *kw != "const ").then(|| s.strip_prefix(kw)).flatten())
    {
        s = rest.trim_start();
    }
    if let Some(rest) = s.strip_prefix("impl")
        && rest.starts_with([' ', '<'])
    {
        let mut rest = rest.trim_start();
        if let Some(after_lt) = rest.strip_prefix('<') {
            let mut depth = 1usize;
            let mut end = None;
            for (idx, ch) in after_lt.char_indices() {
                match ch {
                    '<' => depth += 1,
                    '>' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(idx + 1);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            rest = after_lt.get(end?..).unwrap_or("").trim_start();
        }
        let target = rest.split_once(" for ").map_or(rest, |(_, rhs)| rhs.trim_start());
        return parse_nontrivial_ident(target);
    }
    for kw in [
        "fn ",
        "function ",
        "class ",
        "struct ",
        "enum ",
        "trait ",
        "interface ",
        "record ",
        "mod ",
        "type ",
    ] {
        if let Some(rest) = s.strip_prefix(kw) {
            return parse_nontrivial_ident(rest);
        }
    }
    if exported && let Some(rest) = s.strip_prefix("const ").or_else(|| s.strip_prefix("let ")) {
        return parse_nontrivial_ident(rest);
    }
    None
}

fn parse_nontrivial_ident(s: &str) -> Option<&str> {
    let s = s.trim_start();
    let first = s.as_bytes().first()?;
    if !(first.is_ascii_alphabetic() || *first == b'_') {
        return None;
    }
    let end = s.bytes().position(|b| !(b.is_ascii_alphanumeric() || b == b'_')).unwrap_or(s.len());
    let ident = &s[..end];
    if ident.len() < 3 {
        return None;
    }
    let lower = ident.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "main"
            | "test"
            | "tests"
            | "init"
            | "__init__"
            | "index"
            | "default"
            | "run"
            | "new"
            | "setup"
            | "app"
    ) {
        return None;
    }
    Some(ident)
}

fn is_nontrivial_witness_line(trimmed: &str) -> bool {
    if trimmed.chars().count() < WITNESS_MIN_LINE_CHARS {
        return false;
    }
    if ["//", "/*", "*/", "*", "#", "--", "<!--", "\"\"\"", "'''"]
        .iter()
        .any(|p| trimmed.starts_with(p))
    {
        return false;
    }
    if [
        "import ",
        "from ",
        "use ",
        "using ",
        "package ",
        "require(",
        "extern crate ",
        "mod ",
    ]
    .iter()
    .any(|p| trimmed.starts_with(p))
    {
        return false;
    }
    trimmed.bytes().filter(u8::is_ascii_alphanumeric).take(2).count() >= 2
}
