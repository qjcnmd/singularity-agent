use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TodoItem {
    pub content: String,
    pub status: TodoStatus,
}

impl TodoItem {
    /// Projects a `todo` tool argument payload; invalid payloads yield `None`.
    #[must_use]
    pub fn parse_list(args: &Value) -> Option<Vec<Self>> {
        let raw = args.as_object()?.get("todos")?.as_array()?;
        let mut items = Vec::with_capacity(raw.len());
        for entry in raw {
            let obj = entry.as_object()?;
            let content = obj.get("content")?.as_str()?.trim();
            let status = obj.get("status")?.as_str()?;
            let status = match status {
                "pending" => TodoStatus::Pending,
                "in_progress" => TodoStatus::InProgress,
                "completed" => TodoStatus::Completed,
                _ => return None,
            };
            if !content.is_empty() {
                items.push(Self { content: content.to_owned(), status });
            }
        }
        Some(items)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadSource {
    pub start_line: u64,
    pub line_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiffStats {
    pub added: u32,
    pub deleted: u32,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    #[serde(skip)]
    pub mcp_read_only: bool,
    pub output: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_task_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<crate::ImageAttachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_source: Option<ReadSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_created: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_stats: Option<DiffStats>,
    pub is_error: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessageAnnotation {
    pub message_id: String,
    pub quote: String,
    #[serde(default)]
    pub comment: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillReference {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryMessageRole {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum HistoryItem {
    Message {
        id: String,
        status: TurnStatus,
        role: HistoryMessageRole,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        branch: Option<BranchInfo>,
        #[serde(skip_serializing_if = "Option::is_none")]
        at: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        stats: Option<SessionModelUsage>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        images: Vec<crate::ImageAttachment>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<MessageAnnotation>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        skills: Vec<SkillReference>,
    },
    Thinking {
        id: String,
        status: TurnStatus,
        text: String,
    },
    Tool {
        id: String,
        status: ToolStatus,
        name: String,
        args: Value,
        result: Option<ToolResult>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        todos: Option<Vec<TodoItem>>,
    },
    Compaction {
        id: String,
        summary: String,
    },
    CompactionResult {
        id: String,
        status: TurnStatus,
        message: Option<String>,
    },
}

impl HistoryItem {
    fn blocks_message_edit(&self) -> bool {
        use crate::BuiltinToolName as Tool;
        let Self::Tool { name, args, result, .. } = self else {
            return false;
        };
        match Tool::from_name(name) {
            Some(
                Tool::Read
                | Tool::Grep
                | Tool::Glob
                | Tool::Todo
                | Tool::AskUserQuestion
                | Tool::Skill
                | Tool::WebSearch
                | Tool::WebFetch
                | Tool::McpSchema
                | Tool::ListAgents
                | Tool::WaitAgent,
            ) => false,
            Some(Tool::Bash) => {
                !matches!(args.get("task_action").and_then(Value::as_str), Some("list" | "output"))
            }
            Some(Tool::McpCall) => !result.as_ref().is_some_and(|r| r.mcp_read_only),
            Some(
                Tool::Edit
                | Tool::Write
                | Tool::CodeExec
                | Tool::Subagent
                | Tool::SendMessage
                | Tool::StopAgent,
            )
            | None => true,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Message { id, .. }
            | Self::Thinking { id, .. }
            | Self::Tool { id, .. }
            | Self::Compaction { id, .. }
            | Self::CompactionResult { id, .. } => id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchInfo {
    pub index: u32,
    pub total: u32,
    pub sibling_entry_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadTurn {
    pub started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    pub turn_id: String,
    pub status: TurnStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<crate::TurnErrorDetail>,
    pub items: Vec<HistoryItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats: Option<SessionModelUsage>,
}

// Rewinding changes only the transcript. Stop at the last action it cannot undo.
pub fn editable_message_ids(turns: &[std::sync::Arc<ThreadTurn>]) -> impl Iterator<Item = &str> {
    turns
        .iter()
        .rev()
        .flat_map(|turn| turn.items.iter().rev())
        .take_while(|item| !item.blocks_message_edit())
        .filter_map(|item| match item {
            HistoryItem::Message { role: HistoryMessageRole::User, id, .. } => Some(id.as_str()),
            _ => None,
        })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsageSummary {
    pub input_tokens: u64,
    /// `Some(n)` 仅当所有上报用量的请求都报告了缓存命中数；任一请求未上报时为 `None`。
    pub cached_input_tokens: Option<u64>,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionModelUsage {
    pub ttft_ms: u64,
    pub ttft_requests: u64,
    pub decode_tokens: u64,
    pub decode_ms: u64,
    pub tokens: Option<TokenUsageSummary>,
}

impl SessionModelUsage {
    pub fn has_metrics(&self) -> bool {
        self.ttft_requests > 0 || self.decode_ms > 0 || self.tokens.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Running,
    Completed,
    Failed,
    Stopped,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnCompletionStatus {
    Completed,
    Stopped,
    Interrupted,
}

impl TurnCompletionStatus {
    pub const fn into_turn_status(self) -> TurnStatus {
        match self {
            Self::Completed => TurnStatus::Completed,
            Self::Stopped => TurnStatus::Stopped,
            Self::Interrupted => TurnStatus::Interrupted,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Interrupted,
}
