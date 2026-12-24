use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::config::selection::{ProviderConfig, SelectedModel};
use crate::error::{ModelErrorKind, ProviderError, bounded_provider_error_diagnostic};
use crate::provider::{
    ProviderStreamEvent, finalize_provider_response, parse_tool_arguments, provider_response_validation_error,
};
use crate::transport::stream::{
    SseStreamDecoder, embedded_stream_error_raw, is_json_object_bytes, json_parse_malformed_error,
    parse_sse_json_value, provider_stream_malformed_error, provider_stream_unterminated_error, raw_obj,
    raw_str, raw_u64, read_sse_stream, stream_premature_eof_error,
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
struct UsagePatch<'a> {
    #[serde(default, borrow)]
    input_tokens: Option<&'a RawValue>,
    #[serde(default, borrow)]
    cache_creation_input_tokens: Option<&'a RawValue>,
    #[serde(default, borrow)]
    cache_read_input_tokens: Option<&'a RawValue>,
    #[serde(default, borrow)]
    output_tokens: Option<&'a RawValue>,
}

#[derive(Default, Deserialize)]
struct MessagesDelta<'a> {
    #[serde(default, borrow, rename = "type")]
    delta_type: Option<&'a RawValue>,
    #[serde(default, borrow)]
    text: Option<&'a RawValue>,
    #[serde(default, borrow)]
    thinking: Option<&'a RawValue>,
    #[serde(default, borrow)]
    signature: Option<&'a RawValue>,
    #[serde(default, borrow)]
    partial_json: Option<&'a RawValue>,
    #[serde(default, borrow)]
    stop_reason: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct MessagesSseEvent<'a> {
    #[serde(default, borrow, rename = "type")]
    event_type: Option<&'a RawValue>,
    #[serde(default, borrow)]
    index: Option<&'a RawValue>,
    #[serde(default, borrow)]
    delta: Option<&'a RawValue>,
    #[serde(default, borrow)]
    message: Option<&'a RawValue>,
    #[serde(default, borrow)]
    content_block: Option<&'a RawValue>,
    #[serde(default, borrow)]
    usage: Option<&'a RawValue>,
    #[serde(default, borrow)]
    error: Option<&'a RawValue>,
}

