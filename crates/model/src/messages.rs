mod stream;

pub(crate) use self::stream::read_messages_sse_stream;
#[cfg(test)]
pub(crate) use stream::decode_messages_stream_chunks;

use std::borrow::Cow;
use std::collections::HashMap;

use serde::Serialize;
use serde::ser::SerializeMap;
use serde_json::{Map, Value};

use crate::config::selection::SelectedModel;
use crate::error::{ModelErrorKind, ProviderError};
use crate::provider::{
    image_data_url, message_metadata_for, reasoning_wire_decision, split_leading_instructions,
};
use crate::types::{ContentBlock, Message, ModelTurnRequest};

#[derive(Clone, Copy, Serialize)]
struct EphemeralCacheControl {
    #[serde(rename = "type")]
    kind: &'static str,
}

const EPHEMERAL_CACHE: EphemeralCacheControl = EphemeralCacheControl { kind: "ephemeral" };

#[derive(Serialize)]
struct WireMessagesPayload<'a> {
    model: &'a str,
    max_tokens: u32,
    stream: bool,
    messages: Vec<WireMessage<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<[WireSystemBlock; 1]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<WireThinkingMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<WireOutputConfig<'a>>,
}

#[derive(Serialize)]
struct WireSystemBlock {
    #[serde(rename = "type")]
    kind: &'static str,
    text: String,
    cache_control: EphemeralCacheControl,
}

#[derive(Serialize)]
struct WireTool<'a> {
    name: &'a str,
    description: &'a str,
    input_schema: &'a Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<EphemeralCacheControl>,
}

#[derive(Serialize)]
struct WireThinkingMode {
    #[serde(rename = "type")]
    kind: &'static str,
}

#[derive(Serialize)]
struct WireOutputConfig<'a> {
    effort: &'a str,
}

#[derive(Serialize)]
struct WireMessage<'a> {
    role: &'static str,
    content: Vec<WireBlock<'a>>,
}

#[derive(Serialize)]
struct WireImageSource<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    media_type: &'a str,
    data: &'a str,
}

#[derive(Serialize)]
#[serde(untagged)]
enum WireToolResultContent<'a> {
    Text(Cow<'a, str>),
    Blocks(Vec<WireBlock<'a>>),
}

struct WireThinkingBlock<'a> {
    thinking: &'a str,
    metadata: Option<&'a Map<String, Value>>,
}

impl Serialize for WireThinkingBlock<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(meta) = self.metadata {
            for (key, value) in meta {
                if key != "type" && key != "thinking" {
                    map.serialize_entry(key, value)?;
                }
            }
        }
        map.serialize_entry("type", "thinking")?;
        map.serialize_entry("thinking", self.thinking)?;
        map.end()
    }
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireBlock<'a> {
    Text {
        text: Cow<'a, str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<EphemeralCacheControl>,
    },
    Image {
        source: WireImageSource<'a>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<EphemeralCacheControl>,
    },
    ToolUse {
        id: &'a str,
        name: &'a str,
        input: Cow<'a, Map<String, Value>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<EphemeralCacheControl>,
    },
    ToolResult {
        tool_use_id: &'a str,
        content: WireToolResultContent<'a>,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        is_error: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<EphemeralCacheControl>,
    },
    #[serde(untagged)]
    Thinking(WireThinkingBlock<'a>),
    #[serde(untagged)]
    RawObject(&'a Map<String, Value>),
}

impl WireBlock<'_> {
    fn set_cache_control(&mut self) -> bool {
        match self {
            Self::Text { text, cache_control } if !text.is_empty() => {
                *cache_control = Some(EPHEMERAL_CACHE);
                true
            }
            Self::Image { cache_control, .. }
            | Self::ToolUse { cache_control, .. }
            | Self::ToolResult { cache_control, .. } => {
                *cache_control = Some(EPHEMERAL_CACHE);
                true
            }
            Self::Text { .. } | Self::Thinking(_) | Self::RawObject(_) => false,
        }
    }
}

