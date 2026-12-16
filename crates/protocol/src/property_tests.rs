use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::{
    McpConnectionState, McpServerInput, McpServerState, McpToolInfo, McpTransportConfig, MessageInput,
    ModelConfigurationInput, ProviderApiProtocol, RedactedModel, RedactedProvider, RpcRequest,
    SessionModelUsage, SessionRewindParams, SessionTextParams, ThreadSummary, ThreadTurn, TokenUsageSummary,
    TurnCompletionStatus, TurnEvent, TurnStatus,
};

fn rpc_method_samples() -> Vec<(&'static str, Value)> {
    vec![
        ("app.bootstrap", json!({})),
        ("app.saveDraft", json!({ "sessionKey": "s1", "draftJson": { "text": "hi" } })),
        ("app.removeDrafts", json!({ "sessionKeys": ["s1"] })),
        ("app.savePrefs", json!({ "prefsJson": { "theme": "dark" } })),
        ("directory.pick", json!({})),
        ("file.read", json!({ "cwd": "/repo", "path": "README.md" })),
        ("skills.list", json!({ "workspaceRoot": "/repo", "refresh": true })),
        ("instructions.read", json!({ "workspaceRoot": "/repo" })),
        ("instructions.save", json!({ "workspaceRoot": null, "content": "rule" })),
        ("workspace.add", json!({ "root": "/repo" })),
        ("workspace.remove", json!({ "workspaceRoot": "/repo" })),
        ("model.read", json!({})),
        (
            "model.saveProvider",
            json!({
                "provider": {
                    "apiProtocol": "messages",
                    "providerId": "p1",
                    "displayName": "P1",
                    "baseUrl": "https://api.example.invalid",
                    "models": [{
                        "modelId": "m1",
                        "maxContextTokens": 64000,
                        "maxOutputTokens": 4096,
                        "reasoningVariants": ["off", "high"]
                    }]
                },
                "apiKey": "sk-test"
            }),
        ),
        (
            "model.discover",
            json!({
                "providerId": "p1",
                "apiProtocol": "responses",
                "baseUrl": "https://api.example.invalid",
                "apiKey": null
            }),
        ),
        ("model.removeProvider", json!({ "providerId": "p1" })),
        (
            "model.saveWebSearch",
            json!({ "baseUrl": "https://search.example.invalid", "apiKey": "sk" }),
        ),
        ("mcp.list", json!({ "workspaceRoot": "/repo" })),
        (
            "mcp.save",
            json!({
                "workspaceRoot": "/repo",
                "server": {
                    "serverId": "srv",
                    "startupTimeoutSec": 30,
                    "toolTimeoutSec": 120,
                    "transport": { "type": "stdio", "command": "node", "args": ["-v"] }
                }
            }),
        ),
        ("mcp.remove", json!({ "serverId": "srv", "workspaceRoot": "/repo" })),
        ("mcp.reconnect", json!({ "serverId": "srv", "workspaceRoot": "/repo" })),
        ("context.preview", json!({ "workspaceRoot": "/repo" })),
        (
            "session.start",
            json!({
                "workspaceRoot": "/repo",
                "selection": { "provider": "p1", "model": "m1", "reasoning": null },
                "text": "hello",
                "images": [{ "name": "a.png", "dataUrl": "data:image/png;base64,AA==" }],
                "files": ["src/lib.rs"],
                "disabledModules": []
            }),
        ),
        ("session.read", json!({ "sessionId": "s1", "focusSeq": 1 })),
        ("session.focus", json!({ "sessionId": "s1", "focusSeq": 2 })),
        ("session.imageRead", json!({ "sessionId": "s1", "imageId": "img1" })),
        ("session.rename", json!({ "sessionId": "s1", "name": "title" })),
        ("session.delete", json!({ "sessionId": "s1" })),
        (
            "session.submit",
            json!({
                "sessionId": "s1",
                "text": "hello",
                "images": [{ "name": "a.png", "dataUrl": "data:image/png;base64,AA==" }],
                "files": ["a.txt"],
                "annotations": [{ "messageId": "m1", "quote": "q", "comment": "c" }]
            }),
        ),
        (
            "session.answerQuestion",
            json!({
                "sessionId": "s1",
                "itemId": "q1",
                "answers": [{ "id": "a1", "selected": ["yes"], "text": "", "skipped": false }]
            }),
        ),
        ("session.abort", json!({ "sessionId": "s1" })),
        ("session.compact", json!({ "sessionId": "s1" })),
        ("session.context", json!({ "sessionId": "s1" })),
        ("session.stopBackgroundTask", json!({ "sessionId": "s1", "taskId": "t1" })),
        (
            "session.updateSettings",
            json!({
                "sessionId": "s1",
                "selection": { "provider": "p1", "model": "m1", "reasoning": "high" }
            }),
        ),
        ("session.changedFiles", json!({ "workspaceRoot": "/repo" })),
        ("session.fileDiff", json!({ "workspaceRoot": "/repo", "path": "src/lib.rs" })),
        ("session.search", json!({ "query": "needle", "workspaceRoot": "/repo" })),
        ("session.switchBranch", json!({ "sessionId": "s1", "entryId": "e1" })),
        (
            "session.rewind",
            json!({
                "sessionId": "s1",
                "messageId": "m1",
                "keepImageIds": ["img1"],
                "text": "edited",
                "images": [],
                "files": ["b.txt"],
                "annotations": [{ "messageId": "m0", "quote": "q", "comment": "c" }]
            }),
        ),
    ]
}

