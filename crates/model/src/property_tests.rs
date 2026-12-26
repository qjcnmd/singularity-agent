use std::collections::{HashMap, HashSet};

use proptest::prelude::*;
use protocol::ProviderApiProtocol;
use serde_json::{Map, Value, json};

use crate::config::selection::SelectedModel;
use crate::error::{ModelErrorKind, ProviderError};
use crate::messages::messages_stream_request_payload;
use crate::responses::openai_responses_stream_request_payload;
use crate::transport::stream::{SseStreamDecoder, drive_sse_decoder_chunks};
use crate::types::{
    ContentBlock, Message, ModelStopKind, ModelToolCall, ModelTurnOutcome, ModelTurnRequest, ModelUsage,
    ProviderBlockMetadata, ProviderMessageMetadata,
};

#[derive(Default)]
struct RecordingSseDecoder {
    events: Vec<Vec<u8>>,
}

impl SseStreamDecoder for RecordingSseDecoder {
    fn frame_malformed(reason: &'static str) -> ProviderError {
        ProviderError::new(ModelErrorKind::Other, reason)
    }

    fn frame_unterminated(&self) -> ProviderError {
        ProviderError::new(ModelErrorKind::Other, "unterminated")
    }

    fn dispatch_event(&mut self, data: &[u8]) -> Result<(), ProviderError> {
        self.events.push(data.to_vec());
        Ok(())
    }

    fn protocol_complete(&self) -> bool {
        false
    }
}

fn collect_sse_chunks(chunks: &[&[u8]]) -> (Vec<Vec<u8>>, bool) {
    let mut decoder = RecordingSseDecoder::default();
    let errored = drive_sse_decoder_chunks(chunks, &mut decoder).is_err();
    (decoder.events, errored)
}

const OTHER_MSG_SIG: &str = "PRIVATE_OTHER_MESSAGES_SIG_DO_NOT_LEAK";
const OTHER_RESP_ENC: &str = "PRIVATE_OTHER_RESPONSES_ENC_DO_NOT_LEAK";

fn split_by_sizes<'a>(bytes: &'a [u8], sizes: &[usize]) -> Vec<&'a [u8]> {
    let mut chunks = Vec::new();
    let mut offset = 0;
    let mut idx = 0;
    while offset < bytes.len() {
        let step = sizes.get(idx).copied().unwrap_or(1).max(1);
        let end = (offset + step).min(bytes.len());
        chunks.push(&bytes[offset..end]);
        offset = end;
        idx += 1;
    }
    chunks
}

#[derive(Debug, Clone)]
enum TurnStep {
    User(String),
    Notification(String),
    Developer(String),
    Assistant {
        text: Option<String>,
        thinking: Option<String>,
        redacted: bool,
        same_provider: bool,
        tool_count: usize,
    },
}

fn non_empty_text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just('a'),
            Just('Z'),
            Just('0'),
            Just(' '),
            Just('\n'),
            Just('中'),
            Just('文'),
            Just('🚀'),
        ],
        1..24,
    )
    .prop_map(|chars| {
        let s: String = chars.into_iter().collect();
        if s.trim().is_empty() { "x".to_string() } else { s }
    })
}

fn turn_step_strategy() -> impl Strategy<Value = TurnStep> {
    prop_oneof![
        non_empty_text().prop_map(TurnStep::User),
        non_empty_text().prop_map(TurnStep::Notification),
        non_empty_text().prop_map(TurnStep::Developer),
        (
            prop::option::of(non_empty_text()),
            prop::option::of(non_empty_text()),
            any::<bool>(),
            any::<bool>(),
            0usize..=3,
        )
            .prop_map(|(text, thinking, redacted, same_provider, tool_count)| {
                let text = if text.is_none() && thinking.is_none() && tool_count == 0 {
                    Some("fallback reply".to_string())
                } else {
                    text
                };
                TurnStep::Assistant {
                    text,
                    thinking,
                    redacted,
                    same_provider,
                    tool_count,
                }
            }),
    ]
}

