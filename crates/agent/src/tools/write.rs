use std::path::PathBuf;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::file_ops::{FileChange, FileReadTracker};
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
        description: "Create or overwrite a UTF-8 file atomically (creates parent dirs).".into(),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "content": { "type": "string" }
            },
            "required": ["path", "content"]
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
    FileChange::Write(args.content).execute(cwd, args.path, file_reads, signal).await
}

pub(super) fn preserve_format(before: &str, text: String) -> String {
    let preserve_bom = before.starts_with('\u{feff}') && !text.starts_with('\u{feff}');
    let convert_crlf = before.contains("\r\n") && !text.contains("\r\n");
    if !preserve_bom && !convert_crlf {
        text
    } else {
        let mut buf = String::with_capacity(text.len() + usize::from(preserve_bom) * 3);
        if preserve_bom {
            buf.push('\u{feff}');
        }
        if convert_crlf {
            for (idx, line) in text.split('\n').enumerate() {
                if idx > 0 {
                    buf.push_str("\r\n");
                }
                buf.push_str(line);
            }
        } else {
            buf.push_str(&text);
        }
        buf
    }
}