#[test]
fn all_rpc_methods_deserialize_valid_params_and_reject_unknown_fields() {
    let samples = rpc_method_samples();
    let expected_methods: BTreeSet<&str> = RpcRequest::ALL_METHODS.iter().copied().collect();
    let tested_methods: BTreeSet<&str> = samples.iter().map(|(method, _)| *method).collect();
    assert_eq!(
        tested_methods, expected_methods,
        "rpc_method_samples must cover every method declared in rpc_methods!"
    );

    for (method, params) in samples {
        let valid_envelope = json!({ "method": method, "params": params });
        let parsed: Result<RpcRequest, _> = serde_json::from_value(valid_envelope);
        assert!(parsed.is_ok(), "method `{method}` should accept valid params: {parsed:?}");

        let mut with_unknown = params;
        with_unknown
            .as_object_mut()
            .expect("RPC params fixture must be a JSON object")
            .insert("__unknownField".to_string(), json!(true));
        let invalid_envelope = json!({ "method": method, "params": with_unknown });
        let rejected: Result<RpcRequest, _> = serde_json::from_value(invalid_envelope);
        let err = rejected.expect_err(&format!("method `{method}` must reject __unknownField")).to_string();
        assert!(
            err.contains("unknown field"),
            "method `{method}` error should mention unknown field, got: {err}"
        );
    }
}

#[test]
fn message_input_and_flattened_rpc_params_enforce_deny_unknown_fields_and_preserve_fields() {
    let text_params: SessionTextParams = serde_json::from_value(json!({
        "sessionId": "s1",
        "text": "submit text",
        "images": [{ "name": "pic.png", "dataUrl": "data:image/png;base64,AA==" }],
        "files": ["src/main.rs"],
        "annotations": [{ "messageId": "m1", "quote": "q", "comment": "c" }]
    }))
    .expect("valid SessionTextParams");
    assert_eq!(text_params.session_id, "s1");
    let msg = text_params.into_message();
    assert_eq!(msg.text, "submit text");
    assert_eq!(msg.images.len(), 1);
    assert_eq!(msg.files, vec!["src/main.rs"]);
    assert_eq!(msg.annotations.len(), 1);

    let rewind_params: SessionRewindParams = serde_json::from_value(json!({
        "sessionId": "s1",
        "messageId": "m2",
        "keepImageIds": ["keep-1"],
        "text": "rewind text",
        "files": ["lib.rs"]
    }))
    .expect("valid SessionRewindParams");
    assert_eq!(rewind_params.session_id, "s1");
    assert_eq!(rewind_params.message_id, "m2");
    assert_eq!(rewind_params.keep_image_ids, vec!["keep-1"]);
    let rewind_msg = rewind_params.into_message();
    assert_eq!(rewind_msg.text, "rewind text");
    assert!(rewind_msg.images.is_empty());
    assert_eq!(rewind_msg.files, vec!["lib.rs"]);
    assert!(rewind_msg.annotations.is_empty());

    let bad_message: Result<MessageInput, _> = serde_json::from_value(json!({
        "text": "hi",
        "__unknownField": 1
    }));
    assert!(bad_message.is_err(), "MessageInput must reject unknown fields");

    let bad_nested_annotation: Result<SessionTextParams, _> = serde_json::from_value(json!({
        "sessionId": "s1",
        "text": "hi",
        "annotations": [{ "messageId": "m1", "quote": "q", "comment": "", "__unknownField": 1 }]
    }));
    assert!(bad_nested_annotation.is_err(), "nested MessageAnnotation must reject unknown fields");
}