#[derive(Default)]
struct MessagesUsageAccumulator {
    input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl MessagesUsageAccumulator {
    fn update_raw(&mut self, raw: Option<&RawValue>) -> Result<(), ProviderError> {
        let Some(usage) = raw_obj::<UsagePatch<'_>>(raw)
            .map_err(|error| json_parse_malformed_error(MALFORMED_STREAM_MESSAGE, &error))?
        else {
            return Ok(());
        };
        self.input_tokens = raw_u64(usage.input_tokens).or(self.input_tokens);
        self.cache_creation_input_tokens =
            raw_u64(usage.cache_creation_input_tokens).or(self.cache_creation_input_tokens);
        self.cache_read_input_tokens =
            raw_u64(usage.cache_read_input_tokens).or(self.cache_read_input_tokens);
        self.output_tokens = raw_u64(usage.output_tokens).or(self.output_tokens);
        Ok(())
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
    tools: crate::provider::ToolProgress,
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
        let event_type = raw_str(event.event_type)
            .ok_or_else(|| provider_messages_stream_malformed_error("event_type_missing"))?;
        match event_type.as_ref() {
            "message_start" => {
                #[derive(Deserialize)]
                struct MessageStart<'a> {
                    #[serde(default, borrow)]
                    usage: Option<&'a RawValue>,
                }
                let message = raw_obj::<MessageStart<'_>>(event.message)
                    .map_err(|error| json_parse_malformed_error(MALFORMED_STREAM_MESSAGE, &error))?
                    .ok_or_else(|| provider_messages_stream_malformed_error("message_start_missing"))?;
                self.usage.update_raw(message.usage)?;
            }
            "content_block_start" => self.handle_block_start(event.index, event.content_block)?,
            "content_block_delta" => self.handle_block_delta(event.index, event.delta)?,
            "content_block_stop" => {
                let index = raw_u64(event.index)
                    .ok_or_else(|| provider_messages_stream_malformed_error("content_block_index_missing"))?;
                if !self.blocks.contains_key(&index) {
                    return Err(provider_messages_stream_malformed_error("content_block_index_unknown"));
                }
            }
            "message_delta" => {
                self.usage.update_raw(event.usage)?;
                let delta = raw_obj::<MessagesDelta<'_>>(event.delta)
                    .map_err(|error| json_parse_malformed_error(MALFORMED_STREAM_MESSAGE, &error))?;
                if let Some(reason) = delta.and_then(|d| raw_str(d.stop_reason)) {
                    self.stop_reason = Some(reason.into_owned());
                }
            }
            "message_stop" => self.completed = true,
            "ping" => {}
            "error" => {
                return Err(embedded_stream_error_raw(
                    event.error,
                    data,
                    MALFORMED_STREAM_MESSAGE,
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
            tools: crate::provider::ToolProgress::default(),
            api_key,
            on_event,
        }
    }

    fn handle_block_start(
        &mut self,
        index: Option<&RawValue>,
        content_block: Option<&RawValue>,
    ) -> Result<(), ProviderError> {
        let index = raw_u64(index)
            .ok_or_else(|| provider_messages_stream_malformed_error("content_block_index_missing"))?;
        if self.blocks.contains_key(&index) {
            return Err(provider_messages_stream_malformed_error("content_block_index_duplicate"));
        }
        let mut content_block = raw_obj::<Map<String, Value>>(content_block)
            .map_err(|error| json_parse_malformed_error(MALFORMED_STREAM_MESSAGE, &error))?
            .ok_or_else(|| provider_messages_stream_malformed_error("content_block_missing"))?;
        let block_type = content_block
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| provider_messages_stream_malformed_error("content_block_type_missing"))?;
        let take_str = |map: &mut Map<String, Value>, key: &str| match map.remove(key) {
            Some(Value::String(s)) => Some(s),
            _ => None,
        };
        let block = match block_type {
            "text" => {
                let text = take_str(&mut content_block, "text").unwrap_or_default();
                if !text.is_empty() {
                    (self.on_event)(ProviderStreamEvent::OutputTextDelta { delta: text.clone() });
                }
                MessagesBlock::Text { text }
            }
            "thinking" => {
                let thinking = take_str(&mut content_block, "thinking").unwrap_or_default();
                let signature = take_str(&mut content_block, "signature").unwrap_or_default();
                if !thinking.is_empty() {
                    (self.on_event)(ProviderStreamEvent::ReasoningTextDelta { delta: thinking.clone() });
                }
                MessagesBlock::Thinking { thinking, signature }
            }
            "redacted_thinking" => MessagesBlock::RedactedThinking { fields: content_block },
            "tool_use" => {
                let id = take_str(&mut content_block, "id")
                    .ok_or_else(|| provider_messages_stream_malformed_error("tool_use_id_missing"))?;
                let name = take_str(&mut content_block, "name")
                    .ok_or_else(|| provider_messages_stream_malformed_error("tool_use_name_missing"))?;
                let initial_input = content_block.remove("input").filter(Value::is_object);
                self.tools.start(index, name.clone());
                (self.on_event)(ProviderStreamEvent::ToolCallDelta(None));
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
        index: Option<&RawValue>,
        delta: Option<&RawValue>,
    ) -> Result<(), ProviderError> {
        let index = raw_u64(index)
            .ok_or_else(|| provider_messages_stream_malformed_error("content_block_index_missing"))?;
        let delta = raw_obj::<MessagesDelta<'_>>(delta)
            .map_err(|error| json_parse_malformed_error(MALFORMED_STREAM_MESSAGE, &error))?
            .ok_or_else(|| provider_messages_stream_malformed_error("content_block_delta_missing"))?;
        let delta_type = raw_str(delta.delta_type)
            .ok_or_else(|| provider_messages_stream_malformed_error("content_block_delta_type_missing"))?;
        let block = self
            .blocks
            .get_mut(&index)
            .ok_or_else(|| provider_messages_stream_malformed_error("content_block_index_unknown"))?;
        match (delta_type.as_ref(), block) {
            ("text_delta", MessagesBlock::Text { text }) => {
                let chunk = raw_str(delta.text)
                    .ok_or_else(|| provider_messages_stream_malformed_error("text_delta_missing"))?;
                if !chunk.is_empty() {
                    text.push_str(&chunk);
                    (self.on_event)(ProviderStreamEvent::OutputTextDelta { delta: chunk.into_owned() });
                }
            }
            ("thinking_delta", MessagesBlock::Thinking { thinking, .. }) => {
                let chunk = raw_str(delta.thinking)
                    .ok_or_else(|| provider_messages_stream_malformed_error("thinking_delta_missing"))?;
                if !chunk.is_empty() {
                    thinking.push_str(&chunk);
                    (self.on_event)(ProviderStreamEvent::ReasoningTextDelta { delta: chunk.into_owned() });
                }
            }
            ("signature_delta", MessagesBlock::Thinking { signature, .. }) => {
                let chunk = raw_str(delta.signature)
                    .ok_or_else(|| provider_messages_stream_malformed_error("signature_delta_missing"))?;
                signature.push_str(&chunk);
            }
            ("input_json_delta", MessagesBlock::ToolUse { partial_json, .. }) => {
                let chunk = raw_str(delta.partial_json)
                    .ok_or_else(|| provider_messages_stream_malformed_error("input_json_delta_missing"))?;
                if !chunk.is_empty() {
                    partial_json.push_str(&chunk);
                    (self.on_event)(self.tools.delta(index, &chunk));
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
