use protocol::{BackgroundTaskState, HistoryItem, ToolResult, ToolStatus, TurnStatus, VisibleBackgroundTask};
use serde_json::Value;

use crate::state::copy::{COMPACTION_RUNNING, COMPACTION_UNFINISHED, SESSION_FAILED_LABEL};
use crate::state::timeline::{ActivityRow, ActivityRowItem, TerminalStatus};
use crate::state::tool_catalog::{ToolActivityCategory, get_tool_spec, tool_tracks_live_tasks};

pub fn plain_command_output(raw: &str) -> String {
    if !raw.contains('\x1b') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\x1b' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

pub struct ToolDisplayView {
    pub status: ToolStatus,
    pub result: Option<ToolResult>,
}

pub(crate) fn tool_state<'a>(
    name: &str,
    status: ToolStatus,
    args: &Value,
    result: Option<&ToolResult>,
    tasks: &'a [VisibleBackgroundTask],
) -> (ToolStatus, Option<&'a VisibleBackgroundTask>) {
    let tracks_live = tool_tracks_live_tasks(name);
    let has_task_action = tracks_live
        && args.as_object().and_then(|obj| obj.get("task_action")).is_some_and(|v| match v {
            Value::Null | Value::Bool(false) => false,
            Value::String(s) => !s.is_empty(),
            _ => true,
        });
    let bg_id = if tracks_live && !has_task_action {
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
            output: plain_command_output(&output),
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

pub fn summarize_activity(rows: &[ActivityRow], tasks: &[VisibleBackgroundTask]) -> ActivitySummary {
    let mut step_count = 0usize;
    let mut has_failed_tool = false;
    let mut running_is_thinking = false;
    let mut running_is_compaction = false;
    let mut has_running = false;
    let mut has_typing = false;
    let mut turn_failed = false;
    let mut has_interrupted = false;
    let mut has_completed = false;
    let mut terminal_text: Option<&str> = None;

    for row in rows {
        match &row.item {
            ActivityRowItem::Typing(_) => has_typing = true,
            ActivityRowItem::Terminal { status, text, .. } => {
                if *status == TerminalStatus::Failed {
                    turn_failed = true;
                } else {
                    has_interrupted = true;
                    terminal_text = Some(text.as_str());
                }
            }
            ActivityRowItem::History(history_item) => {
                step_count += 1;
                let status = match history_item.as_ref() {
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
                };
                match status {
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
                    ToolStatus::Interrupted => has_interrupted = true,
                    ToolStatus::Completed => has_completed = true,
                    ToolStatus::Pending => {}
                }
            }
        }
    }

    let multi = step_count > 1;
    let status = if has_running || has_typing {
        ToolStatus::Running
    } else if turn_failed || (!multi && has_failed_tool) {
        ToolStatus::Failed
    } else if terminal_text.is_some() || has_interrupted {
        ToolStatus::Interrupted
    } else if has_completed || has_failed_tool {
        ToolStatus::Completed
    } else {
        ToolStatus::Pending
    };

    let first_history = rows.first().and_then(|r| match &r.item {
        ActivityRowItem::History(h) => Some(h.as_ref()),
        _ => None,
    });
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
    } else if status == ToolStatus::Interrupted {
        if let Some(text) = terminal_text {
            text.to_owned()
        } else if !multi && matches!(first_history, Some(HistoryItem::Thinking { .. })) {
            icon = ActivityIconKind::Thinking;
            "已思考".to_owned()
        } else if !multi && matches!(first_history, Some(HistoryItem::CompactionResult { .. })) {
            COMPACTION_UNFINISHED.to_owned()
        } else {
            let (lbl, ic) = summarize_completed_actions(rows, step_count);
            icon = ic;
            lbl
        }
    } else if status == ToolStatus::Completed {
        if !multi && matches!(first_history, Some(HistoryItem::Thinking { .. })) {
            icon = ActivityIconKind::Thinking;
            "已思考".to_owned()
        } else {
            let (lbl, ic) = summarize_completed_actions(rows, step_count);
            icon = ic;
            lbl
        }
    } else {
        "等待执行".to_owned()
    };

    ActivitySummary { status, label, step_count, icon }
}

fn summarize_completed_actions(rows: &[ActivityRow], step_count: usize) -> (String, ActivityIconKind) {
    let (mut ask, mut edit, mut read, mut bash, mut web, mut thinking) = (0, 0, 0, 0, 0, 0);
    for row in rows {
        if let ActivityRowItem::History(item) = &row.item {
            match item.as_ref() {
                HistoryItem::Thinking { .. } => thinking += 1,
                HistoryItem::Tool { name, .. } => {
                    match get_tool_spec(name).map_or(ToolActivityCategory::Other, |s| s.activity_category) {
                        ToolActivityCategory::Ask => ask += 1,
                        ToolActivityCategory::Edit => edit += 1,
                        ToolActivityCategory::Read => read += 1,
                        ToolActivityCategory::Bash => bash += 1,
                        ToolActivityCategory::Web => web += 1,
                        ToolActivityCategory::Other => {}
                    }
                }
                _ => {}
            }
        }
    }

    let rules = [
        (ask, "已询问问题", "已询问问题", ActivityIconKind::Question),
        (edit, "已编辑文件", "编辑了文件", ActivityIconKind::Edit),
        (read, "已读取文件", "读取了文件", ActivityIconKind::File),
        (bash, "已运行命令", "运行了命令", ActivityIconKind::Terminal),
        (web, "已检索网页", "检索了网页", ActivityIconKind::Search),
    ];

    let mut parts = Vec::new();
    let mut icon = ActivityIconKind::Steps;
    for (count, first, rest, kind) in rules {
        if count == 0 {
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