fn build_conversation(
    leading_devs: Vec<String>,
    steps: Vec<TurnStep>,
    protocol: ProviderApiProtocol,
    provider_name: &str,
    model_name: &str,
    endpoint: &str,
) -> Vec<Message> {
    let mut messages: Vec<Message> = leading_devs.into_iter().map(Message::developer).collect();
    let mut call_seq = 0usize;
    for step in steps {
        match step {
            TurnStep::User(t) => messages.push(Message::user(t)),
            TurnStep::Notification(t) => {
                messages.push(Message::Notification { content: vec![ContentBlock::text(t)] });
            }
            TurnStep::Developer(t) => messages.push(Message::developer(t)),
            TurnStep::Assistant {
                text,
                thinking,
                redacted,
                same_provider,
                tool_count,
            } => {
                let mut content = Vec::new();
                if let Some(thought) = thinking {
                    let mut meta = Map::new();
                    match protocol {
                        ProviderApiProtocol::Messages => {
                            if redacted {
                                let data = if same_provider {
                                    "redacted_same"
                                } else {
                                    OTHER_MSG_SIG
                                };
                                meta.insert("type".into(), json!("redacted_thinking"));
                                meta.insert("data".into(), json!(data));
                            } else {
                                let sig = if same_provider { "sig_same" } else { OTHER_MSG_SIG };
                                meta.insert("signature".into(), json!(sig));
                            }
                        }
                        ProviderApiProtocol::Responses => {
                            let enc = if same_provider { "enc_same" } else { OTHER_RESP_ENC };
                            meta.insert("id".into(), json!("rs_prop_1"));
                            meta.insert("encrypted_content".into(), json!(enc));
                        }
                    }
                    content.push(ContentBlock::Thinking {
                        thinking: if protocol == ProviderApiProtocol::Messages && redacted {
                            String::new()
                        } else {
                            thought
                        },
                        metadata: Some(ProviderBlockMetadata(meta)),
                    });
                }
                if let Some(body) = text {
                    content.push(ContentBlock::text(body));
                }
                let mut call_ids = Vec::new();
                for _ in 0..tool_count {
                    call_seq += 1;
                    let id = format!("call_{call_seq}");
                    content.push(ContentBlock::ToolCall(ModelToolCall {
                        tool_call_id: id.clone(),
                        tool_name: "demo_tool".to_string(),
                        arguments: json!({ "seq": call_seq }),
                        metadata: None,
                    }));
                    call_ids.push(id);
                }
                let provider_metadata = Some(if same_provider {
                    ProviderMessageMetadata {
                        protocol,
                        provider_name: provider_name.into(),
                        model_name: model_name.into(),
                        endpoint: endpoint.into(),
                    }
                } else {
                    let suffix = match protocol {
                        ProviderApiProtocol::Messages => "/v1/messages",
                        ProviderApiProtocol::Responses => "/v1/responses",
                    };
                    ProviderMessageMetadata {
                        protocol,
                        provider_name: "other-provider".into(),
                        model_name: "other-model".into(),
                        endpoint: format!("https://other.example{suffix}"),
                    }
                });
                messages.push(Message::Assistant { content, provider_metadata });
                for id in call_ids {
                    messages.push(Message::ToolResult {
                        content: vec![ContentBlock::text(format!("result for {id}"))],
                        tool_call_id: id,
                        is_error: false,
                    });
                }
            }
        }
    }
    messages.push(Message::user("final user prompt"));
    messages
}

