use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::file_ops::{
    FileReadTracker, FileTrackStatus, format_write_result, read_opened_text_file, resolve_tool_path,
};
use super::registry::{ABORTED_MESSAGE, ToolExecution, error_result};
use protocol::BuiltinToolName;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteArgs {
    pub(crate) path: String,
    pub(crate) content: String,
}

pub(crate) fn spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: BuiltinToolName::Write.as_str().into(),
        description:
            "Create a UTF-8 text file (creating parent dirs) or overwrite an existing file atomically.".into(),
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
            if metadata.is_file()
                && metadata.len() > 0
                && file_reads.check_status(&app_core::workspace_key(&canonical), &metadata)
                    == FileTrackStatus::ChangedOnDisk
            {
                return Err(format!(
                    "Cannot overwrite {}: file changed on disk since last read; read it again.",
                    args.path
                ));
            }
            if !metadata.is_file() {
                return Err(format!("{} is not a regular file", args.path));
            }
            let before = read_opened_text_file(file, &args.path).unwrap_or_default();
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
    let convert_crlf = existed && before.contains("\r\n") && !args.content.contains("\r\n");
    let content: std::borrow::Cow<'_, str> = if !preserve_bom && !convert_crlf {
        std::borrow::Cow::Borrowed(&args.content)
    } else {
        let mut buf = String::with_capacity(args.content.len() + usize::from(preserve_bom) * 3);
        if preserve_bom {
            buf.push('\u{feff}');
        }
        if convert_crlf {
            for (idx, line) in args.content.split('\n').enumerate() {
                if idx > 0 {
                    buf.push_str("\r\n");
                }
                buf.push_str(line);
            }
        } else {
            buf.push_str(&args.content);
        }
        std::borrow::Cow::Owned(buf)
    };
    if signal.is_cancelled() {
        return Err(ABORTED_MESSAGE.into());
    }
    app_core::write_bytes_atomic(write_target, content.as_bytes())
        .map_err(|error| format!("Could not write {}: {error}", args.path))?;
    if let Ok(updated_meta) = std::fs::metadata(write_target)
        && let Ok(canonical) = write_target.canonicalize()
    {
        file_reads.record_metadata(app_core::workspace_key(&canonical), &updated_meta);
    }
    Ok(format_write_result(existed, &args.path, before, &content))
}
