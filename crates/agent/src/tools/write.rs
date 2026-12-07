use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::file_ops::{FileReadTracker, format_write_result, read_opened_text_file};
use super::registry::{ABORTED_MESSAGE, ToolExecution, WRITE_TOOL_NAME, error_result};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteArgs {
    path: String,
    content: String,
}

pub(crate) fn spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: WRITE_TOOL_NAME.into(),
        description: "Create a new UTF-8 text file or overwrite an existing text file with complete content. Automatically creates missing parent directories and writes atomically. Read an existing file first before overwriting it; prefer edit for targeted changes. Provide the complete file content without omission placeholders (such as \"// ... rest of code\").".into(),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "File path to write, relative to the working directory or absolute" },
                "content": { "type": "string", "description": "Full UTF-8 text content to write to the file" }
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
    let target = cwd.join(&args.path);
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
            file_reads.verify_unchanged(
                &app_core::workspace_key(&canonical),
                &metadata,
                &args.path,
                "overwrite",
            )?;
            let before = read_opened_text_file(file, &args.path)?;
            (canonical, before, true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            (target.to_path_buf(), String::new(), false)
        }
        Err(error) => return Err(format!("Could not inspect {}: {error}", args.path)),
    };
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
    app_core::write_bytes_atomic(&write_target, content.as_bytes())
        .map_err(|error| format!("Could not write {}: {error}", args.path))?;
    if let Ok(updated_meta) = std::fs::metadata(&write_target)
        && let Ok(canonical) = write_target.canonicalize()
    {
        file_reads.record_metadata(app_core::workspace_key(&canonical), &updated_meta);
    }
    Ok(format_write_result(existed, &args.path, &before, &content))
}
