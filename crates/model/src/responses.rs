mod stream;

pub(crate) use self::stream::read_responses_sse_stream;
#[cfg(test)]
pub(crate) use stream::decode_responses_stream_chunks;

use serde_json::{Value, json};

use crate::config::selection::{ProviderConfig, SelectedModel};
use crate::error::{
    ModelErrorKind, ProviderError, bounded_provider_error_diagnostic, provider_embedded_error,
    provider_error_fields,
};
use crate::provider::{
    finalize_provider_response, image_data_url, message_metadata_for, parse_tool_call_arguments,
    provider_response_validation_error, reasoning_wire_decision, serialize_tool_call_arguments,
    split_leading_instructions,
};
use crate::types::{
    CompletedTurn, ContentBlock, Message, ModelStopKind, ModelToolCall, ModelTurnOutcome, ModelTurnRequest,
    ModelUsage, ProviderBlockMetadata, ProviderMessageMetadata, push_non_empty_text,
};

pub(crate) fn openai_responses_stream_request_payload(
    request: &ModelTurnRequest,
    selection: &SelectedModel,
    provider_name: &str,
    endpoint: &str,
) -> Result<Value, ProviderError> {
    let (instructions, input) =
        openai_responses_input(&request.messages, &request.images, selection, provider_name, endpoint)?;
    let mut payload = json!({
        "model": selection.model_name,
        "stream": true,
        "store": false,
        "include": ["reasoning.encrypted_content"],
    });
    payload["input"] = Value::Array(input);
    let reasoning = reasoning_wire_decision(selection);
    if let Some(instructions) = instructions {
        payload["instructions"] = Value::String(instructions);
    }
    if let Some(prompt_cache_key) = request.prompt_cache_key.as_deref().filter(|key| !key.trim().is_empty()) {
        payload["prompt_cache_key"] = json!(prompt_cache_key);
    }
    payload["max_output_tokens"] = json!(request.max_output_tokens);
    if !request.tools.is_empty() {
        payload["tools"] = Value::Array(
            request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "name": tool.name,
                        "description": tool.description,
                        "parameters": tool.parameters_schema,
                        // 保留工具允许省略的参数，避免 Responses 自动改写为 strict schema。
                        "strict": false,
                    })
                })
                .collect(),
        );
    }
    match reasoning.enabled {
        Some(true) => {
            if let Some(effort) = reasoning.effort {
                payload["reasoning"] = json!({"effort": effort, "summary": "auto"});
            }
        }
        Some(false) => {
            payload["reasoning"] = json!({"effort": "none"});
        }
        None => {}
    }
    Ok(payload)
}

