use protocol::{ContextGroup, SessionPhase, ToolStatus, TurnStatus, Workspace};

use crate::state::workspace::path_base_name;

pub const CONTEXT_GROUP_ORDER: [ContextGroup; 4] = [
    ContextGroup::Instructions,
    ContextGroup::Tools,
    ContextGroup::Skills,
    ContextGroup::Mcp,
];

pub fn context_group_label(group: ContextGroup) -> &'static str {
    match group {
        ContextGroup::Instructions => "指令",
        ContextGroup::Tools => "工具",
        ContextGroup::Skills => "技能",
        ContextGroup::Mcp => "MCP",
    }
}

pub fn workspace_name(workspace: &Workspace) -> String {
    path_base_name(&workspace.root)
}

pub fn tool_status_text(status: ToolStatus) -> &'static str {
    match status {
        ToolStatus::Pending => "等待执行",
        ToolStatus::Running => "进行中",
        ToolStatus::Completed => "已完成",
        ToolStatus::Failed => "失败",
        ToolStatus::Interrupted => "已停止",
    }
}

pub fn turn_fact_status_text(status: TurnStatus) -> &'static str {
    match status {
        TurnStatus::Running => "进行中",
        TurnStatus::Completed => "已完成",
        TurnStatus::Failed => "失败",
        TurnStatus::Stopped | TurnStatus::Interrupted => "已停止",
    }
}

pub fn phase_text(phase: SessionPhase) -> &'static str {
    match phase {
        SessionPhase::Idle => "就绪",
        SessionPhase::Running => "正在运行",
        SessionPhase::Compacting => "正在压缩上下文",
        SessionPhase::Stopping => "正在停止",
    }
}

pub fn turn_status_text(status: TurnStatus) -> &'static str {
    match status {
        TurnStatus::Running => "正在运行",
        TurnStatus::Completed => "任务已完成",
        TurnStatus::Failed => "任务失败",
        TurnStatus::Stopped => "已停止",
        TurnStatus::Interrupted => "任务异常中断",
    }
}

pub const COMPACTION_RUNNING: &str = "正在压缩上下文…";
pub const COMPACTION_COMPLETED: &str = "上下文已压缩";
pub const COMPACTION_FAILED: &str = "上下文压缩失败";
pub const COMPACTION_UNFINISHED: &str = "压缩未完成";
pub const COMPACTION_UNCHANGED: &str = "当前内容不足，无需压缩";

pub const SESSION_READY_LABEL: &str = "就绪";
pub const SESSION_FAILED_LABEL: &str = "执行失败";
pub const INTERRUPTED_LABEL: &str = "已中断";
pub const UNKNOWN_ERROR_MESSAGE: &str = "发生了未知错误。";
pub const BACKEND_UNAVAILABLE_MESSAGE: &str = "无法连接到工作台后端。";
pub const READ_MODELS_ERROR_MESSAGE: &str = "读取模型配置失败。";
pub const SELECT_WORKSPACE_FIRST: &str = "请先选择项目";
pub const BOOTSTRAP_FAILED: &str = "项目读取失败";
pub const BOOTSTRAP_LOADING: &str = "正在读取项目";
pub const SESSION_LOADING: &str = "正在读取任务";
pub const SESSION_LOAD_FAILED: &str = "任务读取失败";
pub const STOPPING_LABEL: &str = "正在停止";
pub const ANSWER_QUESTION_FIRST: &str = "请先回答问题";
pub const SUBMITTING_LABEL: &str = "正在发送…";
pub const SELECT_MODEL_FIRST: &str = "请选择模型";
pub const NEW_TASK_TITLE: &str = "新任务";
pub const CHANGED_FILES_TAB_TITLE: &str = "改动";
pub const CAPACITY_INVALID_ERROR: &str = "上下文窗口和最大输出 Token 应为正整数，可使用 K / M。";
pub const CAPACITY_ORDER_ERROR: &str = "最大输出 Token 必须小于上下文窗口。";

pub fn format_token_count(value: u64) -> String {
    if value < 1_000 {
        return value.to_string();
    }
    if value < 1_000_000 {
        return trim_trailing_zero(format!("{:.1}", value as f64 / 1_000.0)) + "K";
    }
    trim_trailing_zero(format!("{:.2}", value as f64 / 1_000_000.0)) + "M"
}

fn trim_trailing_zero(mut formatted: String) -> String {
    if formatted.contains('.') {
        while formatted.ends_with('0') {
            formatted.pop();
        }
        if formatted.ends_with('.') {
            formatted.pop();
        }
    }
    formatted
}

pub fn format_turn_duration(milliseconds: u64) -> String {
    let seconds = milliseconds / 1_000;
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m{}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h{}m", seconds / 3_600, (seconds % 3_600) / 60)
    }
}
