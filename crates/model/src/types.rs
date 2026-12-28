use std::borrow::Cow;
use std::fmt;

use protocol::ProviderApiProtocol;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ProviderError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    /// None 为未上报；Some(0) 为明确上报零缓存用量。
    pub cached_input_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters_schema: Value,
}

pub fn estimate_tool_tokens<'a>(tools: impl IntoIterator<Item = &'a ToolDefinition>) -> u64 {
    let tools: Vec<_> = tools.into_iter().collect();
    if tools.is_empty() {
        return 0;
    }
    app_core::estimate_json_tokens(&tools) + 4
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderMessageMetadata {
    pub protocol: ProviderApiProtocol,
    pub provider_name: String,
    pub model_name: String,
    pub endpoint: String,
}

impl fmt::Debug for ProviderMessageMetadata {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProviderMessageMetadata")
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

impl ProviderMessageMetadata {
    pub(crate) fn is_for_model(
        &self,
        provider_name: &str,
        model_name: &str,
        protocol: ProviderApiProtocol,
        endpoint: &str,
    ) -> bool {
        self.protocol == protocol
            && self.provider_name == provider_name
            && self.model_name == model_name
            && self.endpoint == endpoint
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProviderBlockMetadata(pub(crate) serde_json::Map<String, Value>);

impl fmt::Debug for ProviderBlockMetadata {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProviderBlockMetadata([redacted])")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelToolCall {
    #[serde(rename = "id")]
    pub tool_call_id: String,
    #[serde(rename = "name")]
    pub tool_name: String,
    #[serde(rename = "args")]
    pub arguments: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ProviderBlockMetadata>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum InjectedBlock {
    Skill {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
}

impl InjectedBlock {
    pub fn skill(name: impl Into<String>, path: Option<String>) -> Self {
        Self::Skill { name: name.into(), path }
    }

    pub fn skill_meta(&self) -> (&str, Option<&str>) {
        match self {
            Self::Skill { name, path } => (name, path.as_deref()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContentBlock {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<ProviderBlockMetadata>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cache_breakpoint: bool,
        /// Harness-injected text carried alongside user turns or tool results.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        injected: Option<InjectedBlock>,
    },
    Image(protocol::ImageAttachment),
    Thinking {
        thinking: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<ProviderBlockMetadata>,
    },
    ToolCall(ModelToolCall),
}

impl ContentBlock {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            metadata: None,
            cache_breakpoint: false,
            injected: None,
        }
    }

    pub fn text_with_cache_breakpoint(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            metadata: None,
            cache_breakpoint: true,
            injected: None,
        }
    }

    pub fn injected_skill(text: impl Into<String>, name: impl Into<String>, path: Option<String>) -> Self {
        Self::Text {
            text: text.into(),
            metadata: None,
            cache_breakpoint: false,
            injected: Some(InjectedBlock::skill(name, path)),
        }
    }

    #[must_use]
    pub fn with_injection(mut self, injected: InjectedBlock) -> Self {
        if let Self::Text { injected: slot, .. } = &mut self {
            *slot = Some(injected);
        }
        self
    }

    pub fn injection(&self) -> Option<&InjectedBlock> {
        match self {
            Self::Text { injected, .. } => injected.as_ref(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "camelCase", deny_unknown_fields)]
pub enum Message {
    Developer {
        content: Vec<ContentBlock>,
    },
    Notification {
        content: Vec<ContentBlock>,
    },
    User {
        content: Vec<ContentBlock>,
    },
    #[serde(rename_all = "camelCase")]
    Assistant {
        content: Vec<ContentBlock>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_metadata: Option<ProviderMessageMetadata>,
    },
    #[serde(rename_all = "camelCase")]
    ToolResult {
        content: Vec<ContentBlock>,
        tool_call_id: String,
        is_error: bool,
    },
}

impl Message {
    pub fn content(&self) -> &[ContentBlock] {
        match self {
            Self::Developer { content }
            | Self::Notification { content }
            | Self::User { content }
            | Self::Assistant { content, .. }
            | Self::ToolResult { content, .. } => content,
        }
    }

    pub fn content_text(&self) -> String {
        self.text_with_prefix("").into_owned()
    }

    pub(crate) fn text_with_prefix(&self, prefix: &'static str) -> Cow<'_, str> {
        let mut text = Cow::Borrowed(prefix);
        for block in self.content() {
            if let ContentBlock::Text { text: part, .. } = block
                && !part.is_empty()
            {
                if text.is_empty() {
                    text = Cow::Borrowed(part.as_str());
                } else {
                    let buf = text.to_mut();
                    buf.push('\n');
                    buf.push_str(part);
                }
            }
        }
        text
    }

    pub fn images(&self) -> impl Iterator<Item = &protocol::ImageAttachment> {
        self.content().iter().filter_map(|block| match block {
            ContentBlock::Image(image) => Some(image),
            _ => None,
        })
    }

    pub fn tool_calls(&self) -> impl Iterator<Item = &ModelToolCall> {
        self.content().iter().filter_map(|block| match block {
            ContentBlock::ToolCall(call) => Some(call),
            _ => None,
        })
    }

    pub(crate) fn provider_metadata(&self) -> Option<&ProviderMessageMetadata> {
        match self {
            Self::Assistant { provider_metadata, .. } => provider_metadata.as_ref(),
            _ => None,
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self::User { content: vec![ContentBlock::text(text)] }
    }

    pub fn developer(text: impl Into<String>) -> Self {
        Self::Developer { content: vec![ContentBlock::text(text)] }
    }

    pub fn assistant(
        text: String,
        thinking: String,
        calls: Vec<ModelToolCall>,
        replay: Option<ProviderMessageMetadata>,
    ) -> Self {
        let mut content = Vec::new();
        if !thinking.is_empty() {
            content.push(ContentBlock::Thinking { thinking, metadata: None });
        }
        if !text.is_empty() {
            content.push(ContentBlock::text(text));
        }
        content.extend(calls.into_iter().map(ContentBlock::ToolCall));
        Self::Assistant { content, provider_metadata: replay }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelTurnRequest {
    pub messages: Vec<Message>,
    pub images: std::collections::HashMap<String, std::sync::Arc<str>>,
    pub tools: Vec<ToolDefinition>,
    pub max_output_tokens: u32,
    pub prompt_cache_key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelStopKind {
    Stop,
    Length,
    Refusal,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompletedTurn {
    pub assistant_message: Message,
    pub usage: Option<ModelUsage>,
    pub stop: ModelStopKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FailedTurn {
    pub error: ProviderError,
    pub partial_message: Message,
}

#[must_use]
#[derive(Debug, Clone, PartialEq)]
pub enum ModelTurnOutcome {
    Completed(CompletedTurn),
    Failed(FailedTurn),
}

impl ModelTurnOutcome {
    pub(crate) fn failed(error: ProviderError, partial_message: Message) -> Self {
        Self::Failed(FailedTurn { error, partial_message })
    }
}
