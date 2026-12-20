use std::fmt::Write as _;

use crate::session::{BackgroundTask, BashStatus, CommandOutputSnapshot};
use protocol::BackgroundTaskState;

use crate::tools::output::format_spill_note;
use crate::tools::registry::{ToolDisplay, ToolExecution};

pub(super) fn output_text(output: &CommandOutputSnapshot) -> String {
    let mut result = if output.text.is_empty() {
        "(no output)".to_owned()
    } else {
        output.text.as_ref().to_owned()
    };
    if output.incomplete {
        result.push('\n');
        result.push_str(super::exec::OUTPUT_TRUNCATED_BACKGROUND_NOTE);
    }
    if let Some(note) = format_spill_note(output.full_output.as_deref(), output.file_error.as_deref()) {
        let _ = write!(result, "\n{note}");
    }
    result
}

pub(super) fn task_result(
    task: &BackgroundTask,
    include_output: bool,
    track_live_task: bool,
) -> ToolExecution {
    let header = format!("Task {}: {}", task.task_id, state_text(&task.state));
    let mut content = header.clone();
    if include_output {
        content.push('\n');
        content.push_str(&output_text(&task.model_output));
    }
    let mut summary = task_summary(task, &task.state);
    if include_output {
        summary["output"] = serde_json::json!(task.output);
    }
    let is_error = matches!(task.state,
        BackgroundTaskState::Exited { exit_code, .. } if exit_code != 0)
        || matches!(task.state, BackgroundTaskState::Failed { .. } | BackgroundTaskState::Interrupted);
    let spill_path = include_output.then(|| task.model_output.full_output.clone()).flatten();
    let result = if is_error {
        ToolExecution::error(content)
    } else {
        ToolExecution::text(content)
    };
    result
        .with_bash_status(bash_status(&task.state))
        .with_task_header(header)
        .with_spill_path(spill_path)
        .with_display(ToolDisplay {
            output: serde_json::to_string(&summary).expect("task result serializes"),
            background_task_id: track_live_task.then(|| task.task_id.clone()),
        })
}

fn bash_status(state: &BackgroundTaskState) -> BashStatus {
    match state {
        BackgroundTaskState::Running => BashStatus::Running,
        BackgroundTaskState::Exited { exit_code, .. } => BashStatus::Exited { code: *exit_code },
        BackgroundTaskState::Stopped { .. } => BashStatus::Stopped,
        BackgroundTaskState::Failed { .. } => BashStatus::Failed,
        BackgroundTaskState::Interrupted => BashStatus::Interrupted,
    }
}

pub(super) fn state_text(state: &BackgroundTaskState) -> String {
    match state {
        BackgroundTaskState::Running => "running".into(),
        BackgroundTaskState::Exited { exit_code, .. } => format!("exited (code {exit_code})"),
        BackgroundTaskState::Stopped { .. } => "stopped".into(),
        BackgroundTaskState::Failed { message, .. } => format!("failed: {message}"),
        BackgroundTaskState::Interrupted => "interrupted".into(),
    }
}

pub(super) fn task_summary(task: &BackgroundTask, state: &BackgroundTaskState) -> serde_json::Value {
    serde_json::json!({
        "taskId": task.task_id,
        "command": task.command,
        "description": task.description,
        "state": state,
    })
}
