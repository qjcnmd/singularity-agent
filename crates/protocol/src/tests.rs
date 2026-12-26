use std::collections::BTreeSet;

use serde_json::{Value, json};

use crate::{
    HistoryItem, MessageInput, ModelSelection, ProviderApiProtocol, RedactedModel, RedactedModelCatalog,
    RedactedProvider, RedactedWebSearchConfig, RpcRequest, SessionRewindParams, SessionStartParams,
    SessionTextParams, TodoItem, TodoStatus, ToolStatus, UserQuestion,
};

fn rpc_method_samples() -> Vec<(&'static str, Value)> {
    vec![
        ("app.bootstrap", json!({})),
        ("app.saveDraft", json!({ "sessionKey": "s1", "draftJson": { "text": "hi" } })),
        ("app.removeDrafts", json!({ "sessionKeys": ["s1"] })),
        ("app.savePrefs", json!({ "prefsJson": { "theme": "dark" } })),
        ("file.read", json!({ "cwd": "/repo", "path": "README.md" })),
        ("skills.list", json!({ "workspaceRoot": "/repo", "refresh": true })),
        ("instructions.read", json!({ "workspaceRoot": "/repo" })),
        ("instructions.save", json!({ "workspaceRoot": null, "content": "rule" })),
        ("workspace.add", json!({ "root": "/repo" })),
        ("workspace.remove", json!({ "workspaceRoot": "/repo" })),
        ("subagent.settingsRead", json!({})),
        ("subagent.settingsSave", json!({"locked": ["skills"], "skills": false})),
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
        ("session.readSubagent", json!({ "sessionId": "s1", "agentId": "a1" })),
        ("session.stopSubagent", json!({ "sessionId": "s1", "agentId": "a1" })),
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
fn flattened_message_input_enforces_contract() {
    let start: SessionStartParams = serde_json::from_value(json!({
        "workspaceRoot": "/ws",
        "selection": { "provider": "p", "model": "m", "reasoning": null },
        "text": "start",
        "files": ["src/main.rs"],
        "disabledModules": []
    }))
    .expect("flattened start input");
    assert_eq!(start.input.text, "start");
    assert_eq!(start.input.files, vec!["src/main.rs"]);
    assert!(
        serde_json::from_value::<SessionStartParams>(json!({
            "workspaceRoot": "/ws",
            "selection": { "provider": "p", "model": "m", "reasoning": null },
            "text": "start",
            "disabledModules": [],
            "extraOuter": 1
        }))
        .is_err(),
        "start params must reject unknown outer fields"
    );

    let minimal_text: SessionTextParams =
        serde_json::from_value(json!({ "sessionId": "s1", "text": "hello" })).expect("minimal submit");
    assert_eq!(minimal_text.session_id, "s1");
    assert_eq!(minimal_text.message.text, "hello");
    assert!(minimal_text.message.images.is_empty());
    assert!(minimal_text.message.files.is_empty());
    assert!(minimal_text.message.annotations.is_empty());

    let full_rewind: SessionRewindParams = serde_json::from_value(json!({
        "sessionId": "s1",
        "messageId": "m2",
        "keepImageIds": ["keep-1"],
        "text": "rewind",
        "files": ["lib.rs"]
    }))
    .expect("valid rewind");
    assert_eq!(full_rewind.session_id, "s1");
    assert_eq!(full_rewind.message_id, "m2");
    assert_eq!(full_rewind.keep_image_ids, vec!["keep-1"]);
    assert_eq!(full_rewind.message.text, "rewind");
    assert_eq!(full_rewind.message.files, vec!["lib.rs"]);

    let default_rewind: SessionRewindParams = serde_json::from_value(json!({
        "sessionId": "s1",
        "messageId": "m2",
        "text": "rewind"
    }))
    .expect("rewind with default keepImageIds");
    assert!(default_rewind.keep_image_ids.is_empty());

    for invalid in [
        json!({ "text": "missing sessionId" }),
        json!({ "sessionId": null, "text": "null sessionId" }),
        json!({ "sessionId": "s1", "text": "hi", "files": null }),
        json!({ "sessionId": "s1", "text": "hi", "extraOuter": 1 }),
        json!({
            "sessionId": "s1",
            "text": "hi",
            "annotations": [{ "messageId": "m1", "quote": "q", "comment": "", "extra": 1 }]
        }),
    ] {
        assert!(
            serde_json::from_value::<SessionTextParams>(invalid.clone()).is_err(),
            "SessionTextParams must reject {invalid}"
        );
    }

    for invalid in [
        json!({ "sessionId": "s1", "text": "missing messageId" }),
        json!({ "sessionId": "s1", "messageId": "m1", "keepImageIds": null, "text": "null keepImageIds" }),
        json!({ "sessionId": "s1", "messageId": "m1", "text": "hi", "extra": true }),
    ] {
        assert!(
            serde_json::from_value::<SessionRewindParams>(invalid.clone()).is_err(),
            "SessionRewindParams must reject {invalid}"
        );
    }

    assert!(serde_json::from_value::<MessageInput>(json!({ "text": "hi", "unknown": 1 })).is_err());

    for (raw, dup_key) in [
        (
            r#"{"method":"session.submit","params":{"sessionId":"s1","sessionId":"s2","text":"hi"}}"#,
            "sessionId",
        ),
        (r#"{"method":"session.submit","params":{"sessionId":"s1","text":"a","text":"b"}}"#, "text"),
        (
            r#"{"method":"session.rewind","params":{"sessionId":"s1","sessionId":"s2","messageId":"m1","text":"hi"}}"#,
            "sessionId",
        ),
        (
            r#"{"method":"session.rewind","params":{"sessionId":"s1","messageId":"m1","keepImageIds":[],"keepImageIds":["i1"],"text":"hi"}}"#,
            "keepImageIds",
        ),
        (
            r#"{"method":"session.rewind","params":{"sessionId":"s1","messageId":"m1","text":"a","text":"b"}}"#,
            "text",
        ),
        (
            r#"{"method":"session.submit","params":{"sessionId":"s","text":"hi","images":[{"name":"a","name":"b","dataUrl":"x"}]}}"#,
            "name",
        ),
        (
            r#"{"method":"session.submit","params":{"sessionId":"s","text":"hi","annotations":[{"messageId":"a","messageId":"b","quote":"q"}]}}"#,
            "messageId",
        ),
        (
            r#"{"method":"session.rewind","params":{"sessionId":"s","messageId":"m","text":"hi","images":[{"name":"a","name":"b","dataUrl":"x"}]}}"#,
            "name",
        ),
        (
            r#"{"method":"session.rewind","params":{"sessionId":"s","messageId":"m","text":"hi","annotations":[{"messageId":"a","messageId":"b","quote":"q"}]}}"#,
            "messageId",
        ),
    ] {
        let err = serde_json::from_str::<RpcRequest>(raw)
            .expect_err(&format!("duplicate key `{dup_key}` must be rejected: {raw}"))
            .to_string();
        assert!(
            err.contains("duplicate field") && err.contains(dup_key),
            "expected duplicate field error for `{dup_key}`, got: {err}"
        );
    }
}

#[test]
fn user_question_deserializer_maps_null_and_missing_to_defaults() {
    let from_nulls: UserQuestion = serde_json::from_value(json!({
        "id": "q1",
        "question": "Pick one?",
        "options": null,
        "multiSelect": null
    }))
    .expect("null options/multiSelect default cleanly");
    assert!(from_nulls.options.is_empty());
    assert!(!from_nulls.multi_select);

    let from_omitted: UserQuestion =
        serde_json::from_value(json!({ "id": "q2", "question": "Proceed?" })).expect("omitted defaults");
    assert!(from_omitted.options.is_empty());
    assert!(!from_omitted.multi_select);

    let populated: UserQuestion = serde_json::from_value(json!({
        "id": "q3",
        "question": "Choose",
        "options": [{ "label": "A", "description": "First" }],
        "multiSelect": true
    }))
    .expect("populated question");
    assert_eq!(populated.options.len(), 1);
    assert!(populated.multi_select);

    assert!(
        serde_json::from_value::<UserQuestion>(json!({
            "id": "q4",
            "question": "Bad",
            "extra": true
        }))
        .is_err()
    );
}

#[test]
fn session_metrics_keep_timing_without_token_usage() {
    let mut usage = crate::SessionModelUsage::default();
    assert!(!usage.has_metrics());
    usage.ttft_requests = 1;
    usage.ttft_ms = 120;
    assert!(usage.has_metrics());
}

#[test]
fn todo_projection_accepts_only_complete_item_payloads() {
    let parsed = TodoItem::parse_list(&json!({
        "todos": [
            { "content": "  verify tools  ", "status": "in_progress" },
            { "content": "wrap up", "status": "pending" },
            { "content": "done", "status": "completed" },
            { "content": "   ", "status": "pending" }
        ]
    }))
    .expect("valid todo list");
    assert_eq!(
        parsed,
        vec![
            TodoItem {
                content: "verify tools".into(),
                status: TodoStatus::InProgress,
            },
            TodoItem {
                content: "wrap up".into(),
                status: TodoStatus::Pending,
            },
            TodoItem {
                content: "done".into(),
                status: TodoStatus::Completed,
            },
        ]
    );
    assert_eq!(TodoItem::parse_list(&json!({ "todos": [] })), Some(Vec::new()));

    for malformed in [
        json!(null),
        json!({ "todos": "not-a-list" }),
        json!({}),
        json!({ "todos": [{ "content": "missing status" }] }),
        json!({ "todos": [{ "content": "bad status", "status": "blocked" }] }),
        json!({ "todos": [{ "content": 7, "status": "pending" }] }),
    ] {
        assert!(TodoItem::parse_list(&malformed).is_none(), "must reject {malformed}");
    }

    let item = HistoryItem::Tool {
        id: "tool-1".into(),
        name: "todo".into(),
        args: json!({ "todos": [] }),
        result: None,
        status: ToolStatus::Completed,
        todos: Some(parsed),
    };
    let serialized = serde_json::to_value(&item).expect("serialize projected tool");
    assert_eq!(serialized.pointer("/todos/0/content").and_then(Value::as_str), Some("verify tools"));
    assert_eq!(serialized.pointer("/todos/0/status").and_then(Value::as_str), Some("in_progress"));
    let without_todos = HistoryItem::Tool {
        id: "tool-2".into(),
        name: "bash".into(),
        args: json!({}),
        result: None,
        status: ToolStatus::Completed,
        todos: None,
    };
    assert!(
        serde_json::to_value(&without_todos).expect("serialize tool").get("todos").is_none(),
        "non-todo tools omit projected todos"
    );
}

#[test]
fn model_catalog_resolution_validates_reasoning_and_context_window() {
    let catalog = RedactedModelCatalog {
        error: None,
        default_selection: None,
        providers: vec![RedactedProvider {
            api_protocol: ProviderApiProtocol::Messages,
            provider_id: "demo".into(),
            display_name: None,
            base_url: "http://127.0.0.1".into(),
            credential_configured: false,
            models: vec![
                RedactedModel {
                    model_id: "m1".into(),
                    max_context_tokens: 64_000,
                    max_output_tokens: 4_096,
                    reasoning_variants: Some(vec!["low".into(), "high".into()]),
                    icon: None,
                },
                RedactedModel {
                    model_id: "zero".into(),
                    max_context_tokens: 0,
                    max_output_tokens: 4_096,
                    reasoning_variants: None,
                    icon: None,
                },
            ],
        }],
        web_search: RedactedWebSearchConfig {
            base_url: String::new(),
            credential_configured: false,
        },
    };
    let selection = |model: &str, reasoning: Option<&str>| ModelSelection {
        provider: "demo".into(),
        model: model.into(),
        reasoning: reasoning.map(str::to_owned),
    };
    assert!(catalog.resolve_selection(&selection("m1", Some("high"))).is_some());
    assert_eq!(catalog.context_window(&selection("m1", Some("high"))), Some(64_000));
    assert!(catalog.resolve_selection(&selection("m1", Some("unknown"))).is_none());
    assert_eq!(catalog.context_window(&selection("m1", Some("unknown"))), None);
    assert!(catalog.resolve_selection(&selection("missing", None)).is_none());
    assert_eq!(catalog.context_window(&selection("zero", None)), None);
    assert!(catalog.resolve_selection(&selection("zero", Some("low"))).is_none());
    assert!(catalog.resolve_selection(&selection("zero", None)).is_some());
}
