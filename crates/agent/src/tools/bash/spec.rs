use std::num::NonZeroU64;

use serde::Deserialize;
use serde_json::json;

use crate::tools::registry::{ToolExecution, error_result};
use protocol::BuiltinToolName;

pub(super) const DEFAULT_WAIT_MS: u64 = 30_000;
pub(super) const MAX_WAIT_MS: u64 = 120_000;
pub(super) const MAX_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1_000;
const AUTO_DESC_MAX_CHARS: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TaskAction {
    List,
    Output,
    Stop,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BashArgs {
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    timeout_ms: Option<NonZeroU64>,
    #[serde(default)]
    yield_time_ms: Option<u64>,
    #[serde(default)]
    task_action: Option<TaskAction>,
    #[serde(default)]
    task_id: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct RunCommand {
    pub(crate) command: String,
    pub(crate) timeout_ms: Option<NonZeroU64>,
    pub(crate) yield_time_ms: u64,
}

impl RunCommand {
    pub(crate) fn effective_description(&self) -> String {
        let first_line = self.command.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("bash");
        let mut chars = first_line.chars();
        let preview: String = chars.by_ref().take(AUTO_DESC_MAX_CHARS).collect();
        if chars.next().is_some() {
            format!("{preview}…")
        } else {
            preview
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum BashCommand {
    Run(RunCommand),
    ListTasks,
    TaskOutput { task_id: String },
    StopTask { task_id: String },
}

impl BashArgs {
    pub(crate) fn validate(self) -> Result<BashCommand, ToolExecution> {
        let yield_time_ms = self.yield_time_ms.unwrap_or(DEFAULT_WAIT_MS);
        let command = match self.task_action {
            Some(TaskAction::List) => {
                if self.command.as_deref().is_some_and(|c| !c.trim().is_empty()) {
                    return Err(error_result("command cannot be combined with task_action='list'"));
                }
                BashCommand::ListTasks
            }
            Some(action @ (TaskAction::Output | TaskAction::Stop)) => {
                if self.command.as_deref().is_some_and(|c| !c.trim().is_empty()) {
                    return Err(error_result(
                        "command cannot be combined with task_action 'output' or 'stop'",
                    ));
                }
                let trimmed = self.task_id.as_deref().map(str::trim).unwrap_or("");
                if trimmed.is_empty() {
                    return Err(error_result("task_id is required for task_action 'output' or 'stop'"));
                }
                let task_id = trimmed.to_owned();
                match action {
                    TaskAction::Output => BashCommand::TaskOutput { task_id },
                    TaskAction::Stop => BashCommand::StopTask { task_id },
                    TaskAction::List => unreachable!("list action handled above"),
                }
            }
            None => {
                let Some(command) = self.command.filter(|c| !c.trim().is_empty()) else {
                    return Err(error_result("command must not be empty"));
                };
                BashCommand::Run(RunCommand {
                    command,
                    timeout_ms: self.timeout_ms,
                    yield_time_ms,
                })
            }
        };
        if self.timeout_ms.is_some_and(|ms| ms.get() > MAX_TIMEOUT_MS) {
            return Err(error_result(format!("timeout_ms must be at most {MAX_TIMEOUT_MS}")));
        }
        if yield_time_ms > MAX_WAIT_MS {
            return Err(error_result(format!("yield_time_ms must be between 0 and {MAX_WAIT_MS}")));
        }
        Ok(command)
    }
}

pub(crate) fn spec() -> model::ToolDefinition {
    #[cfg(windows)]
    let shell_guidance = "Run a Bash command in workspace cwd (no leading `cd` needed; Git Bash on Windows; POSIX syntax; prefix `MSYS_NO_PATHCONV=1` for Windows `/flag` args; non-interactive). On Windows, native python/node cannot open POSIX `/tmp/...` paths—use relative scratch paths or `$TMP`.";
    #[cfg(not(windows))]
    let shell_guidance =
        "Run a Bash command in workspace cwd (no leading `cd` needed; POSIX bash; non-interactive).";
    model::ToolDefinition {
        name: BuiltinToolName::Bash.as_str().to_string(),
        description: format!(
            "{shell_guidance} Chain independent inspection, build/test, or cleanup commands with `&&` in one call instead of multiple turns. Output over {} keeps head/tail and saves full output to disk. Verify paths and guard vars (`${{VAR:?}}`) before deleting/moving. If running past `yield_time_ms` (default {DEFAULT_WAIT_MS}ms; 0 backgrounds immediately), returns a `task_id` and notifies via `<background-task>` on completion (do not poll; manage tasks with `task_action`).",
            crate::tools::registry::command_cap_summary()
        ),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "Bash command to run (required unless task_action is set)" },
                "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_TIMEOUT_MS, "description": "Optional timeout in ms" },
                "yield_time_ms": { "type": "integer", "minimum": 0, "maximum": MAX_WAIT_MS, "default": DEFAULT_WAIT_MS, "description": "Wait ms before backgrounding (0 = immediate)" },
                "task_action": { "type": "string", "enum": ["list", "output", "stop"], "description": "Manage background tasks instead of running a command" },
                "task_id": { "type": "string", "description": "Background task ID for task_action 'output' or 'stop'" }
            },
            "additionalProperties": false
        }),
    }
}