pub(crate) fn parse_openai_responses_response(
    config: &ProviderConfig,
    mut payload: Value,
    model_name: &str,
    endpoint: &str,
) -> Result<ModelTurnOutcome, ProviderError> {
    if let Some(error) = payload.get("error").filter(|error| !error.is_null()) {
        return Err(provider_embedded_error(
            &provider_error_fields(error),
            "provider Responses payload contained an error",
            &config.api_key,
        ));
    }
    let status = payload.get("status").and_then(Value::as_str);
    let incomplete_reason = payload
        .get("incomplete_details")
        .and_then(|details| details.get("reason"))
        .and_then(Value::as_str);
    let length_truncated = status == Some("incomplete") && incomplete_reason == Some("max_output_tokens");
    if status != Some("completed") && !length_truncated {
        if incomplete_reason == Some("content_filter") {
            return Err(ProviderError::new(
                ModelErrorKind::Other,
                "provider Responses response was stopped by content filter",
            ));
        }
        let status = status.map(bounded_provider_error_diagnostic).filter(|s| !s.is_empty());
        let reason = incomplete_reason.map(bounded_provider_error_diagnostic).filter(|s| !s.is_empty());
        return Err(provider_response_validation_error(
            &format!(
                "provider Responses payload was not completed (status: {}, reason: {})",
                status.as_deref().unwrap_or("missing"),
                reason.as_deref().unwrap_or("unknown")
            ),
            &["responses_status_not_completed"],
        ));
    }
    let Some(Value::Array(output)) = payload.get_mut("output").map(std::mem::take) else {
        return Err(provider_response_validation_error(
            "provider Responses payload missing output items",
            &["responses_output_missing"],
        ));
    };
    let mut content = Vec::new();
    let mut has_refusal = false;
    for item in output {
        let Value::Object(mut item) = item else {
            return Err(provider_response_validation_error(
                "provider Responses output item type was missing",
                &["responses_output_item_type_missing"],
            ));
        };
        let Some(item_type) = item.get("type").and_then(Value::as_str) else {
            return Err(provider_response_validation_error(
                "provider Responses output item type was missing",
                &["responses_output_item_type_missing"],
            ));
        };
        let block = match item_type {
            "message" => {
                let (text, item_refusal) =
                    parse_responses_message_content(item.remove("content")).map_err(|evidence| {
                        provider_response_validation_error(
                            "provider Responses message content was invalid",
                            &[evidence],
                        )
                    })?;
                has_refusal |= item_refusal;
                ContentBlock::Text {
                    text,
                    metadata: Some(ProviderBlockMetadata(item)),
                    cache_breakpoint: false,
                }
            }
            "function_call" => {
                let arguments = parse_tool_call_arguments(item.get("arguments"))?;
                ContentBlock::ToolCall(ModelToolCall {
                    tool_call_id: item.get("call_id").and_then(Value::as_str).unwrap_or_default().into(),
                    tool_name: item.get("name").and_then(Value::as_str).unwrap_or_default().into(),
                    arguments,
                    metadata: Some(block_metadata(item, &["call_id", "name", "arguments"])),
                })
            }
            "reasoning" => {
                if item.get("id").and_then(Value::as_str).is_none_or(str::is_empty) {
                    return Err(provider_response_validation_error(
                        "provider Responses reasoning item id was missing",
                        &["responses_reasoning_item_id_missing"],
                    ));
                }
                let mut thinking = String::new();
                for text in item
                    .get("summary")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|part| part.get("type").and_then(Value::as_str) == Some("summary_text"))
                    .filter_map(|part| part.get("text").and_then(Value::as_str))
                    .filter(|text| !text.is_empty())
                {
                    thinking.push_str(summary_part_separator(&thinking, text));
                    thinking.push_str(text);
                }
                ContentBlock::Thinking {
                    thinking,
                    metadata: Some(block_metadata(item, &["summary"])),
                }
            }
            _ => continue,
        };
        content.push(block);
    }
    let provider_metadata = Some(ProviderMessageMetadata {
        protocol: protocol::ProviderApiProtocol::Responses,
        provider_name: config.provider_name.clone(),
        model_name: model_name.into(),
        endpoint: endpoint.into(),
    });
    let stop = if length_truncated {
        ModelStopKind::Length
    } else if has_refusal {
        ModelStopKind::Refusal
    } else {
        ModelStopKind::Stop
    };
    Ok(finalize_provider_response(CompletedTurn {
        assistant_message: Message::Assistant { content, provider_metadata },
        usage: parse_responses_usage(payload.get("usage")),
        stop,
    }))
}

fn parse_responses_usage(usage: Option<&Value>) -> Option<ModelUsage> {
    let usage = usage?;
    let count = |value: Option<&Value>| value.and_then(Value::as_u64);
    let input_tokens = count(usage.get("input_tokens"))?;
    let output_tokens = count(usage.get("output_tokens"))?;
    Some(ModelUsage {
        input_tokens,
        output_tokens,
        total_tokens: count(usage.get("total_tokens"))
            .unwrap_or_else(|| input_tokens.saturating_add(output_tokens)),
        cached_input_tokens: count(usage.pointer("/input_tokens_details/cached_tokens")),
    })
}

fn parse_responses_message_content(content: Option<Value>) -> Result<(String, bool), &'static str> {
    match content {
        None | Some(Value::Null) => Err("responses_message_content_missing"),
        Some(Value::String(text)) => Ok((text, false)),
        Some(Value::Array(parts)) => {
            let mut content = String::new();
            let mut refusal = false;
            for mut part in parts {
                let key = match part.get("type").and_then(Value::as_str) {
                    Some("text" | "output_text") => "text",
                    Some("refusal") => {
                        refusal = true;
                        "refusal"
                    }
                    _ => return Err("responses_message_content_part_unsupported"),
                };
                let Some(Value::String(text)) = part.get_mut(key).map(Value::take) else {
                    return Err("responses_message_content_text_missing");
                };
                if content.is_empty() {
                    content = text;
                } else {
                    content.push_str(&text);
                }
            }
            Ok((content, refusal))
        }
        Some(_) => Err("responses_message_content_invalid"),
    }
}

