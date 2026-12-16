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
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactionEntry {
    pub summary: String,
    #[serde(rename = "firstKeptEntryId", default, skip_serializing_if = "Option::is_none")]
    pub first_kept_entry_id: Option<String>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "metadataType", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionMetadata {
    ThreadSettings { selection: protocol::ModelSelection },
    DisabledModules { ids: Vec<String> },
    ThreadName { name: String },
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
    #[serde(rename_all = "camelCase")]
    Tool {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        background_task_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        read_source: Option<protocol::ReadSource>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_created: Option<bool>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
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
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        user_stopped: bool,
    },
    #[serde(rename_all = "camelCase")]
    ToolResultsCleared {
        entry_ids: Vec<String>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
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

pub fn is_streaming_item_of(item_id: &str, message_id: &str) -> bool {
    item_id == message_id
        || item_id
            .strip_prefix(message_id)
            .is_some_and(|suffix| suffix == ":text:0" || suffix == ":thinking:0")
}

pub(crate) fn user_visible_text<'a>(
    display: Option<&'a MessageDisplay>,
    index: usize,
    text: &'a str,
) -> Option<&'a str> {
    if index > 0 && app_core::skills::parse_injected_skill_name(text).is_some() {
        return None;
    }
    Some(match display {
        Some(MessageDisplay::User { display_text: Some(display), .. }) if index == 0 => display,
        _ => text,
    })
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
