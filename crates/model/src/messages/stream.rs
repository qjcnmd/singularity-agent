use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::config::selection::{ProviderConfig, SelectedModel};
use crate::error::{ModelErrorKind, ProviderError, bounded_provider_error_diagnostic};
use crate::provider::{
    ProviderStreamEvent, finalize_provider_response, parse_tool_arguments, provider_response_validation_error,
};
use crate::transport::stream::{
    OptObj, OptStr, OptU64, SseStreamDecoder, embedded_stream_error, is_json_object_bytes,
    json_parse_malformed_error, parse_sse_json_value, provider_stream_malformed_error,
    provider_stream_unterminated_error, read_sse_stream, stream_premature_eof_error,
};
use crate::types::{
    CompletedTurn, ContentBlock, Message, ModelStopKind, ModelToolCall, ModelTurnOutcome, ModelUsage,
    ProviderBlockMetadata, ProviderMessageMetadata,
};

const MALFORMED_STREAM_MESSAGE: &str = "provider Messages stream was malformed";

pub(crate) async fn read_messages_sse_stream(
    cancellation: &CancellationToken,
    response: reqwest::Response,
    on_event: &mut (dyn FnMut(ProviderStreamEvent) + Send),
    config: &ProviderConfig,
    selection: &SelectedModel,
    endpoint: &str,
) -> ModelTurnOutcome {
    let mut decoder = MessagesSseDecoder::new(on_event, &config.api_key);
    let result = read_sse_stream(cancellation, response, &mut decoder).await;
    decoder.finish(result, config, selection, endpoint)
}

enum MessagesBlock {
    Text {
        text: String,
    },
    Thinking {
        thinking: String,
        signature: String,
    },
    RedactedThinking {
        fields: serde_json::Map<String, Value>,
    },
    ToolUse {
        id: String,
        name: String,
        initial_input: Option<Value>,
        partial_json: String,
    },
}

#[derive(Default, Deserialize)]
struct UsagePatch {
    #[serde(default)]
    input_tokens: OptU64,
    #[serde(default)]
    cache_creation_input_tokens: OptU64,
    #[serde(default)]
    cache_read_input_tokens: OptU64,
    #[serde(default)]
    output_tokens: OptU64,
}

#[derive(Default, Deserialize)]
struct MessageStartPatch {
    #[serde(default)]
    usage: OptObj<UsagePatch>,
}

#[derive(Default, Deserialize)]
struct MessagesDelta<'a> {
    #[serde(default, borrow, rename = "type")]
    delta_type: OptStr<'a>,
    #[serde(default, borrow)]
    text: OptStr<'a>,
    #[serde(default, borrow)]
    thinking: OptStr<'a>,
    #[serde(default, borrow)]
    signature: OptStr<'a>,
    #[serde(default, borrow)]
    partial_json: OptStr<'a>,
    #[serde(default, borrow)]
    stop_reason: OptStr<'a>,
}

#[derive(Deserialize)]
struct MessagesSseEvent<'a> {
    #[serde(default, borrow, rename = "type")]
    event_type: OptStr<'a>,
    #[serde(default)]
    index: OptU64,
    #[serde(default, borrow)]
    delta: OptObj<MessagesDelta<'a>>,
    #[serde(default)]
    message: OptObj<MessageStartPatch>,
    #[serde(default)]
    usage: OptObj<UsagePatch>,
}

#[derive(Default)]
struct MessagesUsageAccumulator {
    input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl MessagesUsageAccumulator {
    fn update(&mut self, usage: Option<&UsagePatch>) {
        let Some(usage) = usage else {
            return;
        };
        if let Some(value) = usage.input_tokens.as_u64() {
            self.input_tokens = Some(value);
        }
        if let Some(value) = usage.cache_creation_input_tokens.as_u64() {
            self.cache_creation_input_tokens = Some(value);
        }
        if let Some(value) = usage.cache_read_input_tokens.as_u64() {
            self.cache_read_input_tokens = Some(value);
        }
        if let Some(value) = usage.output_tokens.as_u64() {
            self.output_tokens = Some(value);
        }
    }

    /// Messages 协议的 `input_tokens` 不含缓存创建与缓存命中部分，总输入需三者相加。
    fn into_model_usage(self) -> Option<ModelUsage> {
        let input = self.input_tokens?;
        let output = self.output_tokens?;
        let total_input = input
            .saturating_add(self.cache_creation_input_tokens.unwrap_or(0))
            .saturating_add(self.cache_read_input_tokens.unwrap_or(0));
        Some(ModelUsage {
            input_tokens: total_input,
            output_tokens: output,
            total_tokens: total_input.saturating_add(output),
            cached_input_tokens: self.cache_read_input_tokens,
        })
    }
}

struct MessagesSseDecoder<'a> {
    blocks: BTreeMap<u64, MessagesBlock>,
    usage: MessagesUsageAccumulator,
    stop_reason: Option<String>,
    completed: bool,
    received_event: bool,
    api_key: &'a str,
    on_event: &'a mut (dyn FnMut(ProviderStreamEvent) + Send),
}

