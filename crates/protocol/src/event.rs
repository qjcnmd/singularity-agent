use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnErrorDetail {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
}

/// Desktop telemetry only. Never part of saved history or the stdio protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPreparation {
    pub ordinal: usize,
    pub name: String,
    pub path: Option<String>,
    pub argument_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "method", content = "params", rename_all_fields = "camelCase")]
pub enum TurnEvent {
    #[serde(rename = "context/loaded")]
    ContextLoaded { context: Vec<crate::ContextModule> },
    #[serde(rename = "context/invalidated")]
    ContextInvalidated,
    #[serde(rename = "turn/started")]
    TurnStarted { started_at: String },
    #[serde(rename = "item/updated")]
    ItemUpdated { item: crate::HistoryItem },
    #[serde(rename = "item/textDelta")]
    TextDelta {
        item_id: String,
        thinking: bool,
        delta: String,
    },
    #[serde(rename = "message/finished")]
    MessageFinished {
        message_id: String,
        items: Vec<crate::HistoryItem>,
    },
    #[serde(rename = "message/discarded")]
    MessageDiscarded { message_id: String },
    #[serde(skip)]
    ToolPreparing(ToolPreparation),
    #[serde(rename = "tool/output")]
    ToolOutput { item_id: String, output: String },
    #[serde(rename = "tool/finished")]
    ToolFinished {
        item_id: String,
        result: crate::ToolResult,
    },
    #[serde(rename = "turn/completed")]
    TurnCompleted {
        status: crate::TurnCompletionStatus,
        finished_at: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        stats: Option<crate::SessionModelUsage>,
    },
    #[serde(rename = "turn/error")]
    TurnFailed {
        error: TurnErrorDetail,
        finished_at: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        stats: Option<crate::SessionModelUsage>,
    },
}