fn count_cache_control(value: &Value) -> usize {
    match value {
        Value::Object(map) => {
            usize::from(map.contains_key("cache_control"))
                + map.values().map(count_cache_control).sum::<usize>()
        }
        Value::Array(items) => items.iter().map(count_cache_control).sum(),
        _ => 0,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn sse_frame_decoder_rfc_space_stripping_chunking_and_unclosed_tail(
        events in prop::collection::vec(
            prop::collection::vec(
                (
                    prop_oneof![Just(""), Just(" "), Just("  ")],
                    "[a-zA-Z0-9_:{}\" 中🚀-]{0,20}",
                ),
                1..=3,
            ),
            1..=6,
        ),
        eol in prop_oneof![Just("\n"), Just("\r\n"), Just("\r")],
        with_bom in any::<bool>(),
        terminate_last_event in any::<bool>(),
        unclosed_tail in any::<bool>(),
        chunk_sizes in prop::collection::vec(1usize..=13, 1..=32),
    ) {
        let mut raw = Vec::new();
        if with_bom {
            raw.extend_from_slice(b"\xEF\xBB\xBF");
        }
        let mut expected_events: Vec<Vec<u8>> = Vec::new();
        let mut last_has_data = false;
        for (idx, lines) in events.iter().enumerate() {
            if idx != 0 || !with_bom {
                raw.extend_from_slice(format!(":keepalive{eol}event: message{eol}").as_bytes());
            }
            let mut joined = String::new();
            for (prefix, body) in lines {
                let raw_val = format!("{prefix}{body}");
                raw.extend_from_slice(format!("data:{raw_val}{eol}").as_bytes());
                let stripped = raw_val.strip_prefix(' ').unwrap_or(&raw_val);
                if !joined.is_empty() {
                    joined.push('\n');
                }
                joined.push_str(stripped);
            }
            if idx + 1 < events.len() || terminate_last_event || unclosed_tail {
                raw.extend_from_slice(eol.as_bytes());
            }
            last_has_data = !joined.is_empty();
            if last_has_data {
                expected_events.push(joined.into_bytes());
            }
        }
        if unclosed_tail {
            raw.extend_from_slice(b"data:unterminated");
        }

        let chunks = split_by_sizes(&raw, &chunk_sizes);
        let (streamed, streamed_err) = collect_sse_chunks(&chunks);
        let (whole, whole_err) = collect_sse_chunks(&[&raw]);
        prop_assert_eq!(&streamed, &whole);
        prop_assert_eq!(streamed_err, whole_err);
        prop_assert_eq!(streamed, expected_events);
        prop_assert_eq!(streamed_err, unclosed_tail || (!terminate_last_event && last_has_data));
    }

    #[test]
    fn sse_frame_decoder_never_panics_on_arbitrary_bytes(
        bytes in prop::collection::vec(any::<u8>(), 0..512),
        chunk_sizes in prop::collection::vec(1usize..=17, 1..=32),
    ) {
        let chunks = split_by_sizes(&bytes, &chunk_sizes);
        let _ = collect_sse_chunks(&chunks);
    }

    #[test]
    fn messages_encoding_preserves_protocol_invariants(
        leading_devs in prop::collection::vec(non_empty_text(), 0..=3),
        steps in prop::collection::vec(turn_step_strategy(), 0..=10),
    ) {
        let provider_name = "primary";
        let model_name = "demo";
        let endpoint = "https://primary.example/v1/messages";
        let selection = SelectedModel {
            model_name: model_name.into(),
            protocol: ProviderApiProtocol::Messages,
            max_context_tokens: 64_000,
            max_output_tokens: 4096,
            reasoning_variant: Some("high".into()),
        };
        let messages = build_conversation(
            leading_devs,
            steps,
            ProviderApiProtocol::Messages,
            provider_name,
            model_name,
            endpoint,
        );
        let req = ModelTurnRequest {
            messages,
            images: HashMap::new(),
            tools: Vec::new(),
            max_output_tokens: 1024,
            prompt_cache_key: None,
        };
        let payload = messages_stream_request_payload(&req, &selection, provider_name, endpoint)
            .expect("messages encoding succeeds");
        let serialized = payload.to_string();
        prop_assert!(!serialized.contains(OTHER_MSG_SIG), "leaked foreign Messages signature");
        prop_assert!(count_cache_control(&payload) <= 4, "explicit cache_control breakpoints exceed 4");

        let encoded = payload.get("messages").and_then(Value::as_array).expect("messages array");
        prop_assert!(!encoded.is_empty());
        prop_assert_eq!(payload.pointer("/thinking/type").and_then(Value::as_str), Some("adaptive"));

        let mut prev_role: Option<&str> = None;
        let mut expected_tools: HashSet<String> = HashSet::new();
        for msg in encoded {
            let role = msg.get("role").and_then(Value::as_str).expect("role");
            prop_assert!(matches!(role, "user" | "assistant"), "unsupported Messages role: {role}");
            if let Some(prev) = prev_role {
                prop_assert_ne!(prev, role, "roles must strictly alternate");
            }
            prev_role = Some(role);
            let blocks = msg.get("content").and_then(Value::as_array).expect("content array");
            prop_assert!(!blocks.is_empty());
            if role == "user" {
                let mut seen = HashSet::new();
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                        let id = b.get("tool_use_id").and_then(Value::as_str).expect("tool_use_id");
                        prop_assert!(expected_tools.contains(id), "orphaned tool_result");
                        prop_assert!(seen.insert(id.to_string()), "duplicate tool_result id: {id}");
                    }
                }
                prop_assert_eq!(seen, expected_tools.clone(), "tool_use/tool_result mismatch");
                expected_tools.clear();
            } else {
                prop_assert!(expected_tools.is_empty());
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) == Some("tool_use") {
                        let id = b.get("id").and_then(Value::as_str).expect("tool_use id");
                        prop_assert!(expected_tools.insert(id.to_string()), "duplicate tool_use id: {id}");
                    }
                }
            }
        }
        prop_assert!(expected_tools.is_empty(), "dangling tool_use at end");
    }

    #[test]
    fn responses_encoding_preserves_protocol_invariants(
        leading_devs in prop::collection::vec(non_empty_text(), 0..=3),
        steps in prop::collection::vec(turn_step_strategy(), 0..=10),
        prompt_cache_key in prop::option::of(prop_oneof![
            Just(String::new()),
            Just("   ".to_string()),
            non_empty_text(),
        ]),
    ) {
        let provider_name = "primary";
        let model_name = "demo";
        let endpoint = "https://primary.example/v1/responses";
        let selection = SelectedModel {
            model_name: model_name.into(),
            protocol: ProviderApiProtocol::Responses,
            max_context_tokens: 64_000,
            max_output_tokens: 4096,
            reasoning_variant: Some("high".into()),
        };
        let messages = build_conversation(
            leading_devs,
            steps,
            ProviderApiProtocol::Responses,
            provider_name,
            model_name,
            endpoint,
        );
        let req = ModelTurnRequest {
            messages,
            images: HashMap::new(),
            tools: Vec::new(),
            max_output_tokens: 1024,
            prompt_cache_key,
        };
        let payload = openai_responses_stream_request_payload(&req, &selection, provider_name, endpoint)
            .expect("responses encoding succeeds");
        let serialized = payload.to_string();
        prop_assert!(!serialized.contains(OTHER_RESP_ENC), "leaked foreign Responses encrypted_content");
        let expected_cache_key = req.prompt_cache_key.as_deref().filter(|key| !key.trim().is_empty());
        prop_assert_eq!(payload.get("prompt_cache_key").and_then(Value::as_str), expected_cache_key);
        if let Some(variant) = selection.reasoning_variant.as_deref()
            && !matches!(variant, "off" | "on")
        {
            prop_assert_eq!(
                payload.pointer("/reasoning/summary").and_then(Value::as_str),
                Some("auto"),
                "Responses reasoning effort must request auto summary"
            );
        }

        let input = payload.get("input").and_then(Value::as_array).expect("input array");
        prop_assert!(!input.is_empty());
        let mut calls = HashSet::new();
        let mut outputs = HashSet::new();
        for item in input {
            match item.get("type").and_then(Value::as_str) {
                Some("function_call") => {
                    let id = item.get("call_id").and_then(Value::as_str).expect("call_id");
                    prop_assert!(calls.insert(id.to_string()), "duplicate function_call id: {id}");
                }
                Some("function_call_output") => {
                    let id = item.get("call_id").and_then(Value::as_str).expect("call_id");
                    prop_assert!(calls.contains(id), "orphaned function_call_output");
                    prop_assert!(outputs.insert(id.to_string()), "duplicate function_call_output id: {id}");
                }
                _ => {}
            }
        }
        prop_assert_eq!(calls, outputs, "function_call/output mismatch");
    }

    #[test]
    fn wire_replay_thinking_filter_cache_bounds_and_error_prefix(
        is_deepseek in any::<bool>(),
        include_unsigned in any::<bool>(),
        include_signed in any::<bool>(),
        include_redacted_empty in any::<bool>(),
        include_redacted_valid in any::<bool>(),
        tool_is_error in any::<bool>(),
        tool_body in "[a-z0-9 _-]{1,32}",
    ) {
        let meta_block = |v: Value| Some(ProviderBlockMetadata(v.as_object().expect("json object").clone()));
        let (model_name, endpoint) = if is_deepseek {
            ("deepseek-reasoner", "https://api.deepseek.com/anthropic/v1/messages")
        } else {
            ("claude-sonnet-4", "https://api.anthropic.com/v1/messages")
        };
        let msg_sel = SelectedModel {
            model_name: model_name.into(),
            protocol: ProviderApiProtocol::Messages,
            max_context_tokens: 64_000,
            max_output_tokens: 4096,
            reasoning_variant: Some("high".into()),
        };
        let mut content = Vec::new();
        if include_unsigned {
            content.push(ContentBlock::Thinking { thinking: "UNSIG_ONLY_TOK".into(), metadata: None });
        }
        if include_redacted_empty {
            content.push(ContentBlock::Thinking {
                thinking: String::new(),
                metadata: meta_block(json!({ "type": "redacted_thinking", "data": "" })),
            });
        }
        if include_signed {
            content.push(ContentBlock::Thinking {
                thinking: "SIGNED_OK_TOK".into(),
                metadata: meta_block(json!({ "signature": "sig-ok" })),
            });
        }
        if include_redacted_valid {
            content.push(ContentBlock::Thinking {
                thinking: String::new(),
                metadata: meta_block(json!({ "type": "redacted_thinking", "data": "OPAQUE_REDACTED" })),
            });
        }
        content.push(ContentBlock::text("reply"));
        let msg_req = ModelTurnRequest {
            messages: vec![
                Message::Developer { content: vec![ContentBlock::text("sys")] },
                Message::User {
                    content: vec![ContentBlock::text_with_cache_breakpoint(
                        "<file-instructions>\nAGENTS\n</file-instructions>",
                    )],
                },
                Message::user("hello"),
                Message::Assistant {
                    content,
                    provider_metadata: Some(ProviderMessageMetadata {
                        protocol: ProviderApiProtocol::Messages,
                        provider_name: "p".into(),
                        model_name: model_name.into(),
                        endpoint: endpoint.into(),
                    }),
                },
                Message::user("follow-up"),
            ],
            images: HashMap::new(),
            tools: vec![crate::ToolDefinition {
                name: "read".into(),
                description: "read".into(),
                parameters_schema: json!({ "type": "object" }),
            }],
            max_output_tokens: 1024,
            prompt_cache_key: None,
        };
        let payload = messages_stream_request_payload(&msg_req, &msg_sel, "p", endpoint).expect("encode messages");
        let serialized = payload.to_string();
        prop_assert!(count_cache_control(&payload) <= 4);
        prop_assert_eq!(serialized.contains("UNSIG_ONLY_TOK"), include_unsigned && is_deepseek);
        prop_assert_eq!(serialized.contains("SIGNED_OK_TOK"), include_signed);
        prop_assert_eq!(serialized.contains("OPAQUE_REDACTED"), include_redacted_valid);

        let resp_sel = SelectedModel {
            model_name: "demo".into(),
            protocol: ProviderApiProtocol::Responses,
            ..msg_sel
        };
        let resp_req = ModelTurnRequest {
            messages: vec![
                Message::user("hi"),
                Message::Assistant {
                    content: vec![
                        ContentBlock::Thinking {
                            thinking: "DROP_UNSIGNED_RESP".into(),
                            metadata: meta_block(json!({ "id": "rs_1" })),
                        },
                        ContentBlock::Thinking {
                            thinking: "keep-enc".into(),
                            metadata: meta_block(json!({ "id": "rs_2", "encrypted_content": "ENC_OK" })),
                        },
                        ContentBlock::ToolCall(ModelToolCall {
                            tool_call_id: "c1".into(),
                            tool_name: "bash".into(),
                            arguments: json!({}),
                            metadata: None,
                        }),
                    ],
                    provider_metadata: Some(ProviderMessageMetadata {
                        protocol: ProviderApiProtocol::Responses,
                        provider_name: "p".into(),
                        model_name: "demo".into(),
                        endpoint: "https://p.example/v1/responses".into(),
                    }),
                },
                Message::ToolResult {
                    content: vec![ContentBlock::text(tool_body.clone())],
                    tool_call_id: "c1".into(),
                    is_error: tool_is_error,
                },
            ],
            images: HashMap::new(),
            tools: Vec::new(),
            max_output_tokens: 1024,
            prompt_cache_key: None,
        };
        let resp_payload =
            openai_responses_stream_request_payload(&resp_req, &resp_sel, "p", "https://p.example/v1/responses")
                .expect("encode responses");
        let resp_text = resp_payload.to_string();
        prop_assert!(!resp_text.contains("DROP_UNSIGNED_RESP") && resp_text.contains("ENC_OK"));
        let output = resp_payload["input"].as_array().expect("input").last().expect("tool output")["output"]
            .as_str()
            .expect("output text");
        let expected_output = if tool_is_error {
            format!("[Tool error]\n{tool_body}")
        } else {
            tool_body
        };
        prop_assert_eq!(output, expected_output);
    }

    #[test]
    fn sse_streams_redact_errors_retry_early_eof_and_report_final_usage(
        api_key in "sk-[a-zA-Z0-9]{12,24}",
        input_tokens in 10u64..10_000,
        embedded_error in any::<bool>(),
        chunk_size in 1usize..=29,
    ) {
        let cfg = crate::config::selection::ProviderConfig {
            provider_name: "p".into(),
            base_url: "https://api.anthropic.com".into(),
            api_key: api_key.clone(),
        };
        let decode = |protocol, raw: &str| {
            let selection = SelectedModel {
                model_name: "demo".into(), protocol, max_context_tokens: 64_000,
                max_output_tokens: 4096, reasoning_variant: None,
            };
            let chunks: Vec<_> = raw.as_bytes().chunks(chunk_size).collect();
            match protocol {
                ProviderApiProtocol::Messages => crate::messages::decode_messages_stream_chunks(
                    &chunks, &cfg, &selection, "https://api.anthropic.com/v1/messages",
                ),
                ProviderApiProtocol::Responses => crate::responses::decode_responses_stream_chunks(
                    &chunks, &cfg, &selection, "https://api.example/v1/responses",
                ),
            }
        };
        use std::fmt::Write as _;
        let mut msg_raw = format!("data: {}\n\n", json!({
            "type":"message_start", "message":{"usage":{
                "input_tokens": input_tokens, "output_tokens":5,
                "cache_creation_input_tokens":3, "cache_read_input_tokens":7
            }}
        }));
        msg_raw.push_str("data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"partial\"}}\n\n");
        let mut resp_raw = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n".to_owned();
        if embedded_error {
            write!(msg_raw, "data: {}\n\n", json!({
                "type":"error", "error":{"type":"authentication_error","message":format!("invalid key {api_key} rejected")}
            })).expect("write SSE event");
            write!(resp_raw, "data: {}\n\n", json!({
                "type":"error", "error":{"message":format!("auth failed for {api_key}")}
            })).expect("write SSE event");
        }
        for outcome in [
            decode(ProviderApiProtocol::Messages, &msg_raw),
            decode(ProviderApiProtocol::Responses, &resp_raw),
        ] {
            let ModelTurnOutcome::Failed(failure) = outcome else {
                return Err(TestCaseError::fail("failed stream must return Failed outcome"));
            };
            prop_assert!(!failure.error.to_string().contains(&api_key));
            prop_assert_eq!(failure.partial_message.content_text(), "partial");
            if embedded_error {
                prop_assert!(failure.error.message.contains("[redacted]"));
            } else {
                prop_assert_eq!(failure.error.kind, ModelErrorKind::Temporary);
            }
        }
        if !embedded_error {
            // 同一段流补齐结束事件后，两种协议应给出相同的用量和截断状态。
            msg_raw.push_str(concat!(
                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"max_tokens\"},\"usage\":{\"output_tokens\":12}}\n\n",
                "data: {\"type\":\"message_stop\"}\n\n",
            ));
            write!(resp_raw, "data: {}\n\n", json!({
                "type":"response.incomplete", "response":{
                    "status":"incomplete", "incomplete_details":{"reason":"max_output_tokens"},
                    "output":[{"type":"message","content":[{"type":"output_text","text":"partial"}]}],
                    "usage":{"input_tokens":input_tokens + 10, "output_tokens":12,
                             "input_tokens_details":{"cached_tokens":7}}
                }
            })).expect("write SSE event");
            let expected = Some(ModelUsage {
                input_tokens: input_tokens + 10, output_tokens: 12,
                total_tokens: input_tokens + 22, cached_input_tokens: Some(7),
            });
            for outcome in [
                decode(ProviderApiProtocol::Messages, &msg_raw),
                decode(ProviderApiProtocol::Responses, &resp_raw),
            ] {
                let ModelTurnOutcome::Completed(turn) = outcome else {
                    return Err(TestCaseError::fail("terminal stream should report usage"));
                };
                prop_assert_eq!(turn.stop, ModelStopKind::Length);
                prop_assert_eq!(&turn.usage, &expected);
            }
        }
    }
}

#[test]
fn http_413_maps_to_context_length_exceeded() {
    assert_eq!(
        crate::error::provider_error_kind_for_http_status(413),
        crate::error::ModelErrorKind::ContextLengthExceeded
    );
}