impl SseStreamDecoder for MessagesSseDecoder<'_> {
    fn frame_malformed(reason: &'static str) -> ProviderError {
        provider_messages_stream_malformed_error(reason)
    }

    fn frame_unterminated(&self) -> ProviderError {
        provider_stream_unterminated_error(MALFORMED_STREAM_MESSAGE, self.received_event)
    }

    fn dispatch_event(&mut self, data: &[u8]) -> Result<(), ProviderError> {
        if !is_json_object_bytes(data) {
            let _ = parse_sse_json_value(data, MALFORMED_STREAM_MESSAGE)?;
            return Err(provider_messages_stream_malformed_error("event_type_missing"));
        }
        let event: MessagesSseEvent<'_> = serde_json::from_slice(data)
            .map_err(|error| json_parse_malformed_error(MALFORMED_STREAM_MESSAGE, &error))?;
        let event_type = event
            .event_type
            .as_str()
            .ok_or_else(|| provider_messages_stream_malformed_error("event_type_missing"))?;
        match event_type {
            "message_start" => {
                let message = event
                    .message
                    .as_ref()
                    .ok_or_else(|| provider_messages_stream_malformed_error("message_start_missing"))?;
                self.usage.update(message.usage.as_ref());
            }
            "content_block_start" => {
                let payload = parse_sse_json_value(data, MALFORMED_STREAM_MESSAGE)?;
                self.handle_block_start(&payload)?;
            }
            "content_block_delta" => self.handle_block_delta(event.index.as_u64(), event.delta.as_ref())?,
            "content_block_stop" => {
                let index = event
                    .index
                    .as_u64()
                    .ok_or_else(|| provider_messages_stream_malformed_error("content_block_index_missing"))?;
                if !self.blocks.contains_key(&index) {
                    return Err(provider_messages_stream_malformed_error("content_block_index_unknown"));
                }
            }
            "message_delta" => {
                self.usage.update(event.usage.as_ref());
                if let Some(reason) = event.delta.as_ref().and_then(|d| d.stop_reason.as_str()) {
                    self.stop_reason = Some(reason.to_string());
                }
            }
            "message_stop" => {
                self.completed = true;
            }
            "ping" => {}
            "error" => {
                let payload = parse_sse_json_value(data, MALFORMED_STREAM_MESSAGE)?;
                return Err(embedded_stream_error(
                    &payload,
                    "provider Messages stream returned an error",
                    self.api_key,
                ));
            }
            _ => {}
        }
        self.received_event = true;
        Ok(())
    }

    fn protocol_complete(&self) -> bool {
        self.completed
    }
}

impl<'a> MessagesSseDecoder<'a> {
    fn new(on_event: &'a mut (dyn FnMut(ProviderStreamEvent) + Send), api_key: &'a str) -> Self {
        Self {
            blocks: BTreeMap::new(),
            usage: MessagesUsageAccumulator::default(),
            stop_reason: None,
            completed: false,
            received_event: false,
            api_key,
            on_event,
        }
    }

