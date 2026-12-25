mod stream;

pub(crate) use self::stream::read_responses_sse_stream;
#[cfg(test)]
pub(crate) use stream::decode_responses_stream_chunks;

use std::borrow::Cow;

use serde::Serialize;
use serde::ser::SerializeMap;
use serde_json::{Map, Value};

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

#[derive(Serialize)]
struct WireResponsesPayload<'a> {
    model: &'a str,
    stream: bool,
    store: bool,
    include: [&'static str; 1],
    input: Vec<WireResponsesItem<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_cache_key: Option<&'a str>,
    max_output_tokens: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireResponsesTool<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<WireResponsesReasoning<'a>>,
}

#[derive(Serialize)]
struct WireResponsesTool<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    name: &'a str,
    description: &'a str,
    parameters: &'a Value,
    // 保留工具允许省略的参数，避免 Responses 自动改写为 strict schema。
    strict: bool,
}

#[derive(Serialize)]
struct WireResponsesReasoning<'a> {
    effort: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<&'static str>,
}

#[derive(Serialize)]
struct WireOutputText<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    text: &'a str,
}

#[derive(Serialize)]
#[serde(tag = "type")]
enum WireInputPart<'a> {
    #[serde(rename = "input_text")]
    Text { text: Cow<'a, str> },
    #[serde(rename = "input_image")]
    Image { image_url: &'a str },
}

#[derive(Serialize)]
#[serde(untagged)]
enum WireResponsesContent<'a> {
    Text(Cow<'a, str>),
    Parts(Vec<WireInputPart<'a>>),
}

enum WireResponsesItem<'a> {
    FunctionCallOutput {
        call_id: &'a str,
        output: WireResponsesContent<'a>,
    },
    InputMessage {
        role: &'static str,
        content: WireResponsesContent<'a>,
    },
    AssistantMessage {
        text: &'a str,
        metadata: Option<&'a Map<String, Value>>,
        drop_id: bool,
    },
    Reasoning {
        thinking: &'a str,
        metadata: Option<&'a Map<String, Value>>,
    },
    FunctionCall {
        call_id: &'a str,
        name: &'a str,
        arguments: String,
        metadata: Option<&'a Map<String, Value>>,
        drop_id: bool,
    },
}

fn serialize_metadata_entries<S: serde::ser::SerializeMap>(
    map: &mut S,
    metadata: Option<&Map<String, Value>>,
    drop_id: bool,
    overridden: &[&str],
) -> Result<(), S::Error> {
    if let Some(meta) = metadata {
        for (key, value) in meta {
            if (drop_id && key == "id") || overridden.contains(&key.as_str()) {
                continue;
            }
            map.serialize_entry(key, value)?;
        }
    }
    Ok(())
}

impl Serialize for WireResponsesItem<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::FunctionCallOutput { call_id, output } => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("type", "function_call_output")?;
                map.serialize_entry("call_id", call_id)?;
                map.serialize_entry("output", output)?;
                map.end()
            }
            Self::InputMessage { role, content } => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("type", "message")?;
                map.serialize_entry("role", role)?;
                map.serialize_entry("content", content)?;
                map.end()
            }
            Self::AssistantMessage { text, metadata, drop_id } => {
                let mut map = serializer.serialize_map(None)?;
                serialize_metadata_entries(&mut map, *metadata, *drop_id, &["type", "role", "content"])?;
                map.serialize_entry("type", "message")?;
                map.serialize_entry("role", "assistant")?;
                map.serialize_entry("content", &[WireOutputText { kind: "output_text", text }])?;
                map.end()
            }
            Self::Reasoning { thinking, metadata } => {
                let mut map = serializer.serialize_map(None)?;
                serialize_metadata_entries(&mut map, *metadata, false, &["type", "summary"])?;
                map.serialize_entry("type", "reasoning")?;
                if thinking.is_empty() {
                    map.serialize_entry("summary", &[] as &[WireOutputText<'_>])?;
                } else {
                    map.serialize_entry(
                        "summary",
                        &[WireOutputText { kind: "summary_text", text: thinking }],
                    )?;
                }
                map.end()
            }
            Self::FunctionCall {
                call_id,
                name,
                arguments,
                metadata,
                drop_id,
            } => {
                let mut map = serializer.serialize_map(None)?;
                serialize_metadata_entries(
                    &mut map,
                    *metadata,
                    *drop_id,
                    &["type", "call_id", "name", "arguments"],
                )?;
                map.serialize_entry("type", "function_call")?;
                map.serialize_entry("call_id", call_id)?;
                map.serialize_entry("name", name)?;
                map.serialize_entry("arguments", arguments)?;
                map.end()
            }
        }
    }
}

