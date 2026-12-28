mod bash;
mod code_exec;
mod edit;
mod execution;
mod file_ops;
mod glob;
mod grep;
mod mcp;
mod output;
#[cfg(test)]
mod property_tests;
mod question;
mod read;
mod registry;
mod skill;
mod todo;
mod view_image;
mod web;
mod write;

pub use bash::{BashTaskUpdate, BashTasks};
#[cfg(test)]
pub(crate) use edit::execute as edit_execute;
pub use file_ops::FileReadTracker;
#[cfg(test)]
pub(crate) use output::{CaptureState, format_head_bounded};
pub(crate) use registry::{
    ABORTED_MESSAGE, BuiltinToolGroup, DispatchedTool, OutputBudget, StaticToolMeta, ToolConcurrency,
    ToolContext, ToolExecution, ToolRegistrySnapshot, error_result, tool_policy, tool_schema,
};
#[cfg(test)]
pub(crate) use registry::{
    COMMAND_MAX_BYTES, COMMAND_MAX_LINES, SANDBOX_INNER_MAX_BYTES, WEB_MAX_BYTES, WEB_MAX_LINES, WorkerTool,
};

pub(crate) fn bound_agent_result(text: &str, directory: &std::path::Path) -> String {
    output::format_head_tail_bounded(text, directory).content
}
