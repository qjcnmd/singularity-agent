use protocol::{BackgroundTaskState, HistoryItem, ToolResult, ToolStatus, TurnStatus, VisibleBackgroundTask};
use serde_json::Value;

use crate::state::copy::{COMPACTION_RUNNING, COMPACTION_UNFINISHED, SESSION_FAILED_LABEL};
use crate::state::timeline::{ActivityRow, ActivityRowItem};
use crate::state::tool_catalog::{ToolActivityCategory, get_tool_spec, tool_tracks_live_tasks};

pub struct ToolDisplayView {
    pub status: ToolStatus,
    pub result: Option<ToolResult>,
}

pub(crate) fn has_task_action(args: &Value) -> bool {
    args.get("task_action").is_some_and(|value| match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(action) => !action.is_empty(),
        _ => true,
    })
}

pub(crate) fn tool_state<'a>(
    name: &str,
    status: ToolStatus,
    args: &Value,
    result: Option<&ToolResult>,
    tasks: &'a [VisibleBackgroundTask],
) -> (ToolStatus, Option<&'a VisibleBackgroundTask>) {
    let tracks_live = tool_tracks_live_tasks(name);
    let bg_id = if tracks_live && !has_task_action(args) {
        result.and_then(|r| r.background_task_id.as_deref())
    } else {
        None
    };
    let Some(task) = bg_id.and_then(|id| tasks.iter().find(|t| t.task_id == id)) else {
        return (status, None);
    };
    let live_status = match &task.state {
        BackgroundTaskState::Running => ToolStatus::Running,
        BackgroundTaskState::Stopped { .. } | BackgroundTaskState::Interrupted => ToolStatus::Interrupted,
        BackgroundTaskState::Failed { .. } => ToolStatus::Failed,
        BackgroundTaskState::Exited { exit_code, .. } if *exit_code != 0 => ToolStatus::Failed,
        BackgroundTaskState::Exited { .. } => ToolStatus::Completed,
    };
    (live_status, Some(task))
}

