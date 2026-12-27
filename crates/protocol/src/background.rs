use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VisibleBackgroundTask {
    pub task_id: String,
    pub command: String,
    pub description: String,
    pub output: String,
    pub state: BackgroundTaskState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum BackgroundTaskState {
    Running,
    Exited { exit_code: i32, duration_ms: u64 },
    Stopped { duration_ms: u64 },
    Failed { message: String, duration_ms: u64 },
    Interrupted,
}

impl BackgroundTaskState {
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTaskUpdate {
    pub phase: crate::SessionPhase,
    pub task: VisibleBackgroundTask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentState {
    Running,
    Waiting,
    Completed,
    Failed,
    Interrupted,
    Stopped,
}

impl SubagentState {
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Waiting)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentActivity {
    Thinking,
    Responding,
    Compacting,
    Tool { name: String, args: serde_json::Value },
    Background,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisibleSubagent {
    pub agent_id: String,
    pub description: String,
    pub selection: crate::ModelSelection,
    pub state: SubagentState,
    #[serde(skip)]
    pub activity: Option<SubagentActivity>,
    pub error: Option<String>,
    pub usage: Option<crate::SessionModelUsage>,
}