pub(crate) fn encode_messages_stream_request(
    request: &ModelTurnRequest,
    selection: &SelectedModel,
    provider_name: &str,
    endpoint: &str,
) -> Result<Vec<u8>, ProviderError> {
    let (system_text, rest) = split_leading_instructions(&request.messages);
    let mut messages = encode_messages(rest, &request.images, selection, provider_name, endpoint)?;
    apply_rolling_message_cache_control(&mut messages);
    let system = system_text.map(|text| {
        [WireSystemBlock {
            kind: "text",
            text,
            cache_control: EPHEMERAL_CACHE,
        }]
    });
    let last_tool = request.tools.len().checked_sub(1);
    let tools = request
        .tools
        .iter()
        .enumerate()
        .map(|(index, tool)| WireTool {
            name: &tool.name,
            description: &tool.description,
            input_schema: &tool.parameters_schema,
            cache_control: (Some(index) == last_tool).then_some(EPHEMERAL_CACHE),
        })
        .collect();
    let reasoning = reasoning_wire_decision(selection);
    let (thinking, output_config) = match reasoning.enabled {
        Some(true) => (
            Some(WireThinkingMode { kind: "adaptive" }),
            reasoning.effort.map(|effort| WireOutputConfig { effort }),
        ),
        Some(false) => (Some(WireThinkingMode { kind: "disabled" }), None),
        None => (None, None),
    };
    let payload = WireMessagesPayload {
        model: &selection.model_name,
        max_tokens: request.max_output_tokens,
        stream: true,
        messages,
        system,
        tools,
        thinking,
        output_config,
    };
    serde_json::to_vec(&payload).map_err(|error| {
        ProviderError::new(ModelErrorKind::Other, format!("failed to encode request: {error}"))
    })
}

#[cfg(test)]
pub(crate) fn messages_stream_request_payload(
    request: &ModelTurnRequest,
    selection: &SelectedModel,
    provider_name: &str,
    endpoint: &str,
) -> Result<Value, ProviderError> {
    let bytes = encode_messages_stream_request(request, selection, provider_name, endpoint)?;
    serde_json::from_slice(&bytes).map_err(|error| {
        ProviderError::new(ModelErrorKind::Other, format!("failed to decode test payload: {error}"))
    })
}

fn encode_messages<'a>(
    rest: &'a [Message],
    images: &'a HashMap<String, std::sync::Arc<str>>,
    selection: &SelectedModel,
    provider_name: &str,
    endpoint: &str,
) -> Result<Vec<WireMessage<'a>>, ProviderError> {
    let mut encoded: Vec<WireMessage<'a>> = Vec::with_capacity(rest.len());
    let mut current_role: Option<&'static str> = None;
    let mut current_blocks: Vec<WireBlock<'a>> = Vec::new();
    let mut explicit_breakpoint_applied = false;

    let flush_current = |encoded: &mut Vec<WireMessage<'a>>,
                         current_role: &mut Option<&'static str>,
                         current_blocks: &mut Vec<WireBlock<'a>>| {
        if let Some(role) = current_role.take() {
            encoded.push(WireMessage {
                role,
                content: std::mem::take(current_blocks),
            });
        }
    };

    for message in rest {
        let next_role = match message {
            Message::Assistant { .. } => "assistant",
            Message::ToolResult { .. }
            | Message::Developer { .. }
            | Message::User { .. }
            | Message::Notification { .. } => "user",
        };
        let blocks = match message {
            Message::ToolResult { tool_call_id, is_error, .. } => vec![WireBlock::ToolResult {
                tool_use_id: tool_call_id,
                content: encode_tool_result_content(message, images)?,
                is_error: *is_error,
                cache_control: None,
            }],
            Message::Assistant { .. } => {
                let same_provider =
                    message_metadata_for(message, selection, provider_name, endpoint).is_some();
                let require_signature = requires_thinking_signature(selection, endpoint);
                encode_assistant_blocks(message.content(), same_provider, require_signature)
            }
            Message::Developer { .. } | Message::User { .. } | Message::Notification { .. } => {
                let want_cache_breakpoint = !explicit_breakpoint_applied && has_cache_breakpoint(message);
                let blocks = encode_user_blocks(message, images, want_cache_breakpoint)?;
                if want_cache_breakpoint && !blocks.is_empty() {
                    explicit_breakpoint_applied = true;
                }
                blocks
            }
        };
        if blocks.is_empty() {
            continue;
        }
        if current_role.is_some_and(|prev| prev != next_role) {
            flush_current(&mut encoded, &mut current_role, &mut current_blocks);
        }
        current_role = Some(next_role);
        current_blocks.extend(blocks);
    }
    flush_current(&mut encoded, &mut current_role, &mut current_blocks);
    Ok(encoded)
}