#[test]
fn mcp_connection_state_serializes_without_cross_variant_fields() {
    let server = McpServerInput {
        server_id: "demo".into(),
        startup_timeout_sec: 30,
        tool_timeout_sec: 120,
        transport: McpTransportConfig::Stdio {
            command: "node".into(),
            args: vec!["server.js".into()],
            cwd: None,
            env: BTreeMap::new(),
        },
    };

    let not_connected = serde_json::to_value(McpServerState {
        server: server.clone(),
        connection: McpConnectionState::NotConnected,
    })
    .expect("serialize not_connected");
    assert_eq!(not_connected.get("connection"), Some(&json!({ "status": "not_connected" })));
    assert!(not_connected.get("status").is_none());
    assert!(not_connected.get("error").is_none());
    assert!(not_connected.get("tools").is_none());

    let connecting = serde_json::to_value(McpServerState {
        server: server.clone(),
        connection: McpConnectionState::Connecting,
    })
    .expect("serialize connecting");
    assert_eq!(connecting.get("connection"), Some(&json!({ "status": "connecting" })));

    let connected = serde_json::to_value(McpServerState {
        server: server.clone(),
        connection: McpConnectionState::Connected {
            tools: vec![McpToolInfo {
                name: "ping".into(),
                description: "Ping".into(),
            }],
        },
    })
    .expect("serialize connected");
    assert_eq!(
        connected.get("connection"),
        Some(&json!({
            "status": "connected",
            "tools": [{ "name": "ping", "description": "Ping" }]
        }))
    );
    assert!(connected.pointer("/connection/error").is_none());

    let failed = serde_json::to_value(McpServerState {
        server,
        connection: McpConnectionState::Failed { error: "boom".into() },
    })
    .expect("serialize failed");
    assert_eq!(failed.get("connection"), Some(&json!({ "status": "failed", "error": "boom" })));
    assert!(failed.pointer("/connection/tools").is_none());
}

#[test]
fn turn_completion_status_and_turn_status_wire_invariants() {
    assert_eq!(TurnCompletionStatus::Completed.into_turn_status(), TurnStatus::Completed);
    assert_eq!(TurnCompletionStatus::Stopped.into_turn_status(), TurnStatus::Stopped);
    assert_eq!(TurnCompletionStatus::Interrupted.into_turn_status(), TurnStatus::Interrupted);

    for (variant, expected) in [
        (TurnCompletionStatus::Completed, "completed"),
        (TurnCompletionStatus::Stopped, "stopped"),
        (TurnCompletionStatus::Interrupted, "interrupted"),
    ] {
        let encoded = serde_json::to_value(variant).expect("serialize TurnCompletionStatus");
        assert_eq!(encoded, json!(expected));
        let decoded: TurnCompletionStatus =
            serde_json::from_value(encoded).expect("deserialize TurnCompletionStatus");
        assert_eq!(decoded, variant);
    }

    for invalid in ["running", "failed", "unknown"] {
        let decoded: Result<TurnCompletionStatus, _> = serde_json::from_value(json!(invalid));
        assert!(decoded.is_err(), "TurnCompletionStatus must reject `{invalid}`");
    }

    for (variant, expected) in [
        (TurnStatus::Running, "running"),
        (TurnStatus::Completed, "completed"),
        (TurnStatus::Failed, "failed"),
        (TurnStatus::Stopped, "stopped"),
        (TurnStatus::Interrupted, "interrupted"),
    ] {
        let encoded = serde_json::to_value(variant).expect("serialize TurnStatus");
        assert_eq!(encoded, json!(expected));
        let decoded: TurnStatus = serde_json::from_value(encoded).expect("deserialize TurnStatus");
        assert_eq!(decoded, variant);
    }

    let completed_event = serde_json::to_value(TurnEvent::TurnCompleted {
        status: TurnCompletionStatus::Stopped,
        finished_at: "2026-01-01T00:00:00Z".into(),
        stats: None,
    })
    .expect("serialize TurnCompleted");
    assert_eq!(completed_event.pointer("/method"), Some(&json!("turn/completed")));
    assert_eq!(completed_event.pointer("/params/status"), Some(&json!("stopped")));
    assert!(completed_event.pointer("/params/manuallyStopped").is_none());

    let invalidated_event =
        serde_json::to_value(TurnEvent::ContextInvalidated).expect("serialize ContextInvalidated");
    assert_eq!(invalidated_event, json!({ "method": "context/invalidated" }));

    let turn_json = serde_json::to_value(ThreadTurn {
        started_at: "2026-01-01T00:00:00Z".into(),
        finished_at: Some("2026-01-01T00:00:01Z".into()),
        turn_id: "t1".into(),
        status: TurnStatus::Stopped,
        error: None,
        items: Vec::new(),
        stats: None,
    })
    .expect("serialize ThreadTurn");
    assert_eq!(turn_json.get("status"), Some(&json!("stopped")));
    assert!(turn_json.get("manuallyStopped").is_none());

    let summary_json = serde_json::to_value(ThreadSummary {
        thread_id: "s1".into(),
        cwd: "/repo".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        updated_at: "2026-01-01T00:00:01Z".into(),
        title: None,
        status: Some(TurnStatus::Interrupted),
    })
    .expect("serialize ThreadSummary");
    assert_eq!(summary_json.get("status"), Some(&json!("interrupted")));
    assert!(summary_json.get("manuallyStopped").is_none());
}