pub(crate) fn openai_responses_input(
    messages: &[Message],
    images: &std::collections::HashMap<String, std::sync::Arc<str>>,
    selection: &SelectedModel,
    provider_name: &str,
    endpoint: &str,
) -> Result<(Option<String>, Vec<Value>), ProviderError> {
    let (instructions, rest) = split_leading_instructions(messages);
    let mut items = Vec::new();
    for message in rest {
        match message {
            Message::ToolResult { tool_call_id, is_error, .. } => {
                let mut item = json!({
                    "type": "function_call_output",
                    "call_id": tool_call_id,
                });
                item["output"] = responses_content(message, images, *is_error)?;
                items.push(item);
            }
            Message::Assistant { content, .. } => {
                let same_provider =
                    message_metadata_for(message, selection, provider_name, endpoint).is_some();
                let dropped_reasoning = same_provider
                    && content.iter().any(|block| {
                        matches!(
                            block,
                            ContentBlock::Thinking { metadata, .. }
                                if !has_replayable_reasoning(metadata.as_ref())
                        )
                    });
                for block in content {
                    let (fields, metadata): (Vec<(&str, Value)>, Option<&ProviderBlockMetadata>) = match block
                    {
                        ContentBlock::Text { text, metadata, .. } => (
                            vec![
                                ("type", json!("message")),
                                ("role", json!("assistant")),
                                ("content", json!([{"type": "output_text", "text": text}])),
                            ],
                            metadata.as_ref(),
                        ),
                        ContentBlock::Thinking { thinking, metadata }
                            if same_provider && has_replayable_reasoning(metadata.as_ref()) =>
                        {
                            let summary = if thinking.is_empty() {
                                vec![]
                            } else {
                                vec![json!({"type": "summary_text", "text": thinking})]
                            };
                            (
                                vec![("type", json!("reasoning")), ("summary", Value::Array(summary))],
                                metadata.as_ref(),
                            )
                        }
                        ContentBlock::ToolCall(call) => (
                            vec![
                                ("type", json!("function_call")),
                                ("call_id", json!(call.tool_call_id)),
                                ("name", json!(call.tool_name)),
                                ("arguments", Value::String(serialize_tool_call_arguments(&call.arguments))),
                            ],
                            call.metadata.as_ref(),
                        ),
                        ContentBlock::Thinking { .. } | ContentBlock::Image(_) => continue,
                    };
                    let mut map = if same_provider {
                        metadata.map(|meta| meta.0.clone()).unwrap_or_default()
                    } else {
                        serde_json::Map::new()
                    };
                    if dropped_reasoning && !matches!(block, ContentBlock::Thinking { .. }) {
                        map.remove("id");
                    }
                    for (key, value) in fields {
                        map.insert(key.to_string(), value);
                    }
                    items.push(Value::Object(map));
                }
            }
            Message::Developer { .. } | Message::User { .. } | Message::Notification { .. } => {
                let role = if matches!(message, Message::Developer { .. }) {
                    "system"
                } else {
                    "user"
                };
                let mut item = json!({"type": "message", "role": role});
                item["content"] = responses_content(message, images, false)?;
                items.push(item);
            }
        }
    }
    Ok((instructions, items))
}

fn has_replayable_reasoning(metadata: Option<&ProviderBlockMetadata>) -> bool {
    let Some(meta) = metadata else {
        return false;
    };
    let has_encrypted =
        meta.0.get("encrypted_content").and_then(Value::as_str).is_some_and(|enc| !enc.is_empty());
    let has_content = match meta.0.get("content") {
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        _ => false,
    };
    has_encrypted || has_content
}

fn responses_content(
    message: &Message,
    images: &std::collections::HashMap<String, std::sync::Arc<str>>,
    is_tool_error: bool,
) -> Result<Value, ProviderError> {
    let mut text = if is_tool_error {
        "[Tool error]".to_string()
    } else {
        String::new()
    };
    let mut image_parts = Vec::new();
    for block in message.content() {
        match block {
            ContentBlock::Text { text: part, .. } => push_non_empty_text(&mut text, part),
            ContentBlock::Image(image) => {
                let url = image_data_url(images, &image.id)?;
                image_parts.push(json!({"type": "input_image", "image_url": url}));
            }
            ContentBlock::Thinking { .. } | ContentBlock::ToolCall(_) => {}
        }
    }
    if image_parts.is_empty() {
        return Ok(Value::String(text));
    }
    let mut parts = Vec::with_capacity(1 + image_parts.len());
    let mut input = json!({"type": "input_text"});
    input["text"] = Value::String(text);
    parts.push(input);
    parts.extend(image_parts);
    Ok(Value::Array(parts))
}

fn summary_part_separator(existing: &str, next: &str) -> &'static str {
    if existing.is_empty()
        || next.is_empty()
        || existing.ends_with("\n\n")
        || next.starts_with("\n\n")
        || (existing.ends_with('\n') && next.starts_with('\n'))
    {
        ""
    } else if existing.ends_with('\n') || next.starts_with('\n') {
        "\n"
    } else {
        "\n\n"
    }
}

fn block_metadata(
    mut fields: serde_json::Map<String, Value>,
    content_fields: &[&str],
) -> ProviderBlockMetadata {
    for field in content_fields {
        fields.remove(*field);
    }
    ProviderBlockMetadata(fields)
}