fn has_cache_breakpoint(message: &Message) -> bool {
    message.content().iter().any(
        |block| matches!(block, ContentBlock::Text { text, cache_breakpoint: true, .. } if !text.is_empty()),
    )
}

fn apply_rolling_message_cache_control(messages: &mut [WireMessage<'_>]) {
    if let Some(last) = messages.last_mut() {
        for block in last.content.iter_mut().rev() {
            if block.set_cache_control() {
                break;
            }
        }
    }
}

fn encode_user_blocks<'a>(
    message: &'a Message,
    images: &'a HashMap<String, std::sync::Arc<str>>,
    cache_breakpoint: bool,
) -> Result<Vec<WireBlock<'a>>, ProviderError> {
    let text = message.text_with_prefix("");
    let mut image_blocks = Vec::new();
    for block in message.content() {
        if let ContentBlock::Image(image) = block {
            let url = image_data_url(images, &image.id)?;
            image_blocks.push(encode_image_block(url, &image.id)?);
        }
    }
    let mut blocks = Vec::with_capacity(usize::from(!text.is_empty()) + image_blocks.len());
    if !text.is_empty() {
        blocks.push(WireBlock::Text {
            text,
            cache_control: cache_breakpoint.then_some(EPHEMERAL_CACHE),
        });
    }
    blocks.extend(image_blocks);
    Ok(blocks)
}

fn encode_tool_result_content<'a>(
    message: &'a Message,
    images: &'a HashMap<String, std::sync::Arc<str>>,
) -> Result<WireToolResultContent<'a>, ProviderError> {
    if message.images().next().is_none() {
        return Ok(WireToolResultContent::Text(message.text_with_prefix("")));
    }
    Ok(WireToolResultContent::Blocks(encode_user_blocks(message, images, false)?))
}

fn requires_thinking_signature(selection: &SelectedModel, endpoint: &str) -> bool {
    endpoint.to_ascii_lowercase().contains("anthropic.com")
        || selection.model_name.to_ascii_lowercase().contains("claude")
}

fn encode_assistant_blocks<'a>(
    content: &'a [ContentBlock],
    same_provider: bool,
    require_signature: bool,
) -> Vec<WireBlock<'a>> {
    let mut blocks = Vec::with_capacity(content.len());
    for block in content {
        match block {
            ContentBlock::Thinking { thinking, metadata } if same_provider => {
                if let Some(meta) = metadata
                    && meta.0.get("type").and_then(Value::as_str) == Some("redacted_thinking")
                {
                    if meta.0.get("data").and_then(Value::as_str).is_some_and(|data| !data.is_empty()) {
                        blocks.push(WireBlock::RawObject(&meta.0));
                    }
                } else {
                    let has_signature = metadata
                        .as_ref()
                        .and_then(|meta| meta.0.get("signature"))
                        .and_then(Value::as_str)
                        .is_some_and(|sig| !sig.is_empty());
                    if has_signature || (!require_signature && !thinking.is_empty()) {
                        blocks.push(WireBlock::Thinking(WireThinkingBlock {
                            thinking,
                            metadata: metadata.as_ref().map(|meta| &meta.0),
                        }));
                    }
                }
            }
            ContentBlock::Text { text, .. } if !text.is_empty() => {
                blocks.push(WireBlock::Text {
                    text: Cow::Borrowed(text),
                    cache_control: None,
                });
            }
            ContentBlock::ToolCall(call) => {
                blocks.push(WireBlock::ToolUse {
                    id: &call.tool_call_id,
                    name: &call.tool_name,
                    input: call.arguments.as_object().map_or_else(|| Cow::Owned(Map::new()), Cow::Borrowed),
                    cache_control: None,
                });
            }
            ContentBlock::Thinking { .. } | ContentBlock::Text { .. } | ContentBlock::Image(_) => {}
        }
    }
    blocks
}

fn encode_image_block<'a>(data_url: &'a str, image_id: &str) -> Result<WireBlock<'a>, ProviderError> {
    let rest = data_url.strip_prefix("data:").ok_or_else(|| {
        ProviderError::new(ModelErrorKind::Other, format!("invalid image data URL for attachment {image_id}"))
    })?;
    let (media_type, data) = rest.split_once(";base64,").ok_or_else(|| {
        ProviderError::new(
            ModelErrorKind::Other,
            format!("unsupported image encoding for attachment {image_id}"),
        )
    })?;
    Ok(WireBlock::Image {
        source: WireImageSource { kind: "base64", media_type, data },
        cache_control: None,
    })
}