#[test]
fn session_model_usage_default_and_serialization_invariants() {
    let empty = SessionModelUsage::default();
    assert!(empty.tokens.is_none());
    assert!(!empty.has_metrics());

    let encoded_empty = serde_json::to_value(&empty).expect("serialize empty SessionModelUsage");
    assert_eq!(encoded_empty.get("tokens"), Some(&Value::Null));
    assert!(encoded_empty.get("usagePresent").is_none());
    assert!(encoded_empty.get("cacheUsageComplete").is_none());

    let ttft_only = SessionModelUsage {
        ttft_ms: 120,
        ttft_requests: 1,
        ..SessionModelUsage::default()
    };
    assert!(ttft_only.has_metrics());

    let decode_only = SessionModelUsage {
        decode_ms: 50,
        decode_tokens: 10,
        ..SessionModelUsage::default()
    };
    assert!(decode_only.has_metrics());

    let tokens_with_cache = SessionModelUsage {
        tokens: Some(TokenUsageSummary {
            input_tokens: 100,
            cached_input_tokens: Some(40),
            total_tokens: 150,
        }),
        ..SessionModelUsage::default()
    };
    assert!(tokens_with_cache.has_metrics());
    let encoded_with_cache = serde_json::to_value(&tokens_with_cache).expect("serialize tokens_with_cache");
    assert_eq!(
        encoded_with_cache.get("tokens"),
        Some(&json!({ "inputTokens": 100, "cachedInputTokens": 40, "totalTokens": 150 }))
    );

    let tokens_without_cache = SessionModelUsage {
        tokens: Some(TokenUsageSummary {
            input_tokens: 100,
            cached_input_tokens: None,
            total_tokens: 150,
        }),
        ..SessionModelUsage::default()
    };
    assert!(tokens_without_cache.has_metrics());
    let encoded_no_cache =
        serde_json::to_value(&tokens_without_cache).expect("serialize tokens_without_cache");
    assert_eq!(
        encoded_no_cache.get("tokens"),
        Some(&json!({ "inputTokens": 100, "cachedInputTokens": null, "totalTokens": 150 }))
    );
}

#[test]
fn redacted_model_separates_concrete_capacities_from_nullable_input() {
    let provider = RedactedProvider {
        api_protocol: ProviderApiProtocol::Messages,
        provider_id: "p1".into(),
        display_name: None,
        base_url: "https://api.example.invalid".into(),
        credential_configured: true,
        models: vec![RedactedModel {
            model_id: "m1".into(),
            max_context_tokens: 128_000,
            max_output_tokens: 8_192,
            reasoning_variants: Some(vec!["off".into(), "high".into()]),
        }],
    };
    let encoded = serde_json::to_value(&provider).expect("serialize RedactedProvider");
    assert_eq!(encoded.pointer("/models/0/maxContextTokens"), Some(&json!(128_000)));
    assert_eq!(encoded.pointer("/models/0/maxOutputTokens"), Some(&json!(8_192)));

    let draft: ModelConfigurationInput = serde_json::from_value(json!({
        "modelId": "draft-m",
        "maxContextTokens": null,
        "maxOutputTokens": null,
        "reasoningVariants": null
    }))
    .expect("ModelConfigurationInput accepts null capacities");
    assert_eq!(draft.max_context_tokens, None);
    assert_eq!(draft.max_output_tokens, None);
}
