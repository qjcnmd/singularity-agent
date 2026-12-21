use serde_json::json;

use super::registry::{ToolExecution, error_result};
pub(super) use crate::shared::{TodoArgs, TodoStatus};
use protocol::BuiltinToolName;

impl TodoArgs {
    pub(crate) fn validate(self) -> Result<Self, ToolExecution> {
        for item in &self.todos {
            if item.content.trim().is_empty() {
                return Err(error_result("invalid tool arguments: todo item content must not be empty"));
            }
        }
        Ok(self)
    }
}

pub(crate) fn spec() -> model::ToolDefinition {
    model::ToolDefinition {
        name: BuiltinToolName::Todo.as_str().to_string(),
        description: "Replace the task checklist ([] clears).".to_string(),
        parameters_schema: json!({
            "type": "object",
            "properties": {
                "todos": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "content": { "type": "string" },
                            "status": {
                                "type": "string",
                                "enum": ["pending", "in_progress", "completed"]
                            }
                        },
                        "required": ["content", "status"]
                    }
                }
            },
            "required": ["todos"]
        }),
    }
}

pub(crate) fn execute(args: &TodoArgs) -> ToolExecution {
    if args.todos.is_empty() {
        return ToolExecution::text("Cleared todo list.");
    }
    let total = args.todos.len();
    let completed = args.todos.iter().filter(|item| item.status == TodoStatus::Completed).count();
    let in_progress = args.todos.iter().filter(|item| item.status == TodoStatus::InProgress).count();
    ToolExecution::text(format!(
        "Updated todo list ({completed}/{total} completed, {in_progress} in progress)."
    ))
}