pub(crate) fn encode_openai_responses_stream_request(
    request: &ModelTurnRequest,
    selection: &SelectedModel,
    provider_name: &str,
    endpoint: &str,
) -> Result<Vec<u8>, ProviderError> {
    let (instructions, input) =
        openai_responses_input(&request.messages, &request.images, selection, provider_name, endpoint)?;
    let reasoning_decision = reasoning_wire_decision(selection);
    let reasoning = match reasoning_decision.enabled {
        Some(true) => reasoning_decision
            .effort
            .map(|effort| WireResponsesReasoning { effort, summary: Some("auto") }),
        Some(false) => Some(WireResponsesReasoning { effort: "none", summary: None }),
        None => None,
    };
    let tools = request
        .tools
        .iter()
        .map(|tool| WireResponsesTool {
            kind: "function",
            name: &tool.name,
            description: &tool.description,
            parameters: &tool.parameters_schema,
            strict: false,
        })
        .collect();
    let payload = WireResponsesPayload {
        model: &selection.model_name,
        stream: true,
        store: false,
        include: ["reasoning.encrypted_content"],
        input,
        instructions,
        prompt_cache_key: request.prompt_cache_key.as_deref().filter(|key| !key.trim().is_empty()),
        max_output_tokens: request.max_output_tokens,
        tools,
        reasoning,
    };
    serde_json::to_vec(&payload).map_err(|error| {
        ProviderError::new(ModelErrorKind::Other, format!("failed to encode request: {error}"))
    })
}

#[cfg(test)]
pub(crate) fn openai_responses_stream_request_payload(
    request: &ModelTurnRequest,
    selection: &SelectedModel,
    provider_name: &str,
    endpoint: &str,
) -> Result<Value, ProviderError> {
    let bytes = encode_openai_responses_stream_request(request, selection, provider_name, endpoint)?;
    serde_json::from_slice(&bytes).map_err(|error| {
        ProviderError::new(ModelErrorKind::Other, format!("failed to decode test payload: {error}"))
    })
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

fn openai_responses_input<'a>(
    messages: &'a [Message],
    images: &'a std::collections::HashMap<String, std::sync::Arc<str>>,
    selection: &SelectedModel,
    provider_name: &str,
    endpoint: &str,
) -> Result<(Option<String>, Vec<WireResponsesItem<'a>>), ProviderError> {
    let (instructions, rest) = split_leading_instructions(messages);
    let mut items = Vec::with_capacity(rest.len());
    for message in rest {
        match message {
            Message::ToolResult { tool_call_id, is_error, .. } => {
                items.push(WireResponsesItem::FunctionCallOutput {
                    call_id: tool_call_id,
                    output: responses_content(message, images, *is_error)?,
                });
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
                    match block {
                        ContentBlock::Text { text, metadata, .. } => {
                            items.push(WireResponsesItem::AssistantMessage {
                                text,
                                metadata: same_provider.then(|| metadata.as_ref().map(|m| &m.0)).flatten(),
                                drop_id: dropped_reasoning,
                            });
                        }
                        ContentBlock::Thinking { thinking, metadata }
                            if same_provider && has_replayable_reasoning(metadata.as_ref()) =>
                        {
                            items.push(WireResponsesItem::Reasoning {
                                thinking,
                                metadata: metadata.as_ref().map(|m| &m.0),
                            });
                        }
                        ContentBlock::ToolCall(call) => {
                            items.push(WireResponsesItem::FunctionCall {
                                call_id: &call.tool_call_id,
                                name: &call.tool_name,
                                arguments: serialize_tool_call_arguments(&call.arguments),
                                metadata: same_provider
                                    .then(|| call.metadata.as_ref().map(|m| &m.0))
                                    .flatten(),
                                drop_id: dropped_reasoning,
                            });
                        }
                        ContentBlock::Thinking { .. } | ContentBlock::Image(_) => {}
                    }
                }
            }
            Message::Developer { .. } | Message::User { .. } | Message::Notification { .. } => {
                let role = if matches!(message, Message::Developer { .. }) {
                    "system"
                } else {
                    "user"
                };
                items.push(WireResponsesItem::InputMessage {
                    role,
                    content: responses_content(message, images, false)?,
                });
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

fn responses_content<'a>(
    message: &'a Message,
    images: &'a std::collections::HashMap<String, std::sync::Arc<str>>,
    is_tool_error: bool,
) -> Result<WireResponsesContent<'a>, ProviderError> {
    let mut single: Option<&'a str> = None;
    let mut joined: Option<String> = is_tool_error.then(|| "[Tool error]".to_string());
    let mut image_parts = Vec::new();
    for block in message.content() {
        match block {
            ContentBlock::Text { text: part, .. } if !part.is_empty() => {
                if let Some(buf) = &mut joined {
                    push_non_empty_text(buf, part);
                } else if let Some(first) = single {
                    let mut buf = String::with_capacity(first.len() + part.len() + 2);
                    buf.push_str(first);
                    push_non_empty_text(&mut buf, part);
                    joined = Some(buf);
                } else {
                    single = Some(part.as_str());
                }
            }
            ContentBlock::Image(image) => {
                let url = image_data_url(images, &image.id)?;
                image_parts.push(WireInputPart::Image { image_url: url });
            }
            ContentBlock::Text { .. } | ContentBlock::Thinking { .. } | ContentBlock::ToolCall(_) => {}
        }
    }
    let text = if let Some(buf) = joined {
        Cow::Owned(buf)
    } else if let Some(first) = single {
        Cow::Borrowed(first)
    } else {
        Cow::Borrowed("")
    };
    if image_parts.is_empty() {
        return Ok(WireResponsesContent::Text(text));
    }
    let mut parts = Vec::with_capacity(1 + image_parts.len());
    parts.push(WireInputPart::Text { text });
    parts.extend(image_parts);
    Ok(WireResponsesContent::Parts(parts))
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
