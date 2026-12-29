use std::borrow::Cow;

use model::ModelConfigurationSnapshot;
use protocol::BuiltinToolName;
pub(crate) use protocol::{TodoItem, TodoStatus};
use serde::Deserialize;
use serde_json::Value;

pub(crate) const FULL_OUTPUT_PREFIX: &str = "Full output: ";

const MIN_COMPACTION_OUTPUT_FLOOR: u64 = 4096;
const MIN_COMPACTION_OUTPUT_CEIL: u64 = 8192;
const OUTPUT_BUDGET_SAFETY_FLOOR: u64 = 512;
const OUTPUT_BUDGET_SAFETY_CEIL: u64 = 4096;
const MIN_OUTPUT_BUDGET_TOKENS: u64 = 16;

// Some providers wrap the argument object in a JSON string. Keep the original for wire replay.
pub(crate) fn tool_arguments(args: &Value) -> Cow<'_, Value> {
    if let Value::String(raw) = args
        && let Ok(object @ Value::Object(_)) = serde_json::from_str(raw)
    {
        Cow::Owned(object)
    } else {
        Cow::Borrowed(args)
    }
}

pub(crate) fn is_clearable_tool(name: &str) -> bool {
    match BuiltinToolName::from_name(name) {
        Some(
            BuiltinToolName::Read
            | BuiltinToolName::Edit
            | BuiltinToolName::Bash
            | BuiltinToolName::CodeExec
            | BuiltinToolName::Skill
            | BuiltinToolName::WebSearch
            | BuiltinToolName::WebFetch
            | BuiltinToolName::McpSchema
            | BuiltinToolName::McpCall
            | BuiltinToolName::Grep
            | BuiltinToolName::Glob,
        ) => true,
        Some(
            BuiltinToolName::Write
            | BuiltinToolName::Todo
            | BuiltinToolName::AskUserQuestion
            | BuiltinToolName::Subagent
            | BuiltinToolName::SendMessage
            | BuiltinToolName::ListAgents
            | BuiltinToolName::WaitAgent
            | BuiltinToolName::StopAgent,
        ) => false,
        // Legacy tool names retained for SQLite v1 historical session micro-clearing.
        None => matches!(name, "view_image" | "task_output"),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TodoArgs {
    pub(crate) todos: Vec<TodoItem>,
}

pub(crate) fn input_safety_margin(context_window: u64, input_tokens: u64) -> u64 {
    let cap = (context_window / 10).min(OUTPUT_BUDGET_SAFETY_CEIL);
    (input_tokens / 20).clamp(OUTPUT_BUDGET_SAFETY_FLOOR.min(cap), cap)
}

pub(crate) fn output_budget_tokens(model: ModelConfigurationSnapshot, input_tokens: u64) -> u32 {
    let window = model.context_window();
    let room = window.saturating_sub(input_tokens);
    if room == 0 {
        return 0;
    }
    let margin = input_safety_margin(window, input_tokens).min(room / 2);
    let budgeted = room.saturating_sub(margin);
    let min_budget = MIN_OUTPUT_BUDGET_TOKENS.min(u64::from(model.max_output_tokens));
    if budgeted < min_budget {
        return 0;
    }
    model.max_output_tokens.min(u32::try_from(budgeted).unwrap_or(u32::MAX))
}

pub(crate) fn min_compaction_output_tokens(model: ModelConfigurationSnapshot) -> u64 {
    let window = model.context_window();
    let proportional = (window / 20).clamp(MIN_COMPACTION_OUTPUT_FLOOR, MIN_COMPACTION_OUTPUT_CEIL);
    let cap = u64::from(model.max_output_tokens).min(window / 4).max(1);
    proportional.min(cap).min(u64::from(model.max_output_tokens))
}
