use std::num::NonZeroU64;

use serde::Deserialize;
use serde_json::json;

use crate::tools::registry::{
    BASH_TOOL_NAME, TASK_LIST_TOOL_NAME, TASK_OUTPUT_TOOL_NAME, TASK_STOP_TOOL_NAME, ToolExecution,
    error_result,
};

pub(super) const DEFAULT_WAIT_MS: u64 = 30_000;
pub(super) const MAX_WAIT_MS: u64 = 120_000;
pub(super) const MAX_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1_000;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BashArgs {
    pub(crate) command: String,
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) timeout_ms: Option<NonZeroU64>,
    #[serde(default)]
    pub(crate) yield_time_ms: Option<u64>,
}

impl BashArgs {
    pub(crate) fn yield_time_ms(&self) -> u64 {
        self.yield_time_ms.unwrap_or(DEFAULT_WAIT_MS)
    }

    pub(crate) fn validate(self) -> Result<Self, ToolExecution> {
        if self.description.is_empty() {
            return Err(error_result("description must not be empty"));
        }
        if self.timeout_ms.is_some_and(|ms| ms.get() > MAX_TIMEOUT_MS) {
            return Err(error_result(format!("timeout_ms must be at most {MAX_TIMEOUT_MS}")));
        }
        if self.yield_time_ms() > MAX_WAIT_MS {
            return Err(error_result(format!("yield_time_ms must be between 0 and {MAX_WAIT_MS}")));
        }
        Ok(self)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TaskIdArgs {
    pub(crate) task_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TaskListArgs {}

pub(crate) fn spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: BASH_TOOL_NAME.to_string(),
        description: format!(
            "Execute a Bash command in the current working directory (Git Bash on Windows).\n\
             - Environment: POSIX syntax (`2>nul` creates a file named `nul`); Git Bash rewrites `/flag` arguments via MSYS2 path conversion (prefix `MSYS_NO_PATHCONV=1` for Windows flags like `cmd /c` or `taskkill /F`); no interactive stdin or PTY (use non-interactive flags); commands run sequentially.\n\
             - Safety: before deleting or moving files, verify the target path is intended and guard variables (e.g., `${{VAR:?}}`) so unset values cannot expand empty.\n\
             - Output: returns stdout and stderr; output over {} keeps head and tail and saves the full output to a file (use read or grep to inspect it).\n\
             - Background & timeouts: `yield_time_ms` (0 to {MAX_WAIT_MS} ms, default {DEFAULT_WAIT_MS}; 0 returns immediately) returns a `task_id` if still running; `timeout_ms` optionally caps total runtime including background time. Manage background tasks with `task_list`, `task_output`, and `task_stop` (stopping terminates the entire process tree). Completion notifies you automatically via `<background-task>` — continue independent work or end your turn; do not poll, sleep, or repeatedly read logs.",
            crate::tools::registry::command_cap_summary()
        ),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "Bash command to execute" },
                "description": { "type": "string", "minLength": 1, "description": "Short active-voice summary of this command (5-10 words)" },
                "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_TIMEOUT_MS, "description": "Optional total execution timeout in milliseconds; no time limit when omitted" },
                "yield_time_ms": { "type": "integer", "minimum": 0, "maximum": MAX_WAIT_MS, "default": DEFAULT_WAIT_MS, "description": "Wait before returning a task ID; 0 returns immediately" }
            },
            "required": ["command", "description"],
            "additionalProperties": false
        }),
    }
}

pub(crate) fn task_list_spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: TASK_LIST_TOOL_NAME.to_string(),
        description: "List this session's background commands, including saved commands from earlier runs. Commands left running in saved history are interrupted; they are not restarted. Completion notifies you automatically; do not repeatedly poll.".to_string(),
        parameters_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
    }
}

pub(crate) fn task_output_spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: TASK_OUTPUT_TOOL_NAME.to_string(),
        description: "Inspect a background command when its current output helps you act now. Returns immediately with the task's current status and current output snapshot (not an incremental cursor). Completion delivers the final result automatically; do not poll. Use read on the Full output file to inspect earlier text.".to_string(),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "task_id": { "type": "string", "description": "Background task ID returned by bash or task_list" }
            },
            "required": ["task_id"], "additionalProperties": false
        }),
    }
}

pub(crate) fn task_stop_spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: TASK_STOP_TOOL_NAME.to_string(),
        description: "Stop a background command and its entire process tree, then wait for cleanup. Stopping an already finished command returns its existing result.".to_string(),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "task_id": { "type": "string", "description": "Background task ID returned by bash or task_list" }
            },
            "required": ["task_id"], "additionalProperties": false
        }),
    }
}
