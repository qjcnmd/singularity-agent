use super::ledger::{BackgroundTask, RequestObservation};
use model::Message;
use protocol::TurnStatus;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("session io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("session json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("session database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("thread {0} was not found")]
    NotFound(String),
    #[error("{message}：{source}")]
    Context {
        message: String,
        #[source]
        source: Box<Self>,
    },
    #[error("{0}")]
    InvalidSession(String),
}

pub(super) type Result<T> = std::result::Result<T, SessionError>;
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactionEntry {
    pub summary: String,
    #[serde(rename = "firstKeptEntryId")]
    pub first_kept_entry_id: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "metadataType", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionMetadata {
    ThreadSettings { selection: protocol::ModelSelection },
    ThreadName { name: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BashStatus {
    Exited { code: i32 },
    Running,
    Stopped,
    Failed,
    Interrupted,
}

impl BashStatus {
    pub(crate) fn label(self) -> String {
        match self {
            Self::Exited { code } => format!("exit {code}"),
            Self::Running => "running".to_string(),
            Self::Stopped => "stopped".to_string(),
            Self::Failed => "failed".to_string(),
            Self::Interrupted => "interrupted".to_string(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolDisplayRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_source: Option<protocol::ReadSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_created: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_stats: Option<protocol::DiffStats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spill_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bash_status: Option<BashStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_header: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mcp_read_only: bool,
}

impl ToolDisplayRecord {
    pub(crate) fn is_empty(&self) -> bool {
        let Self {
            output,
            background_task_id,
            duration_ms,
            read_source,
            file_created,
            diff_stats,
            spill_path,
            bash_status,
            task_header,
            mcp_read_only,
        } = self;
        output.is_none()
            && background_task_id.is_none()
            && duration_ms.is_none()
            && read_source.is_none()
            && file_created.is_none()
            && diff_stats.is_none()
            && spill_path.is_none()
            && bash_status.is_none()
            && task_header.is_none()
            && !mcp_read_only
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MessageDisplay {
    #[serde(rename_all = "camelCase")]
    User {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_text: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        annotations: Vec<protocol::MessageAnnotation>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        skills: Vec<protocol::SkillReference>,
    },
    Tool(ToolDisplayRecord),
    #[serde(rename_all = "camelCase")]
    Notification {
        header: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spill_path: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "recordType", rename_all = "snake_case", deny_unknown_fields)]
pub enum LedgerRecord {
    BackgroundTaskUpdated {
        task: BackgroundTask,
    },
    ModelRequest {
        observation: RequestObservation,
    },
    OperationStarted,
    OperationFinished {
        #[serde(rename = "turnId")]
        turn_id: String,
        outcome: TurnStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<protocol::TurnErrorDetail>,
    },
    #[serde(rename_all = "camelCase")]
    ToolResultsCleared {
        entry_ids: Vec<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionEntry {
    Message {
        id: String,
        timestamp: String,
        message: Message,
        #[serde(skip_serializing_if = "Option::is_none")]
        observation: Option<RequestObservation>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display: Option<MessageDisplay>,
    },
    Compaction {
        id: String,
        timestamp: String,
        compaction: CompactionEntry,
    },
    Metadata {
        id: String,
        timestamp: String,
        metadata: SessionMetadata,
    },
    Record {
        id: String,
        timestamp: String,
        record: LedgerRecord,
    },
}

impl SessionEntry {
    pub fn request_observation(&self) -> Option<&RequestObservation> {
        match self {
            Self::Message { observation, .. } => observation.as_ref(),
            Self::Record {
                record: LedgerRecord::ModelRequest { observation },
                ..
            } => Some(observation),
            _ => None,
        }
    }

    pub fn timestamp(&self) -> &str {
        match self {
            Self::Message { timestamp, .. }
            | Self::Compaction { timestamp, .. }
            | Self::Metadata { timestamp, .. }
            | Self::Record { timestamp, .. } => timestamp,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Message { id, .. }
            | Self::Compaction { id, .. }
            | Self::Metadata { id, .. }
            | Self::Record { id, .. } => id,
        }
    }

    pub fn resets_context_usage(&self) -> bool {
        matches!(
            self,
            Self::Compaction { .. }
                | Self::Record {
                    record: LedgerRecord::ToolResultsCleared { .. },
                    ..
                }
        )
    }
}

const PRIMARY_TEXT_SUFFIX: &str = ":text:0";
const PRIMARY_THINKING_SUFFIX: &str = ":thinking:0";

pub fn is_streaming_item_of(item_id: &str, message_id: &str) -> bool {
    item_id == message_id
        || item_id
            .strip_prefix(message_id)
            .is_some_and(|suffix| suffix == PRIMARY_TEXT_SUFFIX || suffix == PRIMARY_THINKING_SUFFIX)
}

pub(super) fn entry_id_from_text_item(item_id: &str) -> &str {
    item_id.strip_suffix(PRIMARY_TEXT_SUFFIX).unwrap_or(item_id)
}

pub(crate) fn user_visible_text<'a>(
    display: Option<&'a MessageDisplay>,
    index: usize,
    block: &'a model::ContentBlock,
) -> Option<&'a str> {
    let model::ContentBlock::Text { text, injected, .. } = block else {
        return None;
    };
    if injected.is_some() {
        return None;
    }
    Some(match display {
        Some(MessageDisplay::User { display_text: Some(display), .. }) if index == 0 => display,
        _ => text,
    })
}

pub(crate) fn injected_skill(block: &model::ContentBlock) -> Option<(&str, Option<&str>)> {
    match block.injection() {
        Some(model::InjectedBlock::Skill { name, path }) => Some((name, path.as_deref())),
        None => None,
    }
}

pub(crate) fn text_item_id(entry_id: &str, index: usize) -> String {
    format!("{entry_id}:text:{index}")
}

pub(crate) fn thinking_item_id(entry_id: &str, index: usize) -> String {
    format!("{entry_id}:thinking:{index}")
}

pub(crate) fn tool_item_id(assistant_entry_id: &str, call_index: usize) -> String {
    format!("{assistant_entry_id}:tool:{call_index}")
}