    fn handle_block_start(&mut self, payload: &Value) -> Result<(), ProviderError> {
        let index = block_index(payload)?;
        if self.blocks.contains_key(&index) {
            return Err(provider_messages_stream_malformed_error("content_block_index_duplicate"));
        }
        let content_block = payload
            .get("content_block")
            .and_then(Value::as_object)
            .ok_or_else(|| provider_messages_stream_malformed_error("content_block_missing"))?;
        let block_type = content_block
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| provider_messages_stream_malformed_error("content_block_type_missing"))?;
        let block = match block_type {
            "text" => {
                let text = content_block.get("text").and_then(Value::as_str).unwrap_or_default().to_string();
                if !text.is_empty() {
                    (self.on_event)(ProviderStreamEvent::OutputTextDelta { delta: text.clone() });
                }
                MessagesBlock::Text { text }
            }
            "thinking" => {
                let thinking =
                    content_block.get("thinking").and_then(Value::as_str).unwrap_or_default().to_string();
                let signature =
                    content_block.get("signature").and_then(Value::as_str).unwrap_or_default().to_string();
                if !thinking.is_empty() {
                    (self.on_event)(ProviderStreamEvent::ReasoningTextDelta { delta: thinking.clone() });
                }
                MessagesBlock::Thinking { thinking, signature }
            }
            "redacted_thinking" => MessagesBlock::RedactedThinking { fields: content_block.clone() },
            "tool_use" => {
                let id = content_block
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| provider_messages_stream_malformed_error("tool_use_id_missing"))?
                    .to_string();
                let name = content_block
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| provider_messages_stream_malformed_error("tool_use_name_missing"))?
                    .to_string();
                let initial_input = content_block.get("input").filter(|value| value.is_object()).cloned();
                (self.on_event)(ProviderStreamEvent::ToolCallDelta);
                MessagesBlock::ToolUse {
                    id,
                    name,
                    initial_input,
                    partial_json: String::new(),
                }
            }
            _ => {
                return Err(provider_messages_stream_malformed_error("content_block_type_unsupported"));
            }
        };
        self.blocks.insert(index, block);
        Ok(())
    }

    fn handle_block_delta(
        &mut self,
        index: Option<u64>,
        delta: Option<&MessagesDelta<'_>>,
    ) -> Result<(), ProviderError> {
        let index =
            index.ok_or_else(|| provider_messages_stream_malformed_error("content_block_index_missing"))?;
        let delta =
            delta.ok_or_else(|| provider_messages_stream_malformed_error("content_block_delta_missing"))?;
        let delta_type = delta
            .delta_type
            .as_str()
            .ok_or_else(|| provider_messages_stream_malformed_error("content_block_delta_type_missing"))?;
        let block = self
            .blocks
            .get_mut(&index)
            .ok_or_else(|| provider_messages_stream_malformed_error("content_block_index_unknown"))?;
        match (delta_type, block) {
            ("text_delta", MessagesBlock::Text { text }) => {
                let chunk = delta
                    .text
                    .as_str()
                    .ok_or_else(|| provider_messages_stream_malformed_error("text_delta_missing"))?;
                if !chunk.is_empty() {
                    text.push_str(chunk);
                    (self.on_event)(ProviderStreamEvent::OutputTextDelta { delta: chunk.to_string() });
                }
            }
            ("thinking_delta", MessagesBlock::Thinking { thinking, .. }) => {
                let chunk = delta
                    .thinking
                    .as_str()
                    .ok_or_else(|| provider_messages_stream_malformed_error("thinking_delta_missing"))?;
                if !chunk.is_empty() {
                    thinking.push_str(chunk);
                    (self.on_event)(ProviderStreamEvent::ReasoningTextDelta { delta: chunk.to_string() });
                }
            }
            ("signature_delta", MessagesBlock::Thinking { signature, .. }) => {
                let chunk = delta
                    .signature
                    .as_str()
                    .ok_or_else(|| provider_messages_stream_malformed_error("signature_delta_missing"))?;
                signature.push_str(chunk);
            }
            ("input_json_delta", MessagesBlock::ToolUse { partial_json, .. }) => {
                let chunk = delta
                    .partial_json
                    .as_str()
                    .ok_or_else(|| provider_messages_stream_malformed_error("input_json_delta_missing"))?;
                if !chunk.is_empty() {
                    partial_json.push_str(chunk);
                    (self.on_event)(ProviderStreamEvent::ToolCallDelta);
                }
            }
            ("citations_delta", _) => {}
            _ => {
                return Err(provider_messages_stream_malformed_error("content_block_delta_mismatch"));
            }
        }
        Ok(())
    }

    fn finish(
        self,
        result: Result<(), ProviderError>,
        config: &ProviderConfig,
        selection: &SelectedModel,
        endpoint: &str,
    ) -> ModelTurnOutcome {
        let stop = result.and_then(|()| {
            if !self.completed {
                return Err(stream_premature_eof_error(
                    "provider Messages stream did not contain message_stop",
                    self.received_event,
                ));
            }
            match self.stop_reason.as_deref() {
                Some("end_turn" | "tool_use" | "stop_sequence" | "pause_turn") => Ok(ModelStopKind::Stop),
                Some("refusal") => Ok(ModelStopKind::Refusal),
                Some("max_tokens") => Ok(ModelStopKind::Length),
                Some("model_context_window_exceeded") => Err(ProviderError::new(
                    ModelErrorKind::ContextLengthExceeded,
                    "provider Messages response exceeded the model context window",
                )),
                Some(other) => {
                    let other = bounded_provider_error_diagnostic(other);
                    Err(provider_response_validation_error(
                        &format!("provider Messages response reported an unsupported stop_reason: {other}"),
                        &["messages_stop_reason_unsupported"],
                    ))
                }
                None => Err(provider_response_validation_error(
                    "provider Messages stream did not report stop_reason",
                    &["messages_stop_reason_missing"],
                )),
            }
        });
        let stop = match stop {
            Ok(stop) => stop,
            Err(error) => {
                let mut partial_text = String::new();
                let mut partial_thinking = String::new();
                for block in self.blocks.into_values() {
                    match block {
                        MessagesBlock::Text { text } => partial_text.push_str(&text),
                        MessagesBlock::Thinking { thinking, .. } => partial_thinking.push_str(&thinking),
                        MessagesBlock::RedactedThinking { .. } | MessagesBlock::ToolUse { .. } => {}
                    }
                }
                return ModelTurnOutcome::failed(
                    error,
                    Message::assistant(partial_text, partial_thinking, Vec::new(), None),
                );
            }
        };
        let mut content = Vec::with_capacity(self.blocks.len());
        for block in self.blocks.into_values() {
            match block {
                MessagesBlock::Text { text } if !text.is_empty() => {
                    content.push(ContentBlock::text(text));
                }
                MessagesBlock::Thinking { thinking, signature } => {
                    let metadata = (!signature.is_empty()).then(|| {
                        let mut map = serde_json::Map::new();
                        map.insert("signature".to_string(), Value::String(signature));
                        ProviderBlockMetadata(map)
                    });
                    if !thinking.is_empty() || metadata.is_some() {
                        content.push(ContentBlock::Thinking { thinking, metadata });
                    }
                }
                MessagesBlock::RedactedThinking { fields } => {
                    content.push(ContentBlock::Thinking {
                        thinking: String::new(),
                        metadata: Some(ProviderBlockMetadata(fields)),
                    });
                }
                MessagesBlock::ToolUse { id, name, initial_input, partial_json } => {
                    let arguments = if partial_json.trim().is_empty() {
                        initial_input.unwrap_or_else(|| json!({}))
                    } else {
                        parse_tool_arguments(&partial_json)
                    };
                    content.push(ContentBlock::ToolCall(ModelToolCall {
                        tool_call_id: id,
                        tool_name: name,
                        arguments,
                        metadata: None,
                    }));
                }
                MessagesBlock::Text { .. } => {}
            }
        }
        let provider_metadata = Some(ProviderMessageMetadata {
            protocol: protocol::ProviderApiProtocol::Messages,
            provider_name: config.provider_name.clone(),
            model_name: selection.model_name.clone(),
            endpoint: endpoint.into(),
        });
        finalize_provider_response(CompletedTurn {
            assistant_message: Message::Assistant { content, provider_metadata },
            usage: self.usage.into_model_usage(),
            stop,
        })
    }
}

fn block_index(payload: &Value) -> Result<u64, ProviderError> {
    payload
        .get("index")
        .and_then(Value::as_u64)
        .ok_or_else(|| provider_messages_stream_malformed_error("content_block_index_missing"))
}

fn provider_messages_stream_malformed_error(reason: &'static str) -> ProviderError {
    provider_stream_malformed_error(MALFORMED_STREAM_MESSAGE, reason)
}

#[cfg(test)]
pub(crate) fn decode_messages_stream_chunks(
    chunks: &[&[u8]],
    config: &ProviderConfig,
    selection: &SelectedModel,
    endpoint: &str,
) -> ModelTurnOutcome {
    let mut noop = |_| {};
    let mut decoder = MessagesSseDecoder::new(&mut noop, &config.api_key);
    let result = crate::transport::stream::drive_sse_decoder_chunks(chunks, &mut decoder);
    decoder.finish(result, config, selection, endpoint)
}