pub fn tool_display(
    name: &str,
    status: ToolStatus,
    args: &Value,
    result: Option<&ToolResult>,
    tasks: &[VisibleBackgroundTask],
) -> ToolDisplayView {
    let (live_status, task) = tool_state(name, status, args, result, tasks);
    let Some(task) = task else {
        return ToolDisplayView { status, result: result.cloned() };
    };
    let (output, duration_ms) = match &task.state {
        BackgroundTaskState::Failed { message, duration_ms } => {
            let text = if task.output.is_empty() {
                message.clone()
            } else if message.is_empty() {
                task.output.clone()
            } else {
                format!("{}\n{message}", task.output)
            };
            (text, Some(*duration_ms))
        }
        BackgroundTaskState::Exited { duration_ms, .. } | BackgroundTaskState::Stopped { duration_ms } => {
            (task.output.clone(), Some(*duration_ms))
        }
        BackgroundTaskState::Running | BackgroundTaskState::Interrupted => (task.output.clone(), None),
    };
    ToolDisplayView {
        status: live_status,
        result: Some(ToolResult {
            output,
            background_task_id: None,
            images: Vec::new(),
            read_source: None,
            file_created: None,
            diff_stats: None,
            is_error: live_status == ToolStatus::Failed,
            duration_ms,
        }),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityIconKind {
    Terminal,
    File,
    Edit,
    Search,
    Question,
    Thinking,
    Steps,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivitySummary {
    pub status: ToolStatus,
    pub label: String,
    pub step_count: usize,
    pub icon: ActivityIconKind,
}

fn history_status(item: &HistoryItem, tasks: &[VisibleBackgroundTask]) -> ToolStatus {
    match item {
        HistoryItem::Tool { name, status, args, result, .. } => {
            tool_state(name, *status, args, result.as_ref(), tasks).0
        }
        HistoryItem::Compaction { .. } => ToolStatus::Completed,
        HistoryItem::Thinking { status, .. }
        | HistoryItem::CompactionResult { status, .. }
        | HistoryItem::Message { status, .. } => match status {
            TurnStatus::Running => ToolStatus::Running,
            TurnStatus::Completed => ToolStatus::Completed,
            TurnStatus::Failed => ToolStatus::Failed,
            TurnStatus::Stopped | TurnStatus::Interrupted => ToolStatus::Interrupted,
        },
    }
}

pub fn summarize_activity(rows: &[ActivityRow], tasks: &[VisibleBackgroundTask]) -> ActivitySummary {
    let mut step_count = 0usize;
    let mut has_failed_tool = false;
    let mut completed = Vec::new();
    let mut thinking = 0;
    let mut running_is_thinking = false;
    let mut running_is_compaction = false;
    let mut has_running = false;
    let mut has_typing = false;
    let mut turn_failed = false;
    let mut interrupted = None;
    let mut has_completed = false;

    for row in rows {
        match &row.item {
            ActivityRowItem::Typing(_) => has_typing = true,
            ActivityRowItem::Failure(_) => turn_failed = true,
            ActivityRowItem::History(history_item) => {
                step_count += 1;
                match history_status(history_item, tasks) {
                    ToolStatus::Running => {
                        has_running = true;
                        running_is_thinking = matches!(history_item.as_ref(), HistoryItem::Thinking { .. });
                        running_is_compaction =
                            matches!(history_item.as_ref(), HistoryItem::CompactionResult { .. });
                    }
                    ToolStatus::Failed => {
                        if matches!(history_item.as_ref(), HistoryItem::Tool { .. }) {
                            has_failed_tool = true;
                        } else {
                            turn_failed = true;
                        }
                    }
                    ToolStatus::Interrupted => interrupted = Some(history_item.as_ref()),
                    ToolStatus::Completed => {
                        has_completed = true;
                        match history_item.as_ref() {
                            HistoryItem::Tool { name, .. } => {
                                let category = get_tool_spec(name)
                                    .map_or(ToolActivityCategory::Other, |s| s.activity_category);
                                if !completed.contains(&category) {
                                    completed.push(category);
                                }
                            }
                            HistoryItem::Thinking { .. } => thinking += 1,
                            _ => {}
                        }
                    }
                    ToolStatus::Pending => {}
                }
            }
        }
    }

    let multi = step_count > 1;
    let status = if has_running || has_typing {
        ToolStatus::Running
    } else if turn_failed || (has_failed_tool && completed.is_empty()) {
        ToolStatus::Failed
    } else if interrupted.is_some() {
        ToolStatus::Interrupted
    } else if has_completed {
        ToolStatus::Completed
    } else {
        ToolStatus::Pending
    };

    let mut icon = ActivityIconKind::Steps;
    let label = if has_running {
        if running_is_thinking {
            icon = ActivityIconKind::Thinking;
            "思考中".to_owned()
        } else if !multi && running_is_compaction {
            COMPACTION_RUNNING.to_owned()
        } else {
            "执行中".to_owned()
        }
    } else if has_typing {
        if step_count > 0 {
            "处理中".to_owned()
        } else {
            String::new()
        }
    } else if status == ToolStatus::Failed {
        SESSION_FAILED_LABEL.to_owned()
    } else if matches!(status, ToolStatus::Completed | ToolStatus::Interrupted) {
        let (label, kind) = summarize_actions(&completed, thinking, step_count, interrupted);
        icon = kind;
        label
    } else {
        "等待执行".to_owned()
    };

    ActivitySummary { status, label, step_count, icon }
}

fn summarize_actions(
    completed: &[ToolActivityCategory],
    thinking: usize,
    step_count: usize,
    interrupted: Option<&HistoryItem>,
) -> (String, ActivityIconKind) {
    let rules = [
        (ToolActivityCategory::Ask, "已询问问题", "已询问问题", ActivityIconKind::Question),
        (ToolActivityCategory::Edit, "已编辑文件", "编辑了文件", ActivityIconKind::Edit),
        (ToolActivityCategory::Read, "已读取文件", "读取了文件", ActivityIconKind::File),
        (ToolActivityCategory::Bash, "已运行命令", "运行了命令", ActivityIconKind::Terminal),
        (ToolActivityCategory::Web, "已检索网页", "检索了网页", ActivityIconKind::Search),
    ];

    let mut parts = Vec::new();
    let mut icon = ActivityIconKind::Steps;
    for (category, first, rest, kind) in rules {
        if !completed.contains(&category) {
            continue;
        }
        parts.push(if parts.is_empty() { first } else { rest });
        if icon == ActivityIconKind::Steps {
            icon = kind;
        }
    }
    if !parts.is_empty() {
        return (parts.get(..parts.len().min(3)).unwrap_or(&[]).join("、"), icon);
    }
    if let Some(item) = interrupted {
        match item {
            HistoryItem::Tool { name, .. } => {
                let spec = get_tool_spec(name);
                let title = spec.and_then(|s| s.title).unwrap_or(name);
                let icon = rules
                    .iter()
                    .find(|r| Some(r.0) == spec.map(|s| s.activity_category))
                    .map_or(ActivityIconKind::Steps, |r| r.3);
                return (title.to_owned(), icon);
            }
            HistoryItem::CompactionResult { .. } => return (COMPACTION_UNFINISHED.to_owned(), icon),
            _ => return ("思考".to_owned(), ActivityIconKind::Thinking),
        }
    }
    if thinking > 0 && step_count == thinking {
        return ("已思考".to_owned(), ActivityIconKind::Thinking);
    }
    let label = if step_count > 1 {
        format!("已执行 {step_count} 个步骤")
    } else {
        "已完成".to_owned()
    };
    (label, ActivityIconKind::Steps)
}
