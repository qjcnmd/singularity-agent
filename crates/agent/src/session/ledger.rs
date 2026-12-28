use std::sync::Arc;

use model::ModelUsage;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestPurpose {
    Generation,
    Compaction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAttemptStatus {
    Ok,
    Error,
    Cancelled,
}

impl ProviderAttemptStatus {
    pub const fn turn_status(self) -> protocol::TurnStatus {
        match self {
            Self::Ok => protocol::TurnStatus::Completed,
            Self::Cancelled => protocol::TurnStatus::Interrupted,
            Self::Error => protocol::TurnStatus::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestObservation {
    pub purpose: RequestPurpose,
    pub provider: String,
    pub model: String,
    pub status: ProviderAttemptStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decode_ms: Option<u64>,
    pub usage: Option<ModelUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CommandOutputSnapshot {
    pub(crate) text: Arc<str>,
    pub(crate) total_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) full_output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) file_error: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) incomplete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackgroundTask {
    pub task_id: String,
    pub command: String,
    pub description: String,
    pub output: String,
    pub(crate) model_output: CommandOutputSnapshot,
    pub state: protocol::BackgroundTaskState,
}

impl From<BackgroundTask> for protocol::VisibleBackgroundTask {
    fn from(task: BackgroundTask) -> Self {
        Self {
            task_id: task.task_id,
            command: task.command,
            description: task.description,
            output: task.output,
            state: task.state,
        }
    }
}

impl RequestObservation {
    pub fn accumulate_into(&self, usage: &mut protocol::SessionModelUsage) {
        if let Some(ttft_ms) = self.ttft_ms {
            usage.ttft_ms = usage.ttft_ms.saturating_add(ttft_ms);
            usage.ttft_requests = usage.ttft_requests.saturating_add(1);
        }
        let Some(request_usage) = &self.usage else {
            return;
        };
        match &mut usage.tokens {
            Some(tokens) => {
                tokens.input_tokens = tokens.input_tokens.saturating_add(request_usage.input_tokens);
                tokens.cached_input_tokens =
                    match (tokens.cached_input_tokens, request_usage.cached_input_tokens) {
                        (Some(acc), Some(cached)) => Some(acc.saturating_add(cached)),
                        _ => None,
                    };
                tokens.total_tokens = tokens.total_tokens.saturating_add(request_usage.total_tokens);
            }
            None => {
                usage.tokens = Some(protocol::TokenUsageSummary {
                    input_tokens: request_usage.input_tokens,
                    cached_input_tokens: request_usage.cached_input_tokens,
                    total_tokens: request_usage.total_tokens,
                });
            }
        }
        if let Some(ms) = self.decode_ms
            && ms > 0
        {
            usage.decode_ms = usage.decode_ms.saturating_add(ms);
            usage.decode_tokens = usage.decode_tokens.saturating_add(request_usage.output_tokens);
        }
    }
}
